//! Makes Satchel the program Windows opens folders and drives with, and undoes it.
//!
//! Only for the current user. Places that aren't folders on a disk (Control
//! Panel, This PC) have a class of their own and stay with Explorer. What was
//! set before is kept in the registry too, so it can be put back.
//!
//! Not every program asks Windows. The rest is caught by `watch`, which starts
//! when the user signs in.

use super::watch;
use kit::win::{reg_del, reg_del_empty, reg_get, reg_set, reg_text};
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
};

const CLASSES: &str = "Software\\Classes";
const SAVED: &str = "Software\\Satchel\\Folders";
/// What Windows starts when the user signs in: (key, name).
const RUN: (&str, &str) = ("Software\\Microsoft\\Windows\\CurrentVersion\\Run", "Satchel folders");
const KINDS: [&str; 2] = ["Directory", "Drive"];
/// Programs ask for this one by name, so an action with a name of our own
/// would miss them.
const VERB: &str = "open";

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHChangeNotify(event: i32, flags: u32, a: *const c_void, b: *const c_void);
}

/// Everything we change for one kind: (key, value, name of the copy).
fn values(classes: &str, kind: &str) -> [(String, &'static str, &'static str); 3] {
    let shell = format!("{classes}\\{kind}\\shell");
    let command = format!("{shell}\\{VERB}\\command");
    // A handler set here would go before the command.
    [(shell, "", "verb"), (command.clone(), "", "command"), (command, "DelegateExecute", "delegate")]
}

fn text(key: &str, name: &str) -> String {
    let b = reg_get(key, name).map_or(vec![], |v| v.1);
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&u).trim_end_matches('\0').to_owned()
}

/// Whatever folder Satchel was in: it may have been moved since.
fn ours(command: &str) -> bool {
    command.to_lowercase().ends_with("\\satchel.exe\" \"%1\"")
}

fn is_on(classes: &str) -> bool {
    KINDS.iter().all(|k| {
        let [verb, command, _] = values(classes, k);
        text(&verb.0, "").eq_ignore_ascii_case(VERB) && ours(&text(&command.0, ""))
    })
}

fn turn_on(classes: &str, saved: &str, exe: &Path) -> bool {
    let line = format!("\"{}\" \"%1\"", exe.display());
    KINDS.iter().all(|k| {
        let all = values(classes, k);
        let copy = format!("{saved}\\{k}");
        // Turned on twice, the copy would be of our own values.
        if !ours(&text(&all[1].0, "")) {
            for (key, name, to) in &all {
                match reg_get(key, name) {
                    Some((kind, data)) if !reg_set(&copy, to, kind, &data) => return false,
                    Some(_) => {}
                    None => reg_del(&copy, to),
                }
            }
        }
        reg_del(&all[2].0, all[2].1);
        // The command first: without it the action would lead nowhere.
        reg_set(&all[1].0, "", 1, &reg_text(&line)) && reg_set(&all[0].0, "", 1, &reg_text(VERB))
    })
}

/// What another program has set since then is left alone.
fn turn_off(classes: &str, saved: &str) {
    for k in KINDS {
        let all = values(classes, k);
        let copy = format!("{saved}\\{k}");
        let mine = ours(&text(&all[1].0, ""));
        let verb = text(&all[0].0, "").eq_ignore_ascii_case(VERB);
        for (i, (key, name, from)) in all.iter().enumerate() {
            if mine && (i > 0 || verb) {
                match reg_get(&copy, from) {
                    Some((kind, data)) => drop(reg_set(key, name, kind, &data)),
                    None => reg_del(key, name),
                }
            }
            reg_del(&copy, from);
        }
        let class = format!("{classes}\\{k}");
        for key in [&all[1].0, &format!("{class}\\shell\\{VERB}"), &all[0].0, &class, &copy] {
            reg_del_empty(key);
        }
    }
    reg_del_empty(saved);
    if let Some((above, _)) = saved.rsplit_once('\\') {
        reg_del_empty(above);
    }
}

pub fn on() -> bool {
    is_on(CLASSES)
}

/// False when it didn't work; then everything is as it was.
pub fn set(on: bool) -> bool {
    let ok = if on {
        let ok = std::env::current_exe().is_ok_and(|e| {
            let line = format!("\"{}\" --watch", e.display());
            turn_on(CLASSES, SAVED, &e) && reg_set(RUN.0, RUN.1, 1, &reg_text(&line))
        }) && is_on(CLASSES)
            && watch::start();
        if !ok {
            turn_off(CLASSES, SAVED);
            reg_del(RUN.0, RUN.1);
        }
        ok
    } else {
        watch::stop();
        reg_del(RUN.0, RUN.1);
        turn_off(CLASSES, SAVED);
        !is_on(CLASSES)
    };
    // SAFETY: "file types changed" takes no arguments.
    unsafe { SHChangeNotify(0x0800_0000, 0, std::ptr::null(), std::ptr::null()) };
    ok
}

/// After an update: the new version watches, if this Satchel did.
pub fn renew(exe: &Path) {
    if on() && text(RUN.0, RUN.1) == format!("\"{}\" --watch", exe.display()) {
        watch::start();
    }
}

/// The folder we were started with. Windows hands over a drive as "C:\", and the
/// \" in that reads as a quote. What is left, C:, would be the current folder of
/// that drive.
pub fn argument(s: &str) -> PathBuf {
    let s = s.trim_matches('"');
    PathBuf::from(if s.len() == 2 && s.ends_with(':') { format!("{s}\\") } else { s.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "C:\\My apps\\satchel.exe";

    /// Keys of its own for each test, never the real ones.
    fn keys(test: &str) -> (String, String) {
        let root = format!("Software\\SatchelTest-{}-{test}", std::process::id());
        (format!("{root}\\Classes"), format!("{root}\\Saved\\Folders"))
    }
    fn put(key: &str, name: &str, s: &str) {
        assert!(reg_set(key, name, 1, &reg_text(s)));
    }
    fn state(classes: &str) -> Vec<Option<(u32, Vec<u8>)>> {
        KINDS.iter().flat_map(|k| values(classes, k)).map(|(k, n, _)| reg_get(&k, n)).collect()
    }

    #[test]
    fn drives_as_windows_names_them() {
        assert_eq!(argument("C:\""), Path::new("C:\\"));
        assert_eq!(argument("C:\\"), Path::new("C:\\"));
        assert_eq!(argument("C:\\My apps"), Path::new("C:\\My apps"));
    }

    #[test]
    fn puts_back_what_was_there() {
        let (c, s) = keys("back");
        // Another file manager for folders, an empty value for drives.
        let [verb, command, delegate] = values(&c, "Directory");
        put(&verb.0, "", "open");
        put(&command.0, "", "other.exe \"%1\"");
        put(&delegate.0, delegate.1, "{1}");
        put(&values(&c, "Drive")[0].0, "", "");
        let before = state(&c);
        assert!(!is_on(&c));
        for _ in 0..2 {
            assert!(turn_on(&c, &s, Path::new(EXE)));
            assert!(is_on(&c));
            assert_eq!(reg_get(&delegate.0, delegate.1), None);
        }
        assert_eq!(text(&command.0, ""), "\"C:\\My apps\\satchel.exe\" \"%1\"");
        turn_off(&c, &s);
        assert_eq!(state(&c), before);
        turn_off(&c, &s);
        assert_eq!(state(&c), before, "off twice changes nothing");
        KINDS.iter().flat_map(|k| values(&c, k)).for_each(|(k, n, _)| reg_del(&k, n));
        clean(&c);
    }

    #[test]
    fn leaves_later_choices_alone() {
        let (c, s) = keys("later");
        assert!(turn_on(&c, &s, Path::new(EXE)));
        let command = &values(&c, "Directory")[1].0;
        put(command, "", "newer.exe \"%1\"");
        assert!(!is_on(&c));
        turn_off(&c, &s);
        assert_eq!(text(command, ""), "newer.exe \"%1\"");
        assert_eq!(text(&values(&c, "Directory")[0].0, ""), "open");
        assert_eq!(state(&c)[3..], [None, None, None]);
        KINDS.iter().flat_map(|k| values(&c, k)).for_each(|(k, n, _)| reg_del(&k, n));
        clean(&c);
    }

    fn clean(classes: &str) {
        for k in KINDS {
            for end in ["\\shell\\open\\command", "\\shell\\open", "\\shell", ""] {
                reg_del_empty(&format!("{classes}\\{k}{end}"));
            }
        }
        reg_del_empty(classes);
        reg_del_empty(classes.rsplit_once('\\').unwrap().0);
    }
}
