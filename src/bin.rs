//! The Recycle Bin: what is in it, restoring and deleting for good.
//!
//! Every drive has a folder `$Recycle.Bin` with one folder per user. A
//! deleted thing lies there as `$R` and some letters, next to a small `$I`
//! file with the same letters that says where it was and when it went.

use super::model::{Entry, bad_name};
use std::{
    ffi::c_void,
    io,
    path::{Path, PathBuf},
};

/// Stands in for a path where the bin is shown. Not a real one.
pub const PLACE: &str = "Recycle Bin";

#[repr(C)]
struct Info {
    size: u32,
    bytes: i64,
    items: i64,
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn SHQueryRecycleBinW(root: *const u16, i: *mut Info) -> i32;
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(p: isize, access: u32, out: *mut isize) -> i32;
    fn GetTokenInformation(t: isize, what: i32, out: *mut c_void, n: u32, need: *mut u32) -> i32;
    fn ConvertSidToStringSidW(sid: *const c_void, out: *mut *mut u16) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn CloseHandle(h: isize) -> i32;
    fn LocalFree(p: *mut c_void) -> *mut c_void;
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(s: *const u16) -> u32;
    fn GetModuleHandleA(name: *const u8) -> isize;
    fn GetProcAddress(m: isize, name: *const u8) -> Option<unsafe extern "system" fn()>;
}

/// Number of things in the bin and their size. Can wait on sleeping disks.
pub fn state() -> (u64, u64) {
    let mut i = Info { size: size_of::<Info>() as u32, bytes: 0, items: 0 };
    // SAFETY: fills in one struct that says its own size. Null = all drives.
    match unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut i) } {
        0 => (i.items.max(0) as u64, i.bytes.max(0) as u64),
        _ => (0, 0),
    }
}

/// The user's number, which names their folder in every bin.
fn user() -> Option<String> {
    // Aligned for the pointer at its start.
    let mut b = [0u64; 32];
    let (mut token, mut n, mut s) = (0, 0, std::ptr::null_mut());
    // SAFETY: buffers are live locals with their sizes passed along; the
    // string is zero-terminated and freed. 8 = may ask, 1 = the user.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), 8, &mut token) == 0 {
            return None;
        }
        let ok = GetTokenInformation(token, 1, b.as_mut_ptr().cast(), 256, &mut n) != 0 && ConvertSidToStringSidW(b[0] as *const c_void, &mut s) != 0;
        CloseHandle(token);
        if !ok || s.is_null() {
            return None;
        }
        let n = (0..).take_while(|i| *s.add(*i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Some(text)
    }
}

/// Everything in the bins of all drives.
pub fn list() -> Result<Vec<Entry>, String> {
    let user = user().ok_or("Windows doesn't say whose Recycle Bin this is")?;
    // SAFETY: a plain query.
    let bits = unsafe { GetLogicalDrives() };
    let mut v = vec![];
    for i in (0..26u8).filter(|i| bits & (1 << i) != 0) {
        let root = format!("{}:\\", (b'A' + i) as char);
        let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
        // SAFETY: the string outlives the call. Removable and fixed drives have bins.
        if matches!(unsafe { GetDriveTypeW(wide.as_ptr()) }, 2 | 3) {
            v.extend(read(&Path::new(&root).join("$Recycle.Bin").join(&user)));
        }
    }
    Ok(v)
}

/// One bin. A drive without one has nothing in it.
fn read(dir: &Path) -> Vec<Entry> {
    let one = |e: std::fs::DirEntry| {
        let name = e.file_name().into_string().ok()?;
        let path = dir.join(format!("$R{}", name.strip_prefix("$I")?));
        let (size, when, origin) = note(&std::fs::read(e.path()).ok()?)?;
        // Without its content there is nothing left to restore.
        let dir = path.symlink_metadata().ok().map(|m| m.is_dir() || path.is_dir())?;
        let name = origin.file_name()?.to_string_lossy().into_owned();
        Some(Entry { name, path, dir, size, modified: when, hidden: false, origin: Some(origin) })
    };
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(one).collect()
}

/// Reads an `$I` file: size, time of deletion and where it was.
fn note(b: &[u8]) -> Option<(u64, u64, PathBuf)> {
    let n = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?));
    // Since Windows 10 the length of the name comes before it.
    let from = match n(0)? {
        1 => 24,
        2 => 28,
        _ => return None,
    };
    let s: Vec<u16> = b.get(from..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    let p = PathBuf::from(String::from_utf16(&s).ok()?);
    p.is_absolute().then_some((n(8)?, n(16)?, p))
}

/// The `$I` file that belongs to a thing in the bin. None for anything else,
/// so nothing outside a bin can ever be deleted from here.
fn note_of(e: &Entry) -> Option<PathBuf> {
    e.origin.as_ref()?;
    Some(e.path.with_file_name(format!("$I{}", e.path.file_name()?.to_str()?.strip_prefix("$R")?)))
}

fn update() {
    // SAFETY: only has Windows redraw its icon. Looked up by name because the
    // SDK leaves it out; without it the icon is just late.
    unsafe {
        if let Some(f) = GetProcAddress(GetModuleHandleA(c"shell32.dll".as_ptr().cast()), c"SHUpdateRecycleBinIcon".as_ptr().cast()) {
            f();
        }
    }
}

/// Puts things back. Nothing is replaced: if the place is taken, the restored
/// one gets a name of its own. True if that happened.
pub fn restore(v: &[Entry]) -> Result<bool, String> {
    let (mut renamed, mut bad) = (false, None);
    for e in v {
        match put_back(e) {
            Ok(r) => renamed |= r,
            Err(x) => bad = Some(format!("Couldn't restore {}: {x}", e.name)),
        }
    }
    update();
    bad.map_or(Ok(renamed), Err)
}

fn put_back(e: &Entry) -> io::Result<bool> {
    let (Some(note), Some(origin)) = (note_of(e), &e.origin) else { return Err(io::Error::other("it isn't in the Recycle Bin")) };
    let dir = origin.parent().ok_or(io::Error::other("its place is unknown"))?;
    std::fs::create_dir_all(dir)?;
    let (stem, ext) = match e.name.rfind('.').filter(|i| *i > 0 && !e.dir) {
        Some(i) => e.name.split_at(i),
        None => (e.name.as_str(), ""),
    };
    for i in 0.. {
        let name = match i {
            0 => e.name.clone(),
            1 => format!("{stem} (restored){ext}"),
            n => format!("{stem} (restored {n}){ext}"),
        };
        debug_assert!(i == 0 || bad_name(&name).is_none());
        match kit::fileops::rename(&e.path, &dir.join(name)) {
            // 183 and 80 = the name is taken.
            Err(x) if matches!(x.raw_os_error(), Some(183 | 80)) && i < 1000 => continue,
            Err(x) => return Err(x),
            Ok(()) => {
                let _ = std::fs::remove_file(note);
                return Ok(i > 0);
            }
        }
    }
    unreachable!()
}

/// Deletes things in the bin for good.
pub fn erase(v: &[Entry]) -> Result<(), String> {
    let mut bad = None;
    for e in v {
        let Some(note) = note_of(e) else { continue };
        match wipe(&e.path) {
            Ok(()) => drop(std::fs::remove_file(note)),
            Err(x) => bad = Some(format!("Couldn't delete {}: {x}", e.name)),
        }
    }
    update();
    bad.map_or(Ok(()), Err)
}

fn wipe(p: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    let m = p.symlink_metadata()?;
    // What a link leads to stays; only the link goes.
    match (m.file_attributes() & 0x10 != 0, m.file_type().is_symlink()) {
        (true, true) => std::fs::remove_dir(p),
        (true, false) => std::fs::remove_dir_all(p),
        _ => std::fs::remove_file(p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("satchel-bin-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        // The bin writes down full names, but this one can have a short "RUNNER~1" in it.
        let full = fs::canonicalize(&d).unwrap();
        full.to_str().unwrap().trim_start_matches(r"\\?\").into()
    }

    /// Adds a deleted thing to a made-up bin.
    fn delete(bin: &Path, id: &str, origin: &Path, dir: bool) {
        let name: Vec<u16> = origin.to_str().unwrap().encode_utf16().chain([0]).collect();
        let mut b: Vec<u8> = [2u64, 7, 99].iter().flat_map(|n| n.to_le_bytes()).collect();
        b.extend((name.len() as u32).to_le_bytes());
        b.extend(name.iter().flat_map(|c| c.to_le_bytes()));
        fs::write(bin.join(format!("$I{id}")), b).unwrap();
        let r = bin.join(format!("$R{id}"));
        if dir {
            fs::create_dir_all(r.join("in")).unwrap();
            fs::write(r.join("in/x"), "deep").unwrap();
        } else {
            fs::write(r, id).unwrap();
        }
    }

    #[test]
    fn restores_without_replacing() {
        let d = folder("restore");
        let (bin, home) = (d.join("bin"), d.join("gone/home"));
        fs::create_dir_all(&bin).unwrap();
        delete(&bin, "AA.txt", &home.join("a.txt"), false);
        delete(&bin, "BB.txt", &home.join("a.txt"), false);
        delete(&bin, "CC", &home.join("some.folder"), true);
        fs::write(bin.join("$ILOST.txt"), "junk").unwrap();
        fs::write(bin.join("desktop.ini"), "").unwrap();
        let mut v = read(&bin);
        v.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(v.iter().map(|e| (e.name.as_str(), e.dir, e.size, e.modified)).collect::<Vec<_>>(), [("a.txt", false, 7, 99), ("a.txt", false, 7, 99), ("some.folder", true, 7, 99)]);
        assert_eq!(restore(&v), Ok(true));
        assert_eq!(fs::read_to_string(home.join("a.txt")).unwrap(), "AA.txt");
        assert_eq!(fs::read_to_string(home.join("a (restored).txt")).unwrap(), "BB.txt");
        assert_eq!(fs::read_to_string(home.join("some.folder/in/x")).unwrap(), "deep");
        assert!(read(&bin).is_empty() && !bin.join("$IAA.txt").exists());
        assert!(restore(&v[..1]).is_err(), "it's gone from the bin");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn erases_only_what_is_in_a_bin() {
        let d = folder("erase");
        let (bin, kept) = (d.join("bin"), d.join("kept"));
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&kept).unwrap();
        fs::write(kept.join("mine.txt"), "").unwrap();
        delete(&bin, "AA.txt", &d.join("a.txt"), false);
        delete(&bin, "BB", &d.join("b"), true);
        delete(&bin, "CC", &d.join("c"), false);
        // Write-protected files go as well, links lose only themselves.
        for f in ["$RAA.txt", "$RBB/in/x"] {
            let mut p = fs::metadata(bin.join(f)).unwrap().permissions();
            p.set_readonly(true);
            fs::set_permissions(bin.join(f), p).unwrap();
        }
        let link = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(bin.join("$RBB").join("link")).arg(&kept).output().unwrap();
        assert!(link.status.success());
        let v: Vec<Entry> = read(&bin).into_iter().filter(|e| e.name != "c").collect();
        assert_eq!(erase(&v), Ok(()));
        assert_eq!(read(&bin).len(), 1, "the other one stays");
        assert!(kept.join("mine.txt").exists());
        let outside = Entry { path: kept.join("mine.txt"), origin: Some(kept.join("mine.txt")), ..v[0].clone() };
        let plain = Entry { path: bin.join("$RCC"), origin: None, ..v[0].clone() };
        let _ = erase(&[outside, plain]);
        assert!(kept.join("mine.txt").exists() && bin.join("$RCC").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    /// With Windows' real bin, but only for a file of our own.
    #[test]
    fn works_with_the_real_one() {
        let d = folder("real");
        let f = d.join("satchel test é.txt");
        let recycle = || {
            fs::write(&f, "back again").unwrap();
            assert_eq!(kit::fileops::run(&kit::fileops::Job::Recycle(vec![f.clone()]), 0), Ok(true));
            assert!(!f.exists());
            let v: Vec<Entry> = list().unwrap().into_iter().filter(|e| e.origin.as_ref() == Some(&f)).collect();
            assert_eq!((v.len(), v[0].name.as_str(), v[0].size), (1, "satchel test é.txt", 10));
            assert!(state().0 >= 1);
            v
        };
        assert_eq!(restore(&recycle()), Ok(false));
        assert_eq!(fs::read_to_string(&f).unwrap(), "back again");
        let v = recycle();
        assert_eq!(erase(&v), Ok(()));
        assert!(!v[0].path.exists() && list().unwrap().iter().all(|e| e.origin.as_ref() != Some(&f)));
        fs::remove_dir_all(&d).unwrap();
    }
}
