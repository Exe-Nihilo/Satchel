//! How much room everything in a folder takes: reading it, and dividing an
//! area into tiles by size.

use super::model::Entry;
use kit::{fileops, win::Rect};
use std::{
    ffi::{OsStr, OsString},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

/// What files are sorted into for their colour, and the endings that count.
pub const KINDS: [(&str, &str); 6] = [
    ("game assets", "uasset umap ubulk uexp uptnl pak ucas utoc fbx obj blend blend1 glb gltf usd usdc usdz abc ma mb max ztl spp sbsar sbs dds tga exr hdr unity unity3d assets bundle vpk bsp ushaderbytecode ddp udd"),
    ("media", "png jpg jpeg gif bmp webp tif tiff heic avif svg psd kra mp4 mov mkv avi webm wmv m4v mp3 wav flac ogg m4a aac wma bank wem"),
    ("programs", "exe dll sys pdb lib obj o a so rlib rmeta ilk exp pch ipch idb iobj ipdb node wasm jar msi msix cab bin winmd pyd mui"),
    ("archives", "zip 7z rar gz tar xz zst bz2 iso vhd vhdx vmdk vdi img wim esd pack tgz whl nupkg crate"),
    ("documents, code", "txt md pdf doc docx xls xlsx ppt pptx csv json xml yaml yml toml ini log html css js ts tsx jsx rs c h cpp hpp cc cs py go java lua sql db sqlite uproject uplugin usf ush ps1 sh"),
    ("other", ""),
];
const OTHER: u8 = 5;

pub fn kind(name: &OsStr) -> u8 {
    // Windows' own memory on the disk, not programs.
    if ["pagefile.sys", "hiberfil.sys", "swapfile.sys"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
        return OTHER;
    }
    let ext = Path::new(name).extension().map_or(String::new(), |e| e.to_string_lossy().to_ascii_lowercase());
    KINDS.iter().position(|k| k.1.split(' ').any(|e| e == ext && !e.is_empty())).map_or(OTHER, |i| i as u8)
}

/// Files kept by name per folder. The others are only counted, or a big drive
/// would take a lot of memory.
const KEEP: usize = 200;
const NONE: u32 = u32::MAX;

pub struct Node {
    name: Box<OsStr>,
    parent: u32,
    pub size: u64,
    /// Files in it, however deep.
    pub files: u32,
    pub dir: bool,
    pub kind: u8,
    /// Stands for the small files of a folder.
    rest: bool,
    kids: Vec<u32>,
    /// Folders only: the size of each kind in it.
    kinds: Option<Box<[u64; 6]>>,
}

impl Node {
    fn new(name: &OsStr, parent: u32, dir: bool) -> Self {
        Self { name: name.into(), parent, size: 0, files: 0, dir, kind: OTHER, rest: false, kids: vec![], kinds: dir.then(Box::default) }
    }
    pub fn name(&self) -> String {
        self.name.to_string_lossy().into_owned()
    }
    pub fn kinds(&self) -> [u64; 6] {
        self.kinds.as_deref().copied().unwrap_or_default()
    }
    /// A folder counts as what most of it is.
    pub fn main_kind(&self) -> usize {
        match &self.kinds {
            Some(k) => (0..6).max_by_key(|i| (k[*i], 5 - i)).unwrap_or(OTHER as usize),
            None => self.kind as usize,
        }
    }
}

/// The content of one folder, as read.
#[derive(Default)]
struct Listing {
    dirs: Vec<OsString>,
    files: Vec<(OsString, u64)>,
    failed: bool,
}

fn read(dir: &Path, stop: &AtomicBool) -> Listing {
    let mut l = Listing::default();
    let Ok(all) = std::fs::read_dir(dir) else { return Listing { failed: true, ..l } };
    for e in all.flatten() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let (Ok(m), Ok(t)) = (e.metadata(), e.file_type()) else { continue };
        // Links lead elsewhere; what's there is counted there.
        if t.is_symlink() {
            continue;
        }
        if t.is_dir() {
            l.dirs.push(e.file_name());
            continue;
        }
        let a = m.file_attributes();
        let size = if a & 0x44_1000 != 0 {
            // Only in the cloud so far.
            0
        } else if a & 0xA00 != 0 {
            // Compressed, or with holes.
            fileops::size_on_disk(&e.path()).unwrap_or(m.len())
        } else {
            m.len()
        };
        l.files.push((e.file_name(), size));
    }
    l
}

pub struct Tree {
    root: PathBuf,
    pub nodes: Vec<Node>,
    todo: Vec<u32>,
    busy: usize,
    /// Folders Windows didn't let us read.
    pub locked: usize,
    pub done: bool,
}

impl Tree {
    fn new(root: &Path) -> Self {
        Self { root: root.to_owned(), nodes: vec![Node::new(root.as_os_str(), NONE, true)], todo: vec![0], busy: 0, locked: 0, done: false }
    }

    pub fn path(&self, id: u32) -> PathBuf {
        let (mut names, mut at) = (vec![], id);
        while at != 0 && at != NONE {
            let n = &self.nodes[at as usize];
            names.push(&*n.name);
            at = n.parent;
        }
        let mut p = self.root.clone();
        p.extend(names.iter().rev());
        p
    }

    pub fn find(&self, p: &Path) -> Option<u32> {
        p.strip_prefix(&self.root).ok()?.components().try_fold(0, |at, c| self.nodes[at as usize].kids.iter().copied().find(|k| !self.nodes[*k as usize].rest && self.nodes[*k as usize].name.eq_ignore_ascii_case(c.as_os_str())))
    }

    pub fn entry(&self, id: u32) -> Entry {
        let n = &self.nodes[id as usize];
        Entry { name: n.name(), path: self.path(id), dir: n.dir, size: n.size, modified: 0, hidden: false, origin: None }
    }

    /// Changes a folder and everything above it.
    fn count(&mut self, mut at: u32, f: impl Fn(&mut Node)) {
        while at != NONE {
            let n = &mut self.nodes[at as usize];
            f(n);
            at = n.parent;
        }
    }

    fn add(&mut self, id: u32, mut l: Listing) {
        self.locked += l.failed as usize;
        for d in &l.dirs {
            let new = self.nodes.len() as u32;
            self.nodes.push(Node::new(d, id, true));
            self.nodes[id as usize].kids.push(new);
            self.todo.push(new);
        }
        l.files.sort_unstable_by_key(|f| std::cmp::Reverse(f.1));
        let (mut sums, mut total) = ([0; 6], 0);
        let mut small = Node { rest: true, ..Node::new(OsStr::new(""), id, false) };
        for (i, (name, size)) in l.files.iter().enumerate() {
            let k = kind(name);
            sums[k as usize] += size;
            total += size;
            if i < KEEP && *size > 0 {
                let new = self.nodes.len() as u32;
                self.nodes.push(Node { size: *size, files: 1, kind: k, ..Node::new(name, id, false) });
                self.nodes[id as usize].kids.push(new);
            } else {
                small.size += size;
                small.files += 1;
            }
        }
        if small.size > 0 {
            let new = self.nodes.len() as u32;
            self.nodes.push(small);
            self.nodes[id as usize].kids.push(new);
        }
        let n = l.files.len() as u32;
        self.count(id, |x| {
            x.size += total;
            x.files += n;
            x.kinds.iter_mut().flat_map(|k| k.iter_mut()).zip(sums).for_each(|(a, b)| *a += b);
        });
    }

    /// Takes out what was deleted or moved away.
    fn remove(&mut self, p: &Path) {
        let Some(id) = self.find(p).filter(|i| *i != 0) else { return };
        let n = &mut self.nodes[id as usize];
        // Cut off, so what a running scan still finds below isn't counted.
        let parent = std::mem::replace(&mut n.parent, NONE);
        let (size, files, mut kinds) = (n.size, n.files, n.kinds());
        if !n.dir {
            kinds[n.kind as usize] = size;
        }
        self.nodes[parent as usize].kids.retain(|k| *k != id);
        self.count(parent, |x| {
            x.size -= size;
            x.files -= files;
            x.kinds.iter_mut().flat_map(|k| k.iter_mut()).zip(kinds).for_each(|(a, b)| *a -= b);
        });
    }

    /// The biggest files below a folder.
    fn largest(&self, id: u32, want: impl Fn(u32) -> bool, n: usize) -> Vec<u32> {
        let (mut todo, mut v) = (vec![id], vec![]);
        while let Some(d) = todo.pop() {
            for k in &self.nodes[d as usize].kids {
                let x = &self.nodes[*k as usize];
                if x.dir {
                    todo.push(*k);
                } else if !x.rest && want(*k) {
                    v.push(*k);
                }
            }
        }
        v.sort_unstable_by_key(|i| std::cmp::Reverse(self.nodes[*i as usize].size));
        v.truncate(n);
        v
    }
}

pub struct Scan {
    tree: Mutex<Tree>,
    more: Condvar,
    stop: AtomicBool,
    pub began: Instant,
}

impl Scan {
    pub fn start(root: &Path, done: impl Fn() + Clone + Send + 'static) -> Arc<Self> {
        let s = Arc::new(Self { tree: Mutex::new(Tree::new(root)), more: Condvar::new(), stop: AtomicBool::new(false), began: Instant::now() });
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8) {
            let (s, done) = (s.clone(), done.clone());
            std::thread::spawn(move || {
                if s.work() {
                    done();
                }
            });
        }
        s
    }

    pub fn tree(&self) -> MutexGuard<'_, Tree> {
        self.tree.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reads folders until none are left. True for the thread that ended it.
    fn work(&self) -> bool {
        let mut t = self.tree();
        loop {
            if self.stop.load(Ordering::Relaxed) || t.done {
                self.more.notify_all();
                return false;
            }
            let Some(id) = t.todo.pop() else {
                if t.busy == 0 {
                    t.done = true;
                    self.more.notify_all();
                    return true;
                }
                t = self.more.wait(t).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            t.busy += 1;
            let p = t.path(id);
            drop(t);
            let l = read(&p, &self.stop);
            t = self.tree();
            t.add(id, l);
            t.busy -= 1;
            self.more.notify_all();
        }
    }
}

/// One tile of the map, or one row of the largest files.
/// Holds all that drawing needs, so a running scan never waits for that.
#[derive(Clone, Debug)]
pub struct Tile {
    pub r: Rect,
    pub id: u32,
    /// The things in folder `id` that are too small to show: count and size.
    pub rest: Option<(u32, u64)>,
    /// Its content is drawn inside.
    pub open: bool,
    pub depth: u8,
    pub name: String,
    pub size: u64,
    pub kind: usize,
}

impl Tile {
    fn new(t: &Tree, r: Rect, id: u32, open: bool, depth: u8) -> Self {
        let n = &t.nodes[id as usize];
        Self { r, id, rest: None, open, depth, name: n.name(), size: n.size, kind: n.main_kind() }
    }
}

/// The space view of a tab.
pub struct Space {
    pub scan: Arc<Scan>,
    /// Kept while the normal list is shown, so coming back is instant.
    pub on: bool,
    pub largest: bool,
    pub picked: Vec<(u32, Entry)>,
    pub tiles: Vec<Tile>,
    /// Folder, amount of nodes and filter the largest files were found for.
    found: Option<(u32, usize, u64, String, Instant)>,
}

impl Drop for Space {
    fn drop(&mut self) {
        self.scan.stop.store(true, Ordering::Relaxed);
    }
}

impl Space {
    pub fn new(scan: Arc<Scan>, largest: bool) -> Self {
        Self { scan, on: true, largest, picked: vec![], tiles: vec![], found: None }
    }

    /// Whether this scan knows the folder, or may still get to it.
    pub fn covers(&self, p: &Path) -> bool {
        let t = self.scan.tree();
        p.starts_with(&t.root) && (!t.done || t.find(p).is_some())
    }

    pub fn forget(&mut self, p: &Path) {
        self.scan.tree().remove(p);
        self.picked.retain(|e| !e.1.path.starts_with(p));
        self.found = None;
    }

    /// Fills `tiles` for a folder.
    pub fn lay(&mut self, path: &Path, area: Rect, filter: &str, scale: f32, title: i32) {
        let t = self.scan.tree();
        let Some(id) = t.find(path) else { return self.tiles.clear() };
        if !self.largest {
            self.tiles.clear();
            divide(&t, id, area, 0, scale, title, &mut self.tiles);
            return;
        }
        let key = (id, t.nodes.len(), t.nodes[id as usize].size, filter.trim().to_lowercase());
        // While reading, going through everything once a second is enough.
        let fresh = self.found.as_ref().is_some_and(|f| f.0 == key.0 && f.3 == key.3 && ((f.1, f.2) == (key.1, key.2) || (!t.done && f.4.elapsed().as_millis() < 1000)));
        if !fresh {
            let want = |i: u32| key.3.is_empty() || t.path(i).strip_prefix(path).is_ok_and(|p| p.to_string_lossy().to_lowercase().contains(&key.3));
            self.tiles = t.largest(id, want, 200).into_iter().map(|id| Tile::new(&t, Rect::default(), id, false, 0)).collect();
            self.found = Some((key.0, key.1, key.2, key.3, Instant::now()));
        }
    }
}

fn divide(t: &Tree, id: u32, area: Rect, depth: u8, scale: f32, title: i32, out: &mut Vec<Tile>) {
    let n = &t.nodes[id as usize];
    let room = area.w().max(0) as f64 * area.h().max(0) as f64;
    if n.size == 0 || room < 1.0 {
        return;
    }
    let least = (14.0 * scale as f64).powi(2) * n.size as f64 / room;
    let (mut big, mut small): (Vec<(u64, Option<u32>)>, _) = (vec![], (0, 0));
    for k in &n.kids {
        let x = &t.nodes[*k as usize];
        if !x.rest && x.size as f64 >= least {
            big.push((x.size, Some(*k)));
        } else {
            small = (small.0 + x.files, small.1 + x.size);
        }
    }
    if small.1 > 0 {
        big.push((small.1, None));
    }
    big.sort_unstable_by_key(|b| (std::cmp::Reverse(b.0), b.1));
    let gap = (2.0 * scale).round() as i32;
    let sizes: Vec<f64> = big.iter().map(|b| b.0 as f64).collect();
    for (r, (_, k)) in squares(&sizes, area).into_iter().zip(big) {
        let r = Rect { r: r.r - gap, b: r.b - gap, ..r };
        if r.w() < 1 || r.h() < 1 {
            continue;
        }
        let Some(k) = k else {
            out.push(Tile { r, id, rest: Some(small), open: false, depth, name: format!("{} small", number(small.0 as u64)), size: small.1, kind: OTHER as usize });
            continue;
        };
        let open = t.nodes[k as usize].dir && depth < 5 && r.w() as f32 > 90.0 * scale && r.h() > title * 3;
        out.push(Tile::new(t, r, k, open, depth));
        if open {
            let edge = gap * 2;
            divide(t, k, Rect { l: r.l + edge, t: r.t + title, r: r.r - edge + gap, b: r.b - edge + gap }, depth + 1, scale, title, out);
        }
    }
}

/// Divides an area by size, keeping the parts as square as possible. Biggest
/// first. (Bruls, Huizing and van Wijk's "squarified treemap".)
fn squares(sizes: &[f64], area: Rect) -> Vec<Rect> {
    let total: f64 = sizes.iter().sum();
    let (mut l, mut t, r, b) = (area.l as f64, area.t as f64, area.r as f64, area.b as f64);
    let scale = (r - l) * (b - t) / total;
    let mut out = vec![];
    let mut from = 0;
    while from < sizes.len() {
        let across = r - l >= b - t;
        let side = if across { b - t } else { r - l }.max(0.001);
        // The worst shape in a row of these: 1 is a square.
        let worst = |sum: f64, max: f64, min: f64| (side * side * max / (sum * sum)).max(sum * sum / (side * side * min));
        let (mut to, mut sum) = (from + 1, sizes[from] * scale);
        while to < sizes.len() {
            let next = sizes[to] * scale;
            let max = sizes[from] * scale;
            if worst(sum + next, max, next) > worst(sum, max, sizes[to - 1] * scale) {
                break;
            }
            sum += next;
            to += 1;
        }
        let deep = sum / side;
        let mut at = if across { t } else { l };
        for s in &sizes[from..to] {
            let long = s * scale / deep;
            let (x, y, w, h) = if across { (l, at, deep, long) } else { (at, t, long, deep) };
            out.push(Rect { l: x.round() as i32, t: y.round() as i32, r: (x + w).round() as i32, b: (y + h).round() as i32 });
            at += long;
        }
        if across { l += deep } else { t += deep }
        from = to;
    }
    out
}

/// 1234567 as "1,234,567".
pub fn number(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(s: &Scan) {
        for _ in 0..1000 {
            if s.tree().done {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never ends");
    }

    #[test]
    fn tiles_fill_the_area() {
        let area = Rect::new(10, 20, 600, 400);
        let sizes = [500.0, 300.0, 100.0, 50.0, 25.0, 25.0];
        let v = squares(&sizes, area);
        assert_eq!(v.len(), 6);
        assert_eq!(v.iter().map(|r| r.w() * r.h()).sum::<i32>(), 600 * 400);
        for (r, s) in v.iter().zip(sizes) {
            assert!(r.l >= area.l && r.t >= area.t && r.r <= area.r && r.b <= area.b);
            let (part, want) = ((r.w() * r.h()) as f64 / 240_000.0, s / 1000.0);
            assert!((part - want).abs() < 0.01, "{part} for {want}");
        }
        assert!(squares(&[], area).is_empty());
    }

    #[test]
    fn counts_and_forgets() {
        let d = std::env::temp_dir().join(format!("satchel-space-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a/deep")).unwrap();
        std::fs::write(d.join("a/deep/x.zip"), vec![0; 5000]).unwrap();
        std::fs::write(d.join("a/y.png"), vec![0; 3000]).unwrap();
        std::fs::write(d.join("z.txt"), vec![0; 1000]).unwrap();
        for i in 0..KEEP + 50 {
            std::fs::write(d.join(format!("a/s{i}.txt")), "1").unwrap();
        }
        let s = Scan::start(&d, || {});
        wait(&s);
        let mut v = Space::new(s, false);
        let extra = KEEP as u64 + 50;
        {
            let t = v.scan.tree();
            assert_eq!((t.nodes[0].size, t.nodes[0].files as u64, t.locked), (9000 + extra, 3 + extra, 0));
            assert_eq!(t.nodes[0].kinds(), [0, 3000, 0, 5000, 1000 + extra, 0]);
            let id = t.find(&d.join("A/deep/x.zip")).unwrap();
            assert_eq!(t.path(id), d.join("a").join("deep").join("x.zip"));
        }
        v.lay(&d, Rect::new(0, 0, 800, 600), "", 1.0, 20);
        assert!(v.tiles.iter().any(|t| t.open) && v.tiles.iter().any(|t| t.rest.is_some()));
        v.largest = true;
        v.lay(&d, Rect::default(), "", 1.0, 20);
        let names: Vec<String> = v.tiles.iter().take(3).map(|t| v.scan.tree().entry(t.id).name).collect();
        assert_eq!(names, ["x.zip", "y.png", "z.txt"]);
        v.lay(&d, Rect::default(), "deep", 1.0, 20);
        assert_eq!(v.tiles.len(), 1);
        v.forget(&d.join("a/deep"));
        v.forget(&d.join("z.txt"));
        assert_eq!(v.scan.tree().nodes[0].kinds(), [0, 3000, 0, 0, extra, 0]);
        assert!(!v.covers(&d.join("a/deep")) && v.covers(&d.join("a")) && !v.covers(Path::new("C:\\")));
        let _ = std::fs::remove_dir_all(&d);
        let gone = Scan::start(&d, || {});
        wait(&gone);
        assert_eq!(gone.tree().locked, 1);
    }

    /// How fast it is: SPACE_TEST=C:\\folder cargo test --release -- --ignored --nocapture measures
    #[test]
    #[ignore]
    fn measures_quickly() {
        let s = Scan::start(Path::new(&std::env::var("SPACE_TEST").unwrap()), || {});
        while !s.tree().done && s.began.elapsed().as_secs() < 50 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let t = s.tree();
        println!("{:?}: {} files, {} nodes, {} GB, {} to do, {} locked", s.began.elapsed(), t.nodes[0].files, t.nodes.len(), t.nodes[0].size >> 30, t.todo.len(), t.locked);
    }

    #[test]
    fn small_things() {
        assert_eq!((number(0), number(999), number(1234567)), ("0".into(), "999".into(), "1,234,567".into()));
        assert_eq!([kind(OsStr::new("a.PNG")), kind(OsStr::new("b.uasset")), kind(OsStr::new("none")), kind(OsStr::new("Pagefile.sys"))], [1, 0, OTHER, OTHER]);
    }
}
