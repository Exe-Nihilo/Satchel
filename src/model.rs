//! What a folder contains, how it is sorted and shown, and text fields.

use std::{
    cmp::Ordering,
    collections::HashSet,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering as Sync},
    },
};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Shown name; for search results, the path below the folder.
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
    pub size: u64,
    /// Windows file time.
    pub modified: u64,
    pub hidden: bool,
    /// For things in the Recycle Bin: where they were.
    pub origin: Option<PathBuf>,
}

impl Entry {
    fn new(e: &std::fs::DirEntry, base: Option<&Path>) -> Option<Self> {
        let m = e.metadata().ok()?;
        let path = e.path();
        let name = match base {
            Some(b) => path.strip_prefix(b).unwrap_or(&path).to_string_lossy().into_owned(),
            None => e.file_name().to_string_lossy().into_owned(),
        };
        let a = m.file_attributes();
        // Links to folders count as folders.
        let dir = a & 0x10 != 0;
        Some(Self { name, dir, size: if dir { 0 } else { m.len() }, modified: m.last_write_time(), hidden: a & 6 != 0, path, origin: None })
    }
    pub fn ext(&self) -> String {
        if self.dir { String::new() } else { self.path.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase()) }
    }
    pub fn kind(&self) -> String {
        match self.ext() {
            _ if self.dir => "folder".into(),
            e if e.is_empty() => "file".into(),
            e => e,
        }
    }
}

pub fn list(p: &Path) -> Result<Vec<Entry>, String> {
    let r = std::fs::read_dir(p).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "This folder doesn't exist any more".into(),
        std::io::ErrorKind::PermissionDenied => "Windows doesn't let you open this folder".into(),
        _ => e.to_string(),
    })?;
    Ok(r.flatten().filter_map(|e| Entry::new(&e, None)).collect())
}

/// Finds names below `base`, sending them in batches as they turn up.
pub fn search(base: &Path, text: &str, hidden: bool, stop: &Arc<AtomicBool>, mut found: impl FnMut(Vec<Entry>)) {
    let want = text.to_lowercase();
    let (mut todo, mut total, mut batch) = (vec![base.to_owned()], 0, vec![]);
    let mut sent = std::time::Instant::now();
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if stop.load(Sync::Relaxed) {
                return;
            }
            let Some(e2) = Entry::new(&e, Some(base)) else { continue };
            if e2.hidden && !hidden {
                continue;
            }
            // Links are listed but not followed, so there are no endless loops.
            if e2.dir && !e.file_type().is_ok_and(|t| t.is_symlink()) {
                todo.push(e2.path.clone());
            }
            if e.file_name().to_string_lossy().to_lowercase().contains(&want) {
                batch.push(e2);
                total += 1;
            }
        }
        if !batch.is_empty() && sent.elapsed().as_millis() > 150 {
            found(std::mem::take(&mut batch));
            sent = std::time::Instant::now();
        }
        if total >= 5000 {
            break;
        }
    }
    found(batch);
}

/// "file2" before "file10", upper and lower case mixed.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |i: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = i.next_if(|c| c.is_ascii_digit()) {
                        if c != '0' || !s.is_empty() {
                            s.push(c);
                        }
                    }
                    s
                };
                let (m, n) = (number(&mut a), number(&mut b));
                // Compared as text, so numbers of any length are fine.
                let o = m.len().cmp(&n.len()).then(m.cmp(&n));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sort {
    Name,
    Size,
    Modified,
    Kind,
}

impl Sort {
    pub const ALL: [(Self, &str); 4] = [(Self::Name, "name"), (Self::Size, "size"), (Self::Modified, "modified"), (Self::Kind, "kind")];
}

/// The entries to show, in order: folders first, filtered and sorted.
pub fn arrange(v: &[Entry], filter: &str, hidden: bool, by: Sort, reverse: bool) -> Vec<usize> {
    let want = filter.trim().to_lowercase();
    let mut i: Vec<usize> = (0..v.len()).filter(|i| (hidden || !v[*i].hidden) && v[*i].name.to_lowercase().contains(&want)).collect();
    i.sort_by(|a, b| {
        let (a, b) = (&v[*a], &v[*b]);
        let o = match by {
            Sort::Name => Ordering::Equal,
            Sort::Size => a.size.cmp(&b.size),
            Sort::Modified => a.modified.cmp(&b.modified),
            Sort::Kind => a.origin.as_ref().map(|o| o.parent()).cmp(&b.origin.as_ref().map(|o| o.parent())).then_with(|| a.ext().cmp(&b.ext())),
        }
        .then_with(|| natural(&a.name, &b.name));
        b.dir.cmp(&a.dir).then(if reverse { o.reverse() } else { o })
    });
    i
}

pub fn size(n: u64) -> String {
    let (mut v, mut u) = (n as f64, 0);
    while v >= 1000.0 && u < 5 {
        v /= 1024.0;
        u += 1;
    }
    let unit = ["B", "KB", "MB", "GB", "TB", "PB"][u];
    if u == 0 || v >= 10.0 { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}") }
}

/// Why a name can't be used, if it can't.
pub fn bad_name(s: &str) -> Option<&'static str> {
    let stem = s.split('.').next().unwrap_or("").trim().to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit() && c != '0'));
    if s.trim().is_empty() {
        Some("A name can't be empty")
    } else if s.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']) || s.chars().any(|c| c.is_control()) {
        Some("A name can't contain < > : \" / \\ | ? *")
    } else if s.ends_with(['.', ' ']) {
        Some("A name can't end with a dot or space")
    } else if reserved {
        Some("Windows keeps that name for itself")
    } else {
        None
    }
}

/// "New folder", then "New folder 2" and so on.
pub fn free_name(dir: &Path, base: &str) -> PathBuf {
    std::iter::once(base.to_owned()).chain((2..).map(|n| format!("{base} {n}"))).map(|n| dir.join(n)).find(|p| !p.exists()).unwrap_or_default()
}

/// The parts of a path to click on: (label, full path).
pub fn crumbs(p: &Path) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = p.ancestors().filter(|a| !a.as_os_str().is_empty()).map(|a| (a.file_name().map_or_else(|| a.to_string_lossy().trim_end_matches('\\').to_owned(), |n| n.to_string_lossy().into_owned()), a.to_owned())).collect();
    v.reverse();
    v
}

/// One line of editable text. Positions count characters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
}

impl Field {
    pub fn new(s: &str) -> Self {
        let n = s.chars().count();
        Self { text: s.into(), caret: n, anchor: 0 }
    }
    pub fn len(&self) -> usize {
        self.text.chars().count()
    }
    pub fn range(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }
    pub fn part(&self, r: std::ops::Range<usize>) -> String {
        self.text.chars().skip(r.start).take(r.len()).collect()
    }
    pub fn insert(&mut self, s: &str) {
        let r = self.range();
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        self.text = self.part(0..r.start) + &clean + &self.part(r.end..self.len());
        self.caret = r.start + clean.chars().count();
        self.anchor = self.caret;
    }
    /// Handles arrows, Home, End, Backspace and Delete.
    pub fn key(&mut self, key: u32, ctrl: bool, shift: bool) -> bool {
        let r = self.range();
        let word_left = || {
            let c: Vec<char> = self.text.chars().collect();
            let mut i = self.caret;
            while i > 0 && !c[i - 1].is_alphanumeric() {
                i -= 1;
            }
            while i > 0 && c[i - 1].is_alphanumeric() {
                i -= 1;
            }
            i
        };
        let to = match key {
            0x25 if ctrl => word_left(),
            0x25 if !r.is_empty() && !shift => r.start,
            0x25 => self.caret.saturating_sub(1),
            0x27 if !r.is_empty() && !shift => r.end,
            0x27 if ctrl => self.len(),
            0x27 => (self.caret + 1).min(self.len()),
            0x24 => 0,
            0x23 => self.len(),
            0x08 | 0x2E => {
                if r.is_empty() {
                    self.anchor = match key {
                        0x08 if ctrl => word_left(),
                        0x08 => self.caret.saturating_sub(1),
                        _ => (self.caret + 1).min(self.len()),
                    };
                }
                self.insert("");
                return true;
            }
            0x41 if ctrl => {
                (self.anchor, self.caret) = (0, self.len());
                return true;
            }
            _ => return false,
        };
        self.caret = to;
        if !shift {
            self.anchor = to;
        }
        true
    }
}

/// Which entries are picked, by path so that it survives a refresh.
#[derive(Default)]
pub struct Picked {
    pub set: HashSet<PathBuf>,
    /// Position of the keyboard and the start of a Shift range.
    pub at: usize,
    pub from: usize,
}

impl Picked {
    pub fn click(&mut self, i: usize, all: &[&Entry], ctrl: bool, shift: bool) {
        let Some(e) = all.get(i) else { return };
        if shift {
            if !ctrl {
                self.set.clear();
            }
            let (a, b) = (self.from.min(i), self.from.max(i).min(all.len() - 1));
            self.set.extend(all[a..=b].iter().map(|e| e.path.clone()));
        } else {
            if !ctrl {
                self.set.clear();
            }
            if !self.set.remove(&e.path) {
                self.set.insert(e.path.clone());
            }
            self.from = i;
        }
        self.at = i;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, dir: bool, size: u64) -> Entry {
        Entry { name: name.into(), path: PathBuf::from("C:\\t").join(name), dir, size, modified: size, hidden: name.starts_with('.'), origin: None }
    }

    #[test]
    fn sorts_like_a_person_would() {
        let v = [e("file10.txt", false, 1), e("File2.txt", false, 9), e("zoo", true, 0), e(".secret", false, 1), e("a.png", false, 5)];
        let names = |i: Vec<usize>| i.into_iter().map(|i| v[i].name.as_str()).collect::<Vec<_>>();
        assert_eq!(names(arrange(&v, "", false, Sort::Name, false)), ["zoo", "a.png", "File2.txt", "file10.txt"]);
        assert_eq!(names(arrange(&v, "", false, Sort::Size, true)), ["zoo", "File2.txt", "a.png", "file10.txt"]);
        assert_eq!(names(arrange(&v, "FILE", true, Sort::Kind, false)), ["File2.txt", "file10.txt"]);
        assert_eq!(natural("a007", "a7"), Ordering::Equal);
        assert_eq!((size(0), size(1536), size(1_000_000), size(5 << 30)), ("0 B".into(), "1.5 KB".into(), "977 KB".into(), "5.0 GB".into()));
    }

    #[test]
    fn names_and_paths() {
        for bad in ["", " ", "a/b", "nul", "Com1.txt", "x.", "a\tb"] {
            assert!(bad_name(bad).is_some(), "{bad:?}");
        }
        for ok in ["a", ".env", "com", "comet.txt", "é b (2).tar.gz", "COM0"] {
            assert_eq!(bad_name(ok), None, "{ok}");
        }
        let c = crumbs(Path::new("C:\\Users\\me"));
        assert_eq!(c.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["C:", "Users", "me"]);
        assert_eq!(c[0].1, Path::new("C:\\"));
        assert_eq!(crumbs(Path::new("\\\\nas\\share\\x")).len(), 2);
    }

    #[test]
    fn text_field_edits() {
        let mut f = Field::new("héllo wörld");
        f.insert("new");
        assert_eq!((f.text.as_str(), f.caret), ("new", 3));
        f.insert(" one two\n");
        f.key(0x25, true, false);
        f.key(0x08, false, false);
        assert_eq!(f.text, "new onetwo");
        f.key(0x23, false, true);
        assert_eq!(f.part(f.range()), "two");
        f.key(0x2E, false, false);
        f.key(0x2E, false, false);
        f.key(0x24, false, false);
        f.key(0x08, false, false);
        assert_eq!(f.text, "new one");
        f.key(0x41, true, false);
        f.key(0x08, false, false);
        assert_eq!(f, Field::default());
    }

    #[test]
    fn picking_ranges() {
        let v = [e("a", false, 0), e("b", false, 0), e("c", false, 0), e("d", false, 0)];
        let all: Vec<&Entry> = v.iter().collect();
        let mut p = Picked::default();
        p.click(1, &all, false, false);
        p.click(3, &all, false, true);
        assert_eq!(p.set.len(), 3);
        p.click(2, &all, true, false);
        assert_eq!(p.set.len(), 2);
        p.click(0, &all, false, false);
        assert_eq!(p.set.len(), 1);
        p.from = 99;
        p.click(2, &all, false, true);
    }

    #[test]
    fn deep_search_finds_and_stops() {
        let d = std::env::temp_dir().join(format!("satchel-find-{}", std::process::id()));
        std::fs::create_dir_all(d.join("x/y")).unwrap();
        std::fs::write(d.join("x/y/Needle.txt"), "").unwrap();
        std::fs::write(d.join("x/other.txt"), "").unwrap();
        let mut got = vec![];
        search(&d, "needle", false, &Arc::default(), |v| got.extend(v));
        assert_eq!(got.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["x\\y\\Needle.txt"]);
        let mut calls = 0;
        search(&d, "e", false, &Arc::new(AtomicBool::new(true)), |_| calls += 1);
        assert_eq!(calls, 0);
        let _ = std::fs::remove_dir_all(&d);
    }
}
