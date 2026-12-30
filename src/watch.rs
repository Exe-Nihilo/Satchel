//! Catches what never asks which program opens folders: programs that start
//! Explorer by name, "show in folder" buttons, and Win+E without the shell.
//!
//! A copy of Satchel without a window waits for new Explorer windows, opens
//! the same place in Satchel and closes them. Places Satchel can't show stay
//! with Explorer, and so does everything opened while Shift is held.

use kit::win::{self, Com, Guid, H, Ptr, Rect};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    process::Command,
    ptr::null_mut,
    time::{Duration, Instant},
};

const CLASS: &str = "SatchelWatch";
/// "Show in folder" picks the file a moment after the folder is there.
const PICK: Duration = Duration::from_millis(300);
/// A window that hasn't said by then where it is, is left alone.
const PATIENCE: Duration = Duration::from_secs(3);

const WINDOWS: Guid = Guid(0x9ba05972, 0xf6a8, 0x11cf, [0xa4, 0x42, 0x00, 0xa0, 0xc9, 0x0a, 0x8f, 0x39]);
const IWINDOWS: Guid = Guid(0x85cb6900, 0x4d95, 0x11cf, [0x96, 0x0c, 0x00, 0x80, 0xc7, 0xf4, 0xee, 0x85]);
const IBROWSER: Guid = Guid(0xd30c1661, 0xcdaf, 0x11d0, [0x8a, 0x3e, 0x00, 0xc0, 0x4f, 0xc9, 0xe2, 0x6e]);
const IVIEW: Guid = Guid(0xe7a1af80, 0x4d96, 0x11cf, [0x96, 0x0c, 0x00, 0x80, 0xc7, 0xf4, 0xee, 0x85]);
const IFOLDER2: Guid = Guid(0xf0d2d8ef, 0x3890, 0x11d2, [0xbf, 0x8b, 0x00, 0xc0, 0x4f, 0xb9, 0x36, 0x61]);

/// A VARIANT that holds a number.
#[repr(C)]
struct Number {
    kind: u16,
    pad: [u16; 3],
    value: i64,
    rest: i64,
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(class: *const Guid, outer: Ptr, ctx: u32, iid: *const Guid, out: *mut Ptr) -> i32;
}
#[link(name = "oleaut32")]
unsafe extern "system" {
    fn SysFreeString(s: *mut u16);
    fn SysStringLen(s: *mut u16) -> u32;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(k: i32) -> i16;
}

/// A new Explorer window, hidden until it is known where it leads.
struct New {
    w: H,
    since: Instant,
    /// Since when its folder is known.
    there: Option<Instant>,
}

#[derive(Default)]
struct State {
    me: H,
    /// Windows that were decided about, or were open before us.
    known: Vec<H>,
    new: Vec<New>,
}

thread_local!(static STATE: RefCell<State> = RefCell::default());

fn made(f: impl FnOnce(*mut Ptr) -> i32) -> Option<Com> {
    let mut p = null_mut();
    let ok = f(&mut p) >= 0;
    (ok && !p.is_null()).then(|| Com(p))
}

// SAFETY, for the four below: the callers pass places in the function tables of
// the documented interfaces, and every object is owned by its `Com`.
unsafe fn get(c: &Com, i: usize) -> Option<Com> {
    made(|p| unsafe { (c.f::<extern "system" fn(Ptr, *mut Ptr) -> i32>(i))(c.0, p) })
}
unsafe fn ask(c: &Com, iid: &Guid) -> Option<Com> {
    made(|p| unsafe { (c.f::<extern "system" fn(Ptr, *const Guid, *mut Ptr) -> i32>(0))(c.0, iid, p) })
}
unsafe fn nth(c: &Com, i: usize, n: i32) -> Option<Com> {
    let n = Number { kind: 3, pad: [0; 3], value: n as i64, rest: 0 };
    made(|p| unsafe { (c.f::<extern "system" fn(Ptr, Number, *mut Ptr) -> i32>(i))(c.0, n, p) })
}
unsafe fn count(c: &Com) -> i32 {
    let mut n = 0;
    unsafe { (c.f::<extern "system" fn(Ptr, *mut i32) -> i32>(7))(c.0, &mut n) };
    n
}

/// FolderItem's Path.
fn path(item: &Com) -> Option<String> {
    let mut s: *mut u16 = null_mut();
    // SAFETY: entry 11 is get_Path; the string is ours to free.
    unsafe {
        (item.f::<extern "system" fn(Ptr, *mut *mut u16) -> i32>(11))(item.0, &mut s);
        if s.is_null() {
            return None;
        }
        let t = String::from_utf16_lossy(std::slice::from_raw_parts(s, SysStringLen(s) as usize));
        SysFreeString(s);
        Some(t)
    }
}

/// Where an Explorer window is and what is picked there. None while it loads.
fn look(w: H) -> Option<(String, Option<String>)> {
    // SAFETY: the numbers follow IShellWindows (7 Count, 8 Item), IWebBrowser2
    // (18 Document, 37 HWND), IShellFolderViewDual (9 Folder, 10
    // SelectedItems), Folder2 (17 Self) and FolderItems (7 Count, 10 Item).
    unsafe {
        let all = made(|p| CoCreateInstance(&WINDOWS, null_mut(), 23, &IWINDOWS, p))?;
        let browser = (0..count(&all)).filter_map(|i| ask(&nth(&all, 8, i)?, &IBROWSER)).find(|b| {
            let mut h: H = 0;
            (b.f::<extern "system" fn(Ptr, *mut H) -> i32>(37))(b.0, &mut h);
            // Handles are 32 bits wide, and this one comes back as a signed number.
            h as i32 == w as i32
        })?;
        let view = ask(&get(&browser, 18)?, &IVIEW)?;
        let place = path(&get(&ask(&get(&view, 9)?, &IFOLDER2)?, 17)?)?;
        let picked = get(&view, 10).filter(|s| count(s) > 0).and_then(|s| path(&nth(&s, 10, 0)?));
        Some((place, picked))
    }
}

/// The folder to show for a place in Explorer, or None for what Satchel can't.
fn folder(place: &str, home: &Path) -> Option<PathBuf> {
    // Home and This PC: what Explorer shows when it wasn't told where to go.
    const STARTS: [&str; 2] = ["::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"];
    if STARTS.iter().any(|s| s.eq_ignore_ascii_case(place)) {
        return Some(home.to_owned());
    }
    let p = Path::new(place);
    (p.is_absolute() && p.is_dir()).then(|| p.to_owned())
}

extern "system" fn shown(_: H, _: u32, w: H, object: i32, _: i32, _: u32, _: u32) {
    if object != 0 || !matches!(win::class(w).as_str(), "CabinetWClass" | "ExploreWClass") {
        return;
    }
    let hide = STATE.with_borrow_mut(|s| {
        // SAFETY: plain questions. Numbers of closed windows are used again.
        s.known.retain(|k| unsafe { win::IsWindow(*k) } != 0);
        if s.known.contains(&w) {
            return false;
        }
        // SAFETY: as above. 0x10 = Shift.
        if unsafe { GetAsyncKeyState(0x10) } < 0 {
            s.known.push(w);
            return false;
        }
        if !s.new.iter().any(|n| n.w == w) {
            s.new.push(New { w, since: Instant::now(), there: None });
            // SAFETY: our own window; it wakes the loop until all is decided.
            unsafe { win::SetTimer(s.me, 1, 30, 0) };
        }
        true
    });
    if hide {
        win::show_quietly(w, false);
    }
}

/// Runs between messages, never inside the hook: asking Explorer lets other
/// messages in.
fn decide() {
    for mut n in STATE.with_borrow_mut(|s| std::mem::take(&mut s.new)) {
        // SAFETY: a plain question.
        if unsafe { win::IsWindow(n.w) } == 0 {
            continue;
        }
        let at = look(n.w);
        let target = at.as_ref().map(|(place, picked)| (folder(place, &theme::home()), picked));
        let leave = match target {
            Some((Some(dir), picked)) => {
                let there = *n.there.get_or_insert_with(Instant::now);
                if picked.is_none() && there.elapsed() < PICK {
                    STATE.with_borrow_mut(|s| s.new.push(n));
                    continue;
                }
                !open(&dir, picked.as_deref())
            }
            Some((None, _)) => true,
            None if n.since.elapsed() < PATIENCE => {
                STATE.with_borrow_mut(|s| s.new.push(n));
                continue;
            }
            None => true,
        };
        STATE.with_borrow_mut(|s| s.known.push(n.w));
        if leave {
            win::show_quietly(n.w, true);
            win::bring(n.w);
        } else {
            // SAFETY: works on any handle. 0x10 = close.
            unsafe { win::PostMessageW(n.w, 0x10, 0, 0) };
        }
    }
    STATE.with_borrow(|s| {
        if s.new.is_empty() {
            // SAFETY: our own window.
            unsafe { win::KillTimer(s.me, 1) };
        }
    });
}

fn open(dir: &Path, picked: Option<&str>) -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    let mut c = Command::new(me);
    match picked.filter(|p| Path::new(p).parent() == Some(dir)) {
        Some(p) => c.args(["--select", p]),
        None => c.arg(dir),
    };
    c.arg("--front").spawn().is_ok()
}

extern "system" fn window_proc(w: H, m: u32, wp: usize, lp: isize) -> isize {
    // SAFETY: standard message handling.
    unsafe {
        if m == 2 {
            win::PostQuitMessage(0);
            return 0;
        }
        win::DefWindowProcW(w, m, wp, lp)
    }
}

/// Stops the copy that watches, if there is one.
pub fn stop() {
    for w in win::find_all(CLASS) {
        // SAFETY: works on any handle. 0x10 = close.
        unsafe { win::PostMessageW(w, 0x10, 0, 0) };
    }
}

pub fn start() -> bool {
    std::env::current_exe().and_then(|e| Command::new(e).arg("--watch").spawn()).is_ok()
}

/// Watches until it is stopped. The newest copy takes over from older ones.
pub fn run() {
    stop();
    win::register(CLASS, window_proc);
    let me = win::create(CLASS, "", 0x80, Rect::default());
    let known = win::windows().into_iter().filter(|w| matches!(win::class(*w).as_str(), "CabinetWClass" | "ExploreWClass")).collect();
    STATE.set(State { me, known, new: vec![] });
    // SAFETY: start-up calls on the only thread. 0x8002 = a window was shown.
    unsafe {
        win::CoInitializeEx(null_mut(), 2);
        win::SetWinEventHook(0x8002, 0x8002, 0, shown, 0, 0, 0);
    }
    win::run_loop(decide);
    // Whatever is still undecided must not stay hidden.
    STATE.with_borrow(|s| s.new.iter().for_each(|n| win::show_quietly(n.w, true)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_what_satchel_can_show() {
        let home = Path::new("C:\\Users\\me");
        assert_eq!(folder("C:\\Windows", home), Some("C:\\Windows".into()));
        assert_eq!(folder("C:\\", home), Some("C:\\".into()));
        assert_eq!(folder("::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}", home), Some(home.into()));
        assert_eq!(folder("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", home), Some(home.into()));
        // The Recycle Bin, a file as zip archives are, a phone, nothing.
        for p in ["::{645FF040-5081-101B-9F08-00AA002F954E}", "C:\\Windows\\explorer.exe", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\\\\\\?\\usb#x", ""] {
            assert_eq!(folder(p, home), None, "{p}");
        }
    }
}
