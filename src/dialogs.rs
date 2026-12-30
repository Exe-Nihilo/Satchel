//! Makes programs show Satchel where they would show Windows' window for
//! opening, saving or choosing a folder, and undoes it.
//!
//! Programs find those windows by number in the registry, where the user's own
//! entries come first. Ours name the library in `dialog/`. A copy of it is
//! used: programs keep it open, and then it couldn't be built again.
//! 32-bit programs look elsewhere and keep Windows' windows.

use super::settings_file;
use kit::win::{reg_del, reg_del_empty, reg_get, reg_set, reg_text};
use std::path::{Path, PathBuf};

const CLASSES: &str = "Software\\Classes\\CLSID";
const OURS: &str = "Software\\Satchel\\Dialogs";
/// Opening (also folders) and saving.
const DIALOGS: [&str; 2] = ["{DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}", "{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}"];
const FILE: &str = "satchel_dialog";
// LIBRARY: the library itself, in a release. Otherwise it is next to the program.
include!(concat!(env!("OUT_DIR"), "/dialog.rs"));

fn text(key: &str) -> Option<String> {
    value(key, "")
}

fn value(key: &str, name: &str) -> Option<String> {
    let b = reg_get(key, name)?.1;
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Some(String::from_utf16_lossy(&u).trim_end_matches('\0').to_owned()).filter(|s| !s.is_empty())
}

fn server(classes: &str, id: &str) -> String {
    format!("{classes}\\{id}\\InprocServer32")
}

fn ours(library: &str) -> bool {
    Path::new(library).file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with(FILE))
}

fn is_on(classes: &str) -> bool {
    DIALOGS.iter().all(|d| text(&server(classes, d)).is_some_and(|t| ours(&t) && Path::new(&t).is_file()))
}

fn turn_on(classes: &str, library: &Path) -> bool {
    // Another program that does the same keeps its place.
    if DIALOGS.iter().any(|d| text(&server(classes, d)).is_some_and(|t| !ours(&t))) {
        return false;
    }
    DIALOGS.iter().all(|d| {
        let key = server(classes, d);
        reg_set(&key, "ThreadingModel", 1, &reg_text("Apartment")) && reg_set(&key, "", 1, &reg_text(&library.to_string_lossy()))
    })
}

fn turn_off(classes: &str) {
    for d in DIALOGS {
        let key = server(classes, d);
        // Without a library it is what a failed start left behind.
        if text(&key).is_none_or(|t| ours(&t)) {
            reg_del(&key, "");
            reg_del(&key, "ThreadingModel");
            reg_del_empty(&key);
            reg_del_empty(&format!("{classes}\\{d}"));
        }
    }
}

/// Puts a copy of the library where building doesn't touch it.
fn install(exe: &Path, dir: &Path) -> Option<PathBuf> {
    let data = match LIBRARY {
        Some(l) => l.to_vec(),
        None => std::fs::read(exe.with_file_name(format!("{FILE}.dll"))).ok()?,
    };
    // Named after what is in it, because an older one may be in use.
    let mark = data.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3));
    std::fs::create_dir_all(dir).ok()?;
    let to = dir.join(format!("{FILE}-{mark:016x}.dll"));
    if std::fs::read(&to).ok().as_ref() != Some(&data) {
        std::fs::write(&to, &data).ok()?;
    }
    Some(to)
}

fn folder() -> PathBuf {
    settings_file().with_file_name("dialog")
}

/// Copies nobody needs. Those still in use can't be deleted and stay for now.
fn tidy(dir: &Path, keep: Option<&Path>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if ours(&e.path().to_string_lossy()) && Some(e.path().as_path()) != keep {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn on() -> bool {
    is_on(CLASSES)
}

/// False when it didn't work; then Windows' own windows are used. Programs that
/// are running may need a restart to notice.
pub fn set(on: bool) -> bool {
    if on && let Some(exe) = std::env::current_exe().ok()
        && let Some(library) = install(&exe, &folder())
        && reg_set(OURS, "program", 1, &reg_text(&exe.to_string_lossy()))
        && turn_on(CLASSES, &library)
        && is_on(CLASSES)
    {
        tidy(&folder(), Some(&library));
        return true;
    }
    turn_off(CLASSES);
    reg_del(OURS, "program");
    reg_del_empty(OURS);
    reg_del_empty("Software\\Satchel");
    tidy(&folder(), None);
    !on && !is_on(CLASSES)
}

/// After an update: programs get the new library, if they use this Satchel.
pub fn renew(exe: &Path) {
    renew_in(CLASSES, OURS, exe, &folder());
}

fn renew_in(classes: &str, ours: &str, exe: &Path, dir: &Path) {
    // When it fails the old library stays, which works as well.
    if is_on(classes)
        && value(ours, "program").is_some_and(|p| Path::new(&p) == exe)
        && let Some(library) = install(exe, dir)
        && turn_on(classes, &library)
    {
        tidy(dir, Some(&library));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_brings_its_library() {
        let c = format!("Software\\SatchelTest-{}-renew", std::process::id());
        let ours = format!("{c}\\Ours");
        let dir = std::env::temp_dir().join(format!("satchel-renew-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, copies) = (dir.join("satchel.exe"), dir.join("dialog"));
        let put = |s: &str| std::fs::write(dir.join(format!("{FILE}.dll")), s).unwrap();
        let used = || text(&server(&c, DIALOGS[1])).map(|p| std::fs::read_to_string(p).unwrap());
        put("old");
        // Not turned on: stays so.
        assert!(reg_set(&ours, "program", 1, &reg_text(&exe.to_string_lossy())));
        renew_in(&c, &ours, &exe, &copies);
        assert_eq!(used(), None);
        assert!(turn_on(&c, &install(&exe, &copies).unwrap()));
        put("new");
        // Another Satchel is the one in use.
        renew_in(&c, &ours, &dir.join("other.exe"), &copies);
        assert_eq!(used().as_deref(), Some("old"));
        renew_in(&c, &ours, &exe, &copies);
        assert_eq!(used().as_deref(), Some("new"));
        assert_eq!(std::fs::read_dir(&copies).unwrap().count(), 1);
        turn_off(&c);
        reg_del(&ours, "program");
        reg_del_empty(&ours);
        reg_del_empty(&c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn registers_and_leaves_nothing() {
        // A key of its own, never the real one.
        let c = format!("Software\\SatchelTest-{}-dialogs", std::process::id());
        let library = std::env::temp_dir().join(format!("{FILE}-test-{}.dll", std::process::id()));
        std::fs::write(&library, "").unwrap();
        assert!(!is_on(&c) && turn_on(&c, &library) && is_on(&c));
        std::fs::remove_file(&library).unwrap();
        assert!(!is_on(&c), "a library that is gone doesn't count");
        turn_off(&c);
        assert!(DIALOGS.iter().all(|d| reg_get(&server(&c, d), "ThreadingModel").is_none()));
        // Someone else's stays.
        let key = server(&c, DIALOGS[0]);
        assert!(reg_set(&key, "", 1, &reg_text("C:\\other.dll")) && !turn_on(&c, &library));
        turn_off(&c);
        assert_eq!(text(&key).as_deref(), Some("C:\\other.dll"));
        reg_del(&key, "");
        for k in [&key, &format!("{c}\\{}", DIALOGS[0]), &c] {
            reg_del_empty(k);
        }
    }
}
