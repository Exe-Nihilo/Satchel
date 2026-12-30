//! Stands in for Windows' windows for opening, saving and choosing a folder.
//!
//! Programs load this library because it is registered (see `dialogs.rs`) under
//! the numbers of Windows' own dialogs. It runs inside those programs, so
//! nothing here may ever stop one: it keeps a real dialog of Windows, passes
//! everything on to it, and shows that one whenever Satchel can't do what was
//! asked or doesn't answer. No panic leaves this library.

use std::{
    cell::RefCell,
    ffi::c_void,
    io::{Read, Write},
    os::windows::io::AsRawHandle,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::null_mut,
    sync::atomic::{AtomicU32, Ordering},
};

type Ptr = *mut c_void;
type H = isize;
type Hr = i32;

const OK: Hr = 0;
const NO_INTERFACE: Hr = 0x8000_4002_u32 as i32;
const BAD_POINTER: Hr = 0x8000_4003_u32 as i32;
const FAILED: Hr = 0x8000_4005_u32 as i32;
const CANCELLED: Hr = 0x8007_04C7_u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guid(u32, u16, u16, [u8; 8]);

const OPEN: Guid = Guid(0xdc1c5a9c, 0xe88a, 0x4dde, [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7]);
const SAVE: Guid = Guid(0xc0b4e2f3, 0xba21, 0x4773, [0x8d, 0xba, 0x33, 0x5e, 0xc9, 0x46, 0xeb, 0x8b]);
const IUNKNOWN: Guid = Guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IFACTORY: Guid = Guid(1, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IMODAL: Guid = Guid(0xb4db1657, 0x70d7, 0x485e, [0x8e, 0x3e, 0x6f, 0xcb, 0x5a, 0x5c, 0x18, 0x02]);
const IDIALOG: Guid = Guid(0x42f85136, 0xdb7e, 0x439c, [0x85, 0xf1, 0xe4, 0x07, 0x5d, 0x13, 0x5f, 0xc8]);
const IOPEN: Guid = Guid(0xd57c7288, 0xd4ad, 0x4768, [0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60]);
const ISAVE: Guid = Guid(0x84bccd23, 0x5fde, 0x4cdb, [0xae, 0xa4, 0xaf, 0x64, 0xb8, 0x3d, 0x78, 0xab]);
/// Extra controls in the window: Satchel has no place for those.
const ICUSTOMIZE: Guid = Guid(0xe6fdd21a, 0x163f, 0x4975, [0x9c, 0x8c, 0xa6, 0x9f, 0x1b, 0xa3, 0x70, 0x34]);
/// Can be asked of the real dialog without giving up on ours.
const PASSED: [Guid; 3] = [
    // IFileDialog2: the text of "Cancel" and the like.
    Guid(0x61744fc7, 0x85b5, 0x4791, [0xa9, 0xb0, 0x27, 0x22, 0x76, 0x30, 0x9b, 0x13]),
    // IOleWindow and IObjectWithSite.
    Guid(0x114, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]),
    Guid(0xfc4801a3, 0x2ba9, 0x11cf, [0xa2, 0x29, 0x00, 0xaa, 0x00, 0x3d, 0x73, 0x52]),
];
const IITEM: Guid = Guid(0x43826d1e, 0xe718, 0x42ee, [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe]);

#[repr(C)]
struct Message {
    w: H,
    m: u32,
    wp: usize,
    lp: isize,
    time: u32,
    at: [i32; 2],
    more: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnableWindow(w: H, on: i32) -> i32;
    fn IsWindowEnabled(w: H) -> i32;
    fn GetAncestor(w: H, what: u32) -> H;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn MsgWaitForMultipleObjectsEx(n: u32, h: *const H, ms: u32, mask: u32, flags: u32) -> u32;
    fn PeekMessageW(m: *mut Message, w: H, a: u32, b: u32, remove: u32) -> i32;
    fn TranslateMessage(m: *const Message) -> i32;
    fn DispatchMessageW(m: *const Message) -> isize;
    fn PostQuitMessage(code: i32);
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn SHParseDisplayName(s: *const u16, ctx: Ptr, out: *mut Ptr, want: u32, got: *mut u32) -> Hr;
    fn SHSimpleIDListFromPath(s: *const u16) -> Ptr;
    fn SHCreateItemFromIDList(l: Ptr, iid: *const Guid, out: *mut Ptr) -> Hr;
    fn SHCreateShellItemArrayFromIDLists(n: u32, l: *const Ptr, out: *mut Ptr) -> Hr;
}
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemAlloc(n: usize) -> Ptr;
    fn CoTaskMemFree(p: Ptr);
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: H, flags: u32) -> H;
    fn GetProcAddress(m: H, name: *const u8) -> Ptr;
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(root: H, key: *const u16, name: *const u16, flags: u32, kind: *mut u32, data: Ptr, size: *mut u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
/// # Safety
/// `p` is null or a zero-terminated string.
unsafe fn text(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: read up to the zero.
    unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p, (0..).take_while(|i| *p.add(*i) != 0).count())) }
}

fn guard(f: impl FnOnce() -> Hr) -> Hr {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(FAILED)
}

/// Entry `i` of an object's function table.
///
/// # Safety
/// `p` is a COM object and `F` the exact signature of that entry.
unsafe fn entry<F: Copy>(p: Ptr, i: usize) -> F {
    // SAFETY: a COM pointer points at a pointer to its function table.
    unsafe { std::mem::transmute_copy(&*(*(p as *const *const *const c_void)).add(i)) }
}
unsafe fn hold(p: Ptr) {
    // SAFETY: entry 1 is always AddRef.
    unsafe { entry::<extern "system" fn(Ptr) -> u32>(p, 1)(p) };
}
unsafe fn let_go(p: Ptr) {
    if !p.is_null() {
        // SAFETY: entry 2 is always Release.
        unsafe { entry::<extern "system" fn(Ptr) -> u32>(p, 2)(p) };
    }
}

// ---- what was asked ----

#[derive(Default)]
struct Asked {
    types: Vec<(String, String)>,
    type_at: u32,
    folder: Option<String>,
    usual: Option<String>,
    name: String,
    title: String,
    button: String,
    label: String,
    ext: Option<String>,
    /// Satchel can't do this one.
    windows: bool,
    /// Who wants to hear about it: (number, IFileDialogEvents).
    ears: Vec<(u32, Ptr)>,
    results: Vec<PathBuf>,
    /// The program itself closed the dialog, with this.
    closed: Option<Hr>,
}

/// The options that matter here, by their names in Windows.
const OVERWRITE_PROMPT: u32 = 0x2;
const PICK_FOLDERS: u32 = 0x20;
const ALL_NON_STORAGE: u32 = 0x80;
const MULTI: u32 = 0x200;
const FILE_MUST_EXIST: u32 = 0x1000;
const CREATE_PROMPT: u32 = 0x2000;
const NO_DEREFERENCE: u32 = 0x10_0000;

fn request(a: &Asked, save: bool, options: u32, owner: H, app: &str) -> String {
    let mut s = String::new();
    // A line break inside a value would start another one.
    let mut line = |k: &str, v: &str| s += &format!("{k} {}\n", v.replace(['\r', '\n'], " "));
    let has = |o: u32| options & o != 0;
    line("kind", if save { "save" } else if has(PICK_FOLDERS) { "folder" } else { "open" });
    line("app", app);
    line("owner", &owner.to_string());
    for (k, on) in [("multi", MULTI), ("must-exist", FILE_MUST_EXIST), ("ask-create", CREATE_PROMPT), ("ask-replace", OVERWRITE_PROMPT), ("keep-links", NO_DEREFERENCE)] {
        if has(on) {
            line(k, "");
        }
    }
    for (k, v) in [("folder", &a.folder), ("usual", &a.usual), ("ext", &a.ext)] {
        if let Some(v) = v {
            line(k, v);
        }
    }
    for (k, v) in [("title", &a.title), ("button", &a.button), ("label", &a.label), ("name", &a.name)] {
        if !v.is_empty() {
            line(k, v);
        }
    }
    for (name, patterns) in &a.types {
        line("type", &format!("{patterns}|{name}"));
    }
    // Programs count from 1.
    line("type-at", &a.type_at.saturating_sub(1).to_string());
    s
}

/// (place of the kind of file, what was picked)
fn answer(s: &str) -> Option<(u32, Vec<PathBuf>)> {
    let get = |k: &'static str| s.lines().filter_map(move |l| l.strip_prefix(k)?.strip_prefix(' '));
    let v: Vec<PathBuf> = get("path").map(PathBuf::from).collect();
    let good = !v.is_empty() && v.iter().all(|p| p.is_absolute());
    good.then(|| (get("type-at").next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0) + 1, v))
}

fn satchel() -> Option<PathBuf> {
    // For tests, which must not depend on what is registered.
    if let Some(p) = std::env::var_os("SATCHEL_PICKER") {
        return Some(p.into()).filter(|p: &PathBuf| p.is_file());
    }
    let (mut b, mut n) = ([0u16; 1024], 2048);
    // SAFETY: the size of the buffer goes along. 2 = only text, HKCU.
    let ok = unsafe { RegGetValueW(0x8000_0001_u32 as i32 as isize, wide("Software\\Satchel\\Dialogs").as_ptr(), wide("program").as_ptr(), 2, null_mut(), b.as_mut_ptr().cast(), &mut n) } == 0;
    // SAFETY: Windows ends it with a zero.
    ok.then(|| PathBuf::from(unsafe { text(b.as_ptr()) })).filter(|p| p.is_file())
}

enum End {
    Picked(u32, Vec<PathBuf>),
    Cancelled,
    /// Satchel didn't start or didn't finish properly.
    Broken,
}

/// Runs Satchel and keeps this program's windows alive meanwhile.
fn ask_satchel(exe: &Path, request: String, closed: &dyn Fn() -> bool) -> End {
    let Ok(mut c) = Command::new(exe).arg("--pick").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return End::Broken };
    // SAFETY: lets the new program come to the front.
    unsafe { AllowSetForegroundWindow(c.id()) };
    let (Some(mut to), Some(mut from)) = (c.stdin.take(), c.stdout.take()) else {
        stop(&mut c);
        return End::Broken;
    };
    // On threads, because a full pipe would stop both programs.
    std::thread::spawn(move || drop(to.write_all(request.as_bytes())));
    let read = std::thread::spawn(move || {
        let mut v = vec![];
        from.read_to_end(&mut v).ok().map(|_| String::from_utf8_lossy(&v).into_owned())
    });
    let process = c.as_raw_handle() as H;
    // SAFETY: the usual message loop, which also ends with the process. 0x4FF =
    // any message, 4 = also those that were seen but not taken.
    unsafe {
        loop {
            match MsgWaitForMultipleObjectsEx(1, &process, 0xFFFF_FFFF, 0x4FF, 4) {
                0 => break,
                1 => {}
                _ => {
                    stop(&mut c);
                    return End::Broken;
                }
            }
            let mut m: Message = std::mem::zeroed();
            while PeekMessageW(&mut m, 0, 0, 0, 1) != 0 {
                // The program ends: that is for its own loop to see.
                if m.m == 0x12 {
                    stop(&mut c);
                    PostQuitMessage(m.wp as i32);
                    return End::Cancelled;
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            if closed() {
                stop(&mut c);
                return End::Cancelled;
            }
        }
    }
    match (c.wait().ok().and_then(|s| s.code()), read.join().ok().flatten()) {
        (Some(0), Some(s)) => answer(&s).map_or(End::Broken, |(t, v)| End::Picked(t, v)),
        (Some(1), _) => End::Cancelled,
        _ => End::Broken,
    }
}

fn stop(c: &mut Child) {
    let _ = c.kill();
    let _ = c.wait();
}

/// An id list for a path. A file that is about to be saved need not exist.
fn list_of(p: &Path) -> Option<Ptr> {
    use std::os::windows::ffi::OsStrExt;
    let s: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    let mut l = null_mut();
    // SAFETY: the string outlives the calls; the caller frees the list.
    unsafe {
        if SHParseDisplayName(s.as_ptr(), null_mut(), &mut l, 0, null_mut()) < 0 || l.is_null() {
            l = SHSimpleIDListFromPath(s.as_ptr());
        }
    }
    (!l.is_null()).then_some(l)
}

fn give_item(p: &Path, out: *mut Ptr) -> Hr {
    if out.is_null() {
        return BAD_POINTER;
    }
    // SAFETY: `out` was checked, and the list is freed once.
    unsafe {
        *out = null_mut();
        let Some(l) = list_of(p) else { return FAILED };
        let hr = SHCreateItemFromIDList(l, &IITEM, out);
        CoTaskMemFree(l);
        hr
    }
}

fn give_items(v: &[PathBuf], out: *mut Ptr) -> Hr {
    if out.is_null() {
        return BAD_POINTER;
    }
    let l: Vec<Ptr> = v.iter().filter_map(|p| list_of(p)).collect();
    // SAFETY: `out` was checked, and each list is freed once.
    unsafe {
        *out = null_mut();
        let hr = if l.len() == v.len() { SHCreateShellItemArrayFromIDLists(l.len() as u32, l.as_ptr(), out) } else { FAILED };
        l.iter().for_each(|l| CoTaskMemFree(*l));
        hr
    }
}

/// The path of an IShellItem, if it is on a disk.
unsafe fn path_of(item: Ptr) -> Option<String> {
    if item.is_null() {
        return None;
    }
    let mut p: *mut u16 = null_mut();
    // SAFETY: entry 5 is GetDisplayName, 0x80058000 asks for the path. The
    // string is ours to free.
    unsafe {
        entry::<extern "system" fn(Ptr, u32, *mut *mut u16) -> Hr>(item, 5)(item, 0x8005_8000, &mut p);
        let s = text(p);
        CoTaskMemFree(p.cast());
        Some(s).filter(|s| !s.is_empty())
    }
}

// ---- the dialog ----

#[repr(C)]
struct Dialog {
    table: *const *const c_void,
    count: AtomicU32,
    save: bool,
    /// Windows' own dialog, as IFileOpenDialog or IFileSaveDialog.
    real: Ptr,
    asked: RefCell<Asked>,
}

impl Dialog {
    /// Never held while anything else is called, so it can't be taken twice.
    fn with<T>(&self, f: impl FnOnce(&mut Asked) -> T) -> T {
        f(&mut self.asked.borrow_mut())
    }
    fn options(&self) -> u32 {
        let mut o = 0;
        // SAFETY: entry 10 is GetOptions.
        unsafe { entry::<extern "system" fn(Ptr, *mut u32) -> Hr>(self.real, 10)(self.real, &mut o) };
        o
    }
    fn first(&self) -> Option<PathBuf> {
        self.with(|a| a.results.first().cloned())
    }

    fn show_real(&self, owner: H) -> Hr {
        self.with(|a| a.results.clear());
        // SAFETY: entry 3 is Show.
        unsafe { entry::<extern "system" fn(Ptr, H) -> Hr>(self.real, 3)(self.real, owner) }
    }

    fn show(&self, me: Ptr, owner: H) -> Hr {
        let options = self.options();
        let app = std::env::current_exe().ok().and_then(|e| Some(e.file_name()?.to_string_lossy().into_owned())).unwrap_or_default();
        let ours = !self.with(|a| {
            a.results.clear();
            a.closed = None;
            a.windows
        }) && options & ALL_NON_STORAGE == 0
            && !app.eq_ignore_ascii_case("satchel.exe");
        let Some(exe) = satchel().filter(|_| ours) else { return self.show_real(owner) };
        // SAFETY: plain questions about a window. 2 = the window it is part of.
        let top = if owner == 0 { 0 } else { unsafe { GetAncestor(owner, 2) } };
        loop {
            let request = self.with(|a| request(a, self.save, options, top, &app));
            // SAFETY: works on any handle. The window that asks has to wait.
            let locked = top != 0 && unsafe { IsWindowEnabled(top) } != 0;
            if locked {
                unsafe { EnableWindow(top, 0) };
            }
            let end = catch_unwind(AssertUnwindSafe(|| ask_satchel(&exe, request, &|| self.with(|a| a.closed.is_some()))));
            if locked {
                unsafe { EnableWindow(top, 1) };
            }
            if let Some(hr) = self.with(|a| a.closed.take()) {
                return hr;
            }
            match end.unwrap_or(End::Broken) {
                End::Broken => return self.show_real(owner),
                End::Cancelled => return CANCELLED,
                End::Picked(at, v) => {
                    self.with(|a| {
                        a.type_at = if a.types.is_empty() { a.type_at } else { at };
                        a.results = v;
                    });
                }
            }
            if self.agreed(me) {
                return OK;
            }
            // The program said no, and has told the user why. Again, from there.
            self.with(|a| {
                let Some(p) = a.results.first() else { return };
                a.folder = p.parent().map(|d| d.to_string_lossy().into_owned());
                a.name = p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                a.results.clear();
            });
        }
    }

    /// Asks the program whether it takes what was picked.
    fn agreed(&self, me: Ptr) -> bool {
        let ears: Vec<Ptr> = self.with(|a| a.ears.iter().map(|e| e.1).collect());
        // SAFETY: entry 3 of IFileDialogEvents is OnFileOk. Each is held during
        // the call, as it may take itself off the list. 1 = no.
        unsafe {
            ears.iter().for_each(|e| hold(*e));
            let fine = ears.iter().all(|e| entry::<extern "system" fn(Ptr, Ptr) -> Hr>(*e, 3)(*e, me) != 1);
            ears.iter().for_each(|e| let_go(*e));
            fine
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        // SAFETY: we own one reference to each.
        unsafe {
            self.asked.get_mut().ears.iter().for_each(|e| let_go(e.1));
            let_go(self.real);
        }
    }
}

/// # Safety
/// Only called with pointers that `make` gave out.
unsafe fn of<'a>(p: Ptr) -> &'a Dialog {
    // SAFETY: see above; the caller holds a reference.
    unsafe { &*(p as *const Dialog) }
}

extern "system" fn query(me: Ptr, iid: *const Guid, out: *mut Ptr) -> Hr {
    guard(|| {
        if iid.is_null() || out.is_null() {
            return BAD_POINTER;
        }
        // SAFETY: both were checked.
        unsafe {
            let (d, id) = (of(me), *iid);
            *out = null_mut();
            if [IUNKNOWN, IMODAL, IDIALOG, if d.save { ISAVE } else { IOPEN }].contains(&id) {
                d.count.fetch_add(1, Ordering::Relaxed);
                *out = me;
                return OK;
            }
            if id != ICUSTOMIZE && !PASSED.contains(&id) {
                return NO_INTERFACE;
            }
            let hr = entry::<extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hr>(d.real, 0)(d.real, iid, out);
            if id == ICUSTOMIZE && hr >= 0 {
                d.with(|a| a.windows = true);
            }
            hr
        }
    })
}
extern "system" fn add_ref(me: Ptr) -> u32 {
    // SAFETY: called on a living object.
    unsafe { of(me) }.count.fetch_add(1, Ordering::Relaxed) + 1
}
extern "system" fn release(me: Ptr) -> u32 {
    // SAFETY: the last one to let go frees it, once.
    unsafe {
        let n = of(me).count.fetch_sub(1, Ordering::AcqRel) - 1;
        if n == 0 {
            guard(|| {
                drop(Box::from_raw(me as *mut Dialog));
                OK
            });
        }
        n
    }
}
extern "system" fn show(me: Ptr, owner: H) -> Hr {
    // SAFETY: called on a living object, here and in all of the following. The
    // numbers are the places in IFileDialog's function table.
    guard(|| unsafe {
        // It must outlive the call, whatever the program does meanwhile.
        add_ref(me);
        let hr = catch_unwind(AssertUnwindSafe(|| of(me).show(me, owner))).unwrap_or(FAILED);
        release(me);
        hr
    })
}

/// Functions that only pass on to the real dialog.
macro_rules! pass {
    ($($name:ident $i:literal ($($a:ident: $t:ty),*);)*) => {$(
        extern "system" fn $name(me: Ptr $(, $a: $t)*) -> Hr {
            guard(|| unsafe {
                let d = of(me);
                entry::<extern "system" fn(Ptr $(, $t)*) -> Hr>(d.real, $i)(d.real $(, $a)*)
            })
        }
    )*};
}
/// The same with one value, which is also noted down.
macro_rules! noted {
    ($($name:ident $i:literal $t:ty => $note:expr;)*) => {$(
        extern "system" fn $name(me: Ptr, v: $t) -> Hr {
            guard(|| unsafe {
                let d = of(me);
                let hr = entry::<extern "system" fn(Ptr, $t) -> Hr>(d.real, $i)(d.real, v);
                if hr >= 0 {
                    let note: unsafe fn(&Dialog, $t) = $note;
                    note(d, v);
                }
                hr
            })
        }
    )*};
}

pass! {
    set_options 9 (o: u32);
    get_options 10 (o: *mut u32);
    add_place 21 (item: Ptr, at: i32);
    set_client 24 (id: *const Guid);
    clear_client 25 ();
    set_properties 28 (store: Ptr);
    set_collected 29 (list: Ptr, more: i32);
    get_properties 30 (out: *mut Ptr);
    apply_properties 31 (item: Ptr, store: Ptr, w: H, sink: Ptr);
}
noted! {
    set_type_at 5 u32 => |d, n| d.with(|a| a.type_at = n);
    set_usual 11 Ptr => |d, i| { let p = path_of(i); d.with(|a| a.usual = p) };
    set_folder 12 Ptr => |d, i| { let p = path_of(i); d.with(|a| a.folder = p) };
    set_name 15 *const u16 => |d, s| { let s = text(s); d.with(|a| a.name = s) };
    set_title 17 *const u16 => |d, s| { let s = text(s); d.with(|a| a.title = s) };
    set_button 18 *const u16 => |d, s| { let s = text(s); d.with(|a| a.button = s) };
    set_label 19 *const u16 => |d, s| { let s = text(s); d.with(|a| a.label = s) };
    set_ext 22 *const u16 => |d, s| { let e = (!s.is_null()).then(|| text(s)); d.with(|a| a.ext = e) };
    close 23 Hr => |d, hr| d.with(|a| a.closed = Some(hr));
    // Only Windows' own window can leave out what the program doesn't want.
    set_filter 26 Ptr => |d, f| d.with(|a| a.windows |= !f.is_null());
    set_save_as 27 Ptr => |d, i| {
        let Some(p) = path_of(i).map(PathBuf::from) else { return };
        d.with(|a| {
            a.folder = p.parent().map(|d| d.to_string_lossy().into_owned());
            a.name = p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        });
    };
}

extern "system" fn set_types(me: Ptr, n: u32, v: *const [*const u16; 2]) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        let hr = entry::<extern "system" fn(Ptr, u32, *const [*const u16; 2]) -> Hr>(d.real, 4)(d.real, n, v);
        if hr >= 0 && !v.is_null() {
            let types = std::slice::from_raw_parts(v, n as usize).iter().map(|t| (text(t[0]), text(t[1]))).collect();
            d.with(|a| a.types = types);
        }
        hr
    })
}
extern "system" fn get_type_at(me: Ptr, out: *mut u32) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        if !out.is_null() && d.first().is_some() {
            *out = d.with(|a| a.type_at);
            return OK;
        }
        entry::<extern "system" fn(Ptr, *mut u32) -> Hr>(d.real, 6)(d.real, out)
    })
}
extern "system" fn advise(me: Ptr, ear: Ptr, out: *mut u32) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        let hr = entry::<extern "system" fn(Ptr, Ptr, *mut u32) -> Hr>(d.real, 7)(d.real, ear, out);
        if hr >= 0 && !ear.is_null() && !out.is_null() {
            hold(ear);
            d.with(|a| a.ears.push((*out, ear)));
        }
        hr
    })
}
extern "system" fn unadvise(me: Ptr, n: u32) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        let gone = d.with(|a| a.ears.iter().position(|e| e.0 == n).map(|i| a.ears.remove(i)));
        gone.iter().for_each(|e| let_go(e.1));
        entry::<extern "system" fn(Ptr, u32) -> Hr>(d.real, 8)(d.real, n)
    })
}
extern "system" fn get_folder(me: Ptr, out: *mut Ptr) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        match d.first().as_deref().and_then(Path::parent) {
            Some(p) => give_item(p, out),
            None => entry::<extern "system" fn(Ptr, *mut Ptr) -> Hr>(d.real, 13)(d.real, out),
        }
    })
}
fn one(me: Ptr, i: usize, out: *mut Ptr) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        match d.first() {
            Some(p) => give_item(&p, out),
            None => entry::<extern "system" fn(Ptr, *mut Ptr) -> Hr>(d.real, i)(d.real, out),
        }
    })
}
extern "system" fn get_selection(me: Ptr, out: *mut Ptr) -> Hr {
    one(me, 14, out)
}
extern "system" fn get_result(me: Ptr, out: *mut Ptr) -> Hr {
    one(me, 20, out)
}
fn many(me: Ptr, i: usize, out: *mut Ptr) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        let v = d.with(|a| a.results.clone());
        if v.is_empty() { entry::<extern "system" fn(Ptr, *mut Ptr) -> Hr>(d.real, i)(d.real, out) } else { give_items(&v, out) }
    })
}
extern "system" fn get_results(me: Ptr, out: *mut Ptr) -> Hr {
    many(me, 27, out)
}
extern "system" fn get_selected(me: Ptr, out: *mut Ptr) -> Hr {
    many(me, 28, out)
}
extern "system" fn get_name(me: Ptr, out: *mut *mut u16) -> Hr {
    guard(|| unsafe {
        let d = of(me);
        let Some(p) = d.first().filter(|_| !out.is_null()) else { return entry::<extern "system" fn(Ptr, *mut *mut u16) -> Hr>(d.real, 16)(d.real, out) };
        let s = wide(&p.file_name().unwrap_or(p.as_os_str()).to_string_lossy());
        let to = CoTaskMemAlloc(s.len() * 2) as *mut u16;
        if to.is_null() {
            return FAILED;
        }
        to.copy_from_nonoverlapping(s.as_ptr(), s.len());
        *out = to;
        OK
    })
}

#[repr(transparent)]
struct Table<const N: usize>([*const c_void; N]);
// SAFETY: addresses of functions, never changed.
unsafe impl<const N: usize> Sync for Table<N> {}

macro_rules! table {
    ($($f:ident)*; $($more:ident)*) => { Table([$($f as *const c_void,)* $($more as *const c_void,)*]) };
}
macro_rules! dialog_table {
    ($($more:ident)*) => { table!(query add_ref release show set_types set_type_at get_type_at advise unadvise set_options get_options set_usual set_folder get_folder get_selection set_name get_name set_title set_button set_label get_result add_place set_ext close set_client clear_client set_filter; $($more)*) };
}
static OPEN_TABLE: Table<29> = dialog_table!(get_results get_selected);
static SAVE_TABLE: Table<32> = dialog_table!(set_save_as set_properties set_collected get_properties apply_properties);

/// Windows' own dialog, straight from its library: by its number we would only
/// find ourselves.
fn real(save: bool) -> Result<Ptr, Hr> {
    let (class, iid) = if save { (SAVE, ISAVE) } else { (OPEN, IOPEN) };
    // SAFETY: the library stays loaded. 0x800 = only from the system folder.
    // Entry 3 of IClassFactory is CreateInstance.
    unsafe {
        let m = LoadLibraryExW(wide("comdlg32.dll").as_ptr(), 0, 0x800);
        let f = if m == 0 { null_mut() } else { GetProcAddress(m, c"DllGetClassObject".as_ptr().cast()) };
        if f.is_null() {
            return Err(FAILED);
        }
        let f: extern "system" fn(*const Guid, *const Guid, *mut Ptr) -> Hr = std::mem::transmute(f);
        let (mut factory, mut out) = (null_mut(), null_mut());
        let hr = f(&class, &IFACTORY, &mut factory);
        if hr < 0 || factory.is_null() {
            return Err(if hr < 0 { hr } else { FAILED });
        }
        let hr = entry::<extern "system" fn(Ptr, Ptr, *const Guid, *mut Ptr) -> Hr>(factory, 3)(factory, null_mut(), &iid, &mut out);
        let_go(factory);
        if hr < 0 || out.is_null() { Err(if hr < 0 { hr } else { FAILED }) } else { Ok(out) }
    }
}

fn make(save: bool, iid: *const Guid, out: *mut Ptr) -> Hr {
    let real = match real(save) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let table = if save { SAVE_TABLE.0.as_ptr() } else { OPEN_TABLE.0.as_ptr() };
    let me = Box::into_raw(Box::new(Dialog { table, count: AtomicU32::new(1), save, real, asked: RefCell::default() })) as Ptr;
    let hr = query(me, iid, out);
    release(me);
    hr
}

// ---- what Windows asks the library for ----

/// Two objects that live as long as the library, one for each dialog.
#[repr(C)]
struct Factory(*const *const c_void, bool);
// SAFETY: never changed.
unsafe impl Sync for Factory {}
static FACTORY_TABLE: Table<5> = Table([factory_query as *const c_void, forever as *const c_void, forever as *const c_void, factory_make as *const c_void, factory_lock as *const c_void]);
static FACTORIES: [Factory; 2] = [Factory((&raw const FACTORY_TABLE).cast(), false), Factory((&raw const FACTORY_TABLE).cast(), true)];

extern "system" fn factory_query(me: Ptr, iid: *const Guid, out: *mut Ptr) -> Hr {
    if iid.is_null() || out.is_null() {
        return BAD_POINTER;
    }
    // SAFETY: both were checked.
    unsafe {
        let ok = [IUNKNOWN, IFACTORY].contains(&*iid);
        *out = if ok { me } else { null_mut() };
        if ok { OK } else { NO_INTERFACE }
    }
}
extern "system" fn forever(_: Ptr) -> u32 {
    1
}
extern "system" fn factory_make(me: Ptr, outer: Ptr, iid: *const Guid, out: *mut Ptr) -> Hr {
    guard(|| {
        if iid.is_null() || out.is_null() {
            return BAD_POINTER;
        }
        // SAFETY: `out` was checked; `me` is one of the two above.
        let save = unsafe {
            *out = null_mut();
            (*(me as *const Factory)).1
        };
        // Being part of another object isn't possible.
        if outer.is_null() { make(save, iid, out) } else { 0x8004_0110_u32 as i32 }
    })
}
extern "system" fn factory_lock(_: Ptr, _: i32) -> Hr {
    OK
}

/// # Safety
/// Called by Windows with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(class: *const Guid, iid: *const Guid, out: *mut Ptr) -> Hr {
    if class.is_null() || out.is_null() {
        return BAD_POINTER;
    }
    // SAFETY: both were checked.
    let which = match unsafe { *class } {
        OPEN => 0,
        SAVE => 1,
        _ => {
            unsafe { *out = null_mut() };
            return 0x8004_0111_u32 as i32;
        }
    };
    factory_query((&raw const FACTORIES[which]) as Ptr, iid, out)
}

/// Never: a thread of ours may still be running.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> Hr {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_lines() {
        let a = Asked { types: vec![("Text".into(), "*.txt".into())], type_at: 1, name: "a\nkind folder".into(), ext: Some("txt".into()), ..Asked::default() };
        let s = request(&a, true, OVERWRITE_PROMPT, 7, "x.exe");
        assert_eq!(s, "kind save\napp x.exe\nowner 7\nask-replace \next txt\nname a kind folder\ntype *.txt|Text\ntype-at 0\n");
        assert!(request(&a, false, PICK_FOLDERS | MULTI, 0, "").starts_with("kind folder\napp \nowner 0\nmulti \n"));
    }

    #[test]
    fn answers_are_checked() {
        assert_eq!(answer("type-at 1\npath C:\\a b.txt\npath C:\\c\n"), Some((2, vec!["C:\\a b.txt".into(), "C:\\c".into()])));
        assert_eq!((answer(""), answer("type-at 0\npath a.txt\n")), (None, None));
    }
}
