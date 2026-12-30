//! Satchel: a small themed file manager.
//!
//!   satchel [folder or file]
//!   satchel --select <path>     its folder, with it picked
//!   satchel --folders on|off    whether Windows opens folders with it
//!   satchel --dialogs on|off    whether programs open and save with it
//!   satchel --watch             catches Explorer windows (see watch.rs)
//!   satchel --pick              picks something for another program (see pick.rs)
//!   satchel --updated           finishes an update (see updates.rs)

#![windows_subsystem = "windows"]

mod bin;
mod dialogs;
mod draw;
mod folders;
mod map;
mod marks;
mod model;
mod pick;
mod pictures;
mod side;
mod space;
mod updates;
mod watch;

use kit::{
    lens,
    fileops::{self, Drive, Job, Watch},
    gfx::{self, Canvas},
    win::{self, *},
};
use marks::Group;
use model::{Entry, Field, Picked, Sort};
use pictures::{Key, Pictures};
use space::{Scan, Space};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};
use theme::{Live, Store, json::Json};

enum Ev {
    Move(i32, i32),
    Leave,
    /// The window is being moved by something that was pressed in the strip.
    Carried,
    Down(i32, i32, bool),
    Up,
    Double(i32, i32),
    Right(i32, i32),
    /// The extra buttons many mice have.
    Side(bool),
    Middle(i32, i32),
    Wheel(f32),
    Key(u32, bool),
    Char(char),
    Tick,
    Paint,
    Resized,
    Active(bool),
    Dropped(H),
    /// Mouse on the open right-click menu; None when it left.
    Point(Option<i32>),
    Pick(i32),
    ShowPopup,
    CloseMenu,
    Wake,
    Close,
}

/// Answers from background threads.
enum Msg {
    Listed(u64, u64, Result<Vec<Entry>, String>, Option<Watch>),
    Found(u64, u64, Vec<Entry>, bool),
    Picture(Key, Option<Image>),
    Drives(Vec<Drive>),
    /// Number of things in the Recycle Bin and their size.
    Bin(u64, u64),
    /// A folder's sizes are all known.
    Scanned,
    Done(Result<bool, String>, &'static str, Vec<(PathBuf, PathBuf)>),
}

/// Everything that can be clicked.
#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Go(PathBuf),
    Do(Cmd),
    PathBar,
    SearchBox,
    /// The name in a picker.
    NameBox,
    Tab(usize),
    CloseTab(usize),
    Item(usize),
    Sort(Sort),
    List,
    /// A bookmark: its group and place.
    Mark(usize, usize),
    /// The title of a group of bookmarks.
    Group(usize),
    /// The title above the drives.
    Drives,
    /// The sidebar where nothing else is.
    Side,
    /// A tile of the space map; true for the one of small things.
    Tile(u32, bool),
    /// A kind of file in the map's legend.
    Kind(usize),
    /// The scroll bar, with the room above and below its handle.
    Thumb,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmd {
    Back,
    Forward,
    Up,
    Minimise,
    Maximise,
    Close,
    NewTab,
    CloseTab,
    Open,
    OpenWith,
    OpenInTab,
    Cut,
    Copy,
    Paste,
    Rename,
    Recycle,
    Erase,
    NewFolder,
    NewFile,
    CopyPath,
    Properties,
    Terminal,
    Editor,
    More,
    All,
    Refresh,
    Hidden,
    View,
    EditPath,
    Deep,
    Undo,
    Pin,
    Bin,
    /// Shows or leaves the space map.
    Space,
    Map,
    Largest,
    /// Shows a file of the map in its folder.
    Reveal,
    /// About what was right-clicked in the sidebar or path.
    AsideTab,
    AsideSpace,
    AsideMove,
    AsideRemove,
    /// Puts the chosen folder in a group, or in a new one.
    PutIn(usize),
    PutNew,
    PinHere(usize),
    /// In the Recycle Bin. The "sure" ones are the answers to our question.
    Restore,
    RestoreAll,
    EraseSure,
    Empty,
    EmptySure,
    Keep,
    GroupNew,
    GroupRename(usize),
    GroupRemove(usize),
    /// Whether Windows opens folders with Satchel.
    Folders(bool),
    /// Whether programs show Satchel for opening and saving.
    Dialogs(bool),
    /// Looks for a new version of Satchel, or installs it.
    Update,
    LookDaily,
    /// What only a picker has.
    Pick(pick::Act),
}

impl Cmd {
    /// What a button does, shown while the mouse is on it.
    fn label(self) -> Option<&'static str> {
        Some(match self {
            Self::Back => "Back",
            Self::Forward => "Forward",
            Self::Up => "Up one folder",
            Self::View => "Switch between list and grid",
            Self::Deep => "Search subfolders as well",
            Self::NewTab => "New tab",
            Self::NewFolder => "New folder",
            Self::Cut => "Cut",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::Rename => "Rename",
            Self::Undo => "Undo the last move or rename",
            Self::Recycle => "Move to the Recycle Bin",
            Self::Space => "Show what takes up space",
            Self::Map => "Everything here as tiles, by size",
            Self::Largest => "The largest files, however deep",
            Self::Restore => "Put back where it was",
            Self::Empty => "Delete everything in the bin for good",
            Self::Refresh => "Measure again",
            Self::PinHere(_) => "Add this folder to the group",
            Self::GroupNew => "Add a group for bookmarks",
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Typing {
    Path,
    Rename(PathBuf),
    /// The name of a group of bookmarks.
    Group(usize),
}

/// A window of its own, so it can blur what is behind it like the others.
struct Popup {
    hwnd: H,
    canvas: Canvas,
    /// Row height and padding of the last drawing.
    row: (i32, i32),
    styled: String,
    at: Point,
    since: Instant,
    items: Vec<(&'static str, String, &'static str, Cmd)>,
    sel: usize,
}

impl Popup {
    fn hit(&self, y: i32) -> Option<usize> {
        let (row, pad) = self.row;
        let i = if y < pad || row < 1 { return None } else { ((y - pad) / row) as usize };
        (i < self.items.len()).then_some(i)
    }
}
impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: our own window, on the thread that made it.
        unsafe { DestroyWindow(self.hwnd) };
    }
}

struct Tab {
    id: u64,
    path: PathBuf,
    entries: Vec<Entry>,
    shown: Vec<usize>,
    picked: Picked,
    scroll: f32,
    filter: Field,
    /// Searching in subfolders as well.
    deep: bool,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    loading: bool,
    problem: Option<String>,
    watch: Option<Watch>,
    generation: u64,
    stop: Arc<AtomicBool>,
    /// Picked and scrolled to once the list arrives.
    focus: Option<PathBuf>,
    space: Option<Space>,
}

impl Tab {
    fn bin(&self) -> bool {
        self.path == Path::new(bin::PLACE)
    }
    fn above(&self) -> Option<PathBuf> {
        self.path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_owned)
    }
    fn all(&self) -> Vec<&Entry> {
        self.shown.iter().map(|i| &self.entries[*i]).collect()
    }
    /// The space map, if it's shown.
    fn map(&self) -> Option<&Space> {
        self.space.as_ref().filter(|s| s.on)
    }
    /// What is picked, in the list or the map.
    fn chosen(&self) -> Vec<Entry> {
        match self.map() {
            Some(s) => s.picked.iter().map(|p| p.1.clone()).collect(),
            None => self.shown.iter().map(|i| &self.entries[*i]).filter(|e| self.picked.set.contains(&e.path)).cloned().collect(),
        }
    }
    fn paths(&self) -> Vec<PathBuf> {
        self.chosen().into_iter().map(|e| e.path).collect()
    }
}

struct Settings {
    hidden: bool,
    grid: bool,
    sort: Sort,
    reverse: bool,
    groups: Vec<Group>,
    drives_folded: bool,
    editor: String,
    /// Once a day, when a window opens.
    look_for_updates: bool,
    /// When the file was last written, to notice other windows' changes.
    stamp: Option<std::time::SystemTime>,
}

fn settings_file() -> PathBuf {
    std::env::var_os("SATCHEL_CONFIG").map(PathBuf::from).unwrap_or_else(|| theme::home().join(".config").join("satchel")).join("config.json")
}

fn settings_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(settings_file()).ok()?.modified().ok()
}

fn settings_json() -> Option<Json> {
    Json::parse(std::fs::read_to_string(settings_file()).ok()?.trim_start_matches('\u{feff}'))
}

/// The bookmarks before anyone changed them.
fn first_groups(places: &[(&'static str, &'static str, PathBuf)], j: &Json) -> Vec<Group> {
    // Up to 2026-12 there was one list without groups.
    let old = j.get("pins").arr().iter().filter_map(|p| p.str().map(str::to_owned));
    vec![Group { items: places.iter().map(|p| p.0.to_owned()).filter(|p| !marks::FIXED.contains(&p.as_str())).chain(old).collect(), ..Group::new("Places") }]
}

impl Settings {
    fn load(places: &[(&'static str, &'static str, PathBuf)]) -> Self {
        let stamp = settings_stamp();
        let j = settings_json().unwrap_or_default();
        let sort = j.get("sort").str().unwrap_or("name");
        let near = || kit::program("Grimoire");
        Self {
            hidden: j.get("show_hidden").bool().unwrap_or(false),
            grid: j.get("view").str() == Some("grid"),
            sort: Sort::ALL.iter().find(|s| s.1 == sort).map_or(Sort::Name, |s| s.0),
            reverse: j.get("reverse").bool().unwrap_or(false),
            groups: marks::load(j.get("groups")).unwrap_or_else(|| first_groups(places, &j)),
            drives_folded: j.get("drives_folded").bool().unwrap_or(false),
            stamp,
            look_for_updates: j.get("look_for_updates").bool().unwrap_or(true),
            editor: j.get("editor").str().map(str::to_owned).unwrap_or_else(|| near().map_or(String::new(), |p| p.to_string_lossy().into_owned())),
        }
    }
    /// Takes over what another window did to the sidebar.
    fn follow(&mut self) -> bool {
        let stamp = settings_stamp();
        if stamp == self.stamp {
            return false;
        }
        // Half written or without groups: nothing to take over.
        let Some((j, groups)) = settings_json().and_then(|j| marks::load(j.get("groups")).map(|g| (j, g))) else { return false };
        self.stamp = stamp;
        self.drives_folded = j.get("drives_folded").bool().unwrap_or(false);
        self.look_for_updates = j.get("look_for_updates").bool().unwrap_or(true);
        self.groups = groups;
        true
    }
    fn save(&mut self) {
        let mut j = Json::Null;
        j.set(&["show_hidden"], self.hidden.into());
        j.set(&["view"], if self.grid { "grid" } else { "list" }.into());
        j.set(&["sort"], Sort::ALL.iter().find(|s| s.0 == self.sort).map_or("name", |s| s.1).into());
        j.set(&["reverse"], self.reverse.into());
        j.set(&["editor"], self.editor.as_str().into());
        j.set(&["groups"], marks::save(&self.groups));
        j.set(&["drives_folded"], self.drives_folded.into());
        j.set(&["look_for_updates"], self.look_for_updates.into());
        let _ = theme::write(&settings_file(), &j.pretty());
        self.stamp = settings_stamp();
    }
}

struct App {
    w: H,
    scale: f32,
    canvas: Canvas,
    live: Live,
    set: Settings,
    updates: update::Updates,
    tabs: Vec<Tab>,
    tab: usize,
    next: u64,
    /// Name, symbol and path of what bookmarks can call by name.
    places: Vec<(&'static str, &'static str, PathBuf)>,
    drives: Vec<Drive>,
    /// The sidebar: where it is, how far it's scrolled and how far it can be.
    side: Rect,
    side_scroll: f32,
    side_most: f32,
    /// A bookmark or group held by the mouse, and whether it's moving yet.
    grab: Option<(Point, Hit, bool)>,
    /// What was right-clicked in the sidebar, or is about to get a group.
    aside: String,
    /// Where the next menu opens.
    menu_at: Point,
    /// Being deleted or moved; the space map forgets them once they're gone.
    leaving: Vec<PathBuf>,
    /// Things in the Recycle Bin and their size.
    bin: (u64, u64),
    /// What we asked about before deleting it for good.
    doomed: Vec<Entry>,
    pictures: Pictures,
    to: Sender<Msg>,
    from: Receiver<Msg>,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    mouse: Point,
    /// Pressed in the top strip. It acts when let go, unless it is dragged.
    waits: Option<Hit>,
    /// Where the left button went down, and whether that was on an item.
    down: Option<(Point, Option<usize>)>,
    /// What is behind the window shows through.
    clear: bool,
    band: Option<Rect>,
    /// The scroll bar's handle, and where on it the mouse holds it.
    thumb: Option<Rect>,
    holds: Option<i32>,
    /// A click on a picked item only unpicks the others when it's released.
    settle: Option<usize>,
    dragging: Vec<PathBuf>,
    typing: Option<(Typing, Field)>,
    popup: Option<Popup>,
    notice: Option<(String, bool, Instant)>,
    busy: usize,
    undo: Vec<Vec<(PathBuf, PathBuf)>>,
    /// Geometry of the last drawing.
    area: Rect,
    row: i32,
    columns: i32,
    active: bool,
    dirty: bool,
    ticks: u32,
    script: VecDeque<String>,
    script_at: Instant,
    /// Another program waits for something to be picked.
    pick: Option<pick::Pick>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static EVENTS: RefCell<VecDeque<Ev>> = RefCell::default();
    /// Height of the strip that moves the window, and the buttons in it.
    static STRIP: Cell<i32> = const { Cell::new(0) };
    static SOLID: RefCell<Vec<Rect>> = RefCell::default();
}

const WAKE: u32 = 0x8001;

/// Does all noted work. When called from inside other work it leaves the
/// notes for the outer call, so nothing ever runs twice at once.
fn pump() {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut()
            && let Some(app) = a.as_mut()
        {
            while let Some(e) = EVENTS.with_borrow_mut(|q| q.pop_front()) {
                app.handle(e);
            }
            app.receive();
            app.look_behind();
            if app.dirty {
                app.draw();
            }
        }
    });
}

extern "system" fn window_proc(w: H, m: u32, wp: usize, lp: isize) -> isize {
    let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
    // SAFETY: standard message handling; pointers in `lp` are valid for the
    // messages they come with.
    unsafe {
        let e = match m {
            // Our own frame: the whole window is ours to draw.
            0x0083 if wp != 0 => return 0,
            0x0024 => {
                let r = DefWindowProcW(w, m, wp, lp);
                fit_limits(w, &mut *(lp as *mut [[i32; 2]; 5]));
                return r;
            }
            0x0046 if IsZoomed(w) != 0 => {
                let r = DefWindowProcW(w, m, wp, lp);
                fit_maximised(&mut *(lp as *mut WindowPos));
                return r;
            }
            0x0084 => {
                let mut r = Rect::default();
                GetWindowRect(w, &mut r);
                let (x, y) = (x - r.l, y - r.t);
                let edge = if IsZoomed(w) != 0 { 0 } else { 6 };
                let (left, right, top, bottom) = (x < edge, x >= r.w() - edge, y < edge, y >= r.h() - edge);
                return match (left, right, top, bottom) {
                    (true, _, true, _) => 13,
                    (_, true, true, _) => 14,
                    (true, _, _, true) => 16,
                    (_, true, _, true) => 17,
                    (true, ..) => 10,
                    (_, true, ..) => 11,
                    (_, _, true, _) => 12,
                    (.., true) => 15,
                    _ if y < STRIP.get() && !SOLID.with_borrow(|s| s.iter().any(|r| r.has(x, y))) => 2,
                    _ => 1,
                };
            }
            0x0117 | 0x002B | 0x002C if fileops::menu_message(m, wp, lp) => return 0,
            // A pressed button or tab of the top strip is dragged.
            0x0200 if wp & 1 != 0 && let Some(from) = moves(w) => {
                EVENTS.with_borrow_mut(|q| q.push_back(Ev::Carried));
                pump();
                move_window(w, from);
                Ev::Leave
            }
            0x0200 => Ev::Move(x, y),
            0x02A3 => Ev::Leave,
            0x0201 => {
                pressed();
                Ev::Down(x, y, wp & 4 != 0)
            }
            0x0202 => Ev::Up,
            0x0203 => {
                pressed();
                Ev::Double(x, y)
            }
            0x0205 => Ev::Right(x, y),
            0x0208 => Ev::Middle(x, y),
            0x020C => Ev::Side((wp >> 16) == 1),
            0x020A => Ev::Wheel((wp >> 16) as i16 as f32 / 120.0),
            0x0100 => Ev::Key(wp as u32, false),
            0x0104 if wp == 0x73 => Ev::Close,
            // Other Alt keys stay with Windows.
            0x0104 if matches!(wp, 0x25..=0x27 | 0x0D) => Ev::Key(wp as u32, true),
            0x0102 => match char::from_u32(wp as u32).filter(|c| !c.is_control()) {
                Some(c) => Ev::Char(c),
                None => return 0,
            },
            // Grabbing the top strip or an edge closes the menu.
            0x00A1 | 0x00A4 => {
                EVENTS.with_borrow_mut(|q| q.push_back(Ev::CloseMenu));
                pump();
                if m == 0x00A1 && wp == 2 {
                    drag_empty(w, lp);
                    return 0;
                }
                return DefWindowProcW(w, m, wp, lp);
            }
            0x0113 => Ev::Tick,
            0x000F => {
                ValidateRect(w, std::ptr::null());
                Ev::Paint
            }
            0x0014 => return 1,
            0x0005 => Ev::Resized,
            0x02E0 => {
                let r = &*(lp as *const Rect);
                SetWindowPos(w, 0, r.l, r.t, r.w(), r.h(), 0x14);
                Ev::Resized
            }
            0x0006 => Ev::Active(wp as u16 != 0),
            // Keeps Windows from painting the old-style title bar.
            0x0086 => return 1,
            0x0233 => Ev::Dropped(wp as H),
            WAKE => Ev::Wake,
            0x0010 => Ev::Close,
            0x0002 => {
                PostQuitMessage(0);
                return 0;
            }
            _ => return DefWindowProcW(w, m, wp, lp),
        };
        EVENTS.with_borrow_mut(|q| q.push_back(e));
        pump();
        0
    }
}

extern "system" fn popup_proc(w: H, m: u32, wp: usize, lp: isize) -> isize {
    let y = (lp >> 16) as i16 as i32;
    let e = match m {
        // Clicks without taking the keyboard from the main window.
        0x0021 => return 3,
        0x0014 => return 1,
        0x0200 => {
            track_leave(w);
            Ev::Point(Some(y))
        }
        0x02A3 => Ev::Point(None),
        0x0202 | 0x0205 => Ev::Pick(y),
        0x000F => {
            // SAFETY: marks our window as painted; the loop draws it.
            unsafe { ValidateRect(w, std::ptr::null()) };
            Ev::ShowPopup
        }
        // SAFETY: the default for everything else.
        _ => return unsafe { DefWindowProcW(w, m, wp, lp) },
    };
    EVENTS.with_borrow_mut(|q| q.push_back(e));
    pump();
    0
}

fn held(k: i32) -> bool {
    // SAFETY: a plain query.
    unsafe { GetKeyState(k) < 0 }
}

impl App {
    fn new(w: H, start: PathBuf, script: &str) -> Self {
        let store = Store::new();
        let _ = store.seed();
        let (to, from) = channel();
        let send = to.clone();
        let pictures = Pictures::new(move |k, i| post(&send, w, Msg::Picture(k, i)));
        let mut places = vec![("Home", "\u{E80F}", theme::home())];
        places.extend(fileops::known_folders());
        places.push((bin::PLACE, "\u{E74D}", bin::PLACE.into()));
        let mut a = Self {
            w,
            scale: 1.0,
            canvas: Canvas::new(1, 1),
            live: Live::start(store),
            set: Settings::load(&places),
            updates: updates::new(settings_file().with_file_name("")),
            tabs: vec![],
            tab: 0,
            next: 1,
            places,
            drives: vec![],
            side: Rect::default(),
            side_scroll: 0.0,
            side_most: 0.0,
            grab: None,
            aside: String::new(),
            menu_at: Point::default(),
            leaving: vec![],
            bin: (0, 0),
            doomed: vec![],
            pictures,
            to,
            from,
            hits: vec![],
            hover: None,
            mouse: Point::default(),
            down: None,
            waits: None,
            clear: false,
            band: None,
            thumb: None,
            holds: None,
            settle: None,
            dragging: vec![],
            typing: None,
            popup: None,
            notice: None,
            busy: 0,
            undo: vec![],
            area: Rect::default(),
            row: 1,
            columns: 1,
            active: false,
            dirty: true,
            ticks: 0,
            script: script.split(';').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
            script_at: Instant::now(),
            pick: None,
        };
        a.add_tab(start);
        a.read_drives();
        a.restyle();
        a
    }

    fn thread(&self, f: impl FnOnce() -> Msg + Send + 'static) {
        let (to, w) = (self.to.clone(), self.w);
        std::thread::spawn(move || post(&to, w, f()));
    }

    fn say(&mut self, s: impl Into<String>, bad: bool) {
        self.notice = Some((s.into(), bad, Instant::now()));
        self.dirty = true;
    }

    /// Keeps the glass of the right-click menu in step with what is behind it.
    /// The window itself is too large for that and moves too much, so there
    /// Windows does the blur.
    fn look_behind(&mut self) {
        let news = lens::fresh();
        let glass = self.live.theme.blur == theme::Blur::Glass;
        if let Some(p) = &mut self.popup {
            for b in news.iter().filter(|b| b.window == p.hwnd) {
                p.canvas.behind(b);
            }
        }
        lens::watch(self.popup.iter().filter(|_| glass).map(|p| p.hwnd).collect());
    }

    fn restyle(&mut self) {
        let t = &self.live.theme;
        // The lens is for small windows. For one this
        // large it is too much work, and Windows' wide blur looks much the same.
        if t.blur == theme::Blur::Glass {
            kit::magnify::prepare();
        }
        let blur = if !t.see_through() { theme::Blur::None } else if t.blur == theme::Blur::Glass { theme::Blur::Soft } else { t.blur };
        glass(self.w, blur, 0, Rect::default());
        dark_menus(!t.is_light());
        let border = if t.border <= 0.0 { 0xFFFF_FFFE } else { let c = if self.active { t.accent } else { t.line() }; u32::from_le_bytes([c.0, c.1, c.2, 0]) };
        self.clear = blur != theme::Blur::None;
        let clear = self.clear;
        mark_own_edge(self.w, clear);
        if !clear {
            dwm(self.w, 34, border);
        }
        dwm(self.w, 33, if t.radius < 1.0 { 1 } else if t.radius <= 5.0 { 3 } else { 2 });
        self.dirty = true;
    }

    fn read_drives(&self) {
        self.thread(|| Msg::Drives(fileops::drives()));
        self.read_bin();
    }
    fn read_bin(&self) {
        self.thread(|| {
            let (n, size) = bin::state();
            Msg::Bin(n, size)
        });
    }

    // ---- tabs and folders ----

    fn add_tab(&mut self, path: PathBuf) {
        let t = Tab { id: self.next, path: PathBuf::new(), entries: vec![], shown: vec![], picked: Picked::default(), scroll: 0.0, filter: Field::default(), deep: false, back: vec![], forward: vec![], loading: false, problem: None, watch: None, generation: 0, stop: Arc::default(), focus: None, space: None };
        self.next += 1;
        let at = if self.tabs.is_empty() { 0 } else { self.tab + 1 };
        self.tabs.insert(at, t);
        self.tab = at;
        self.go(path);
        self.tabs[at].back.clear();
    }

    fn close_tab(&mut self, i: usize) {
        if self.tabs.len() == 1 {
            // SAFETY: our own window. 0x10 = close.
            unsafe { PostMessageW(self.w, 0x10, 0, 0) };
            return;
        }
        self.tabs.remove(i).stop.store(true, Ordering::Relaxed);
        if self.tab >= i && self.tab > 0 {
            self.tab -= 1;
        }
        self.typing = None;
    }

    fn t(&mut self) -> &mut Tab {
        &mut self.tabs[self.tab]
    }

    fn go(&mut self, path: PathBuf) {
        let t = self.t();
        if t.path != path {
            let old = std::mem::replace(&mut t.path, path);
            // Going up picks the folder you came from.
            t.focus = (old.parent() == Some(&t.path)).then(|| old.clone());
            t.back.push(old);
            t.forward.clear();
        }
        self.enter();
    }

    /// Shows the tab's path from scratch.
    fn enter(&mut self) {
        let t = self.t();
        t.entries.clear();
        t.shown.clear();
        t.picked = Picked::default();
        t.filter = Field::default();
        t.deep = false;
        t.scroll = 0.0;
        t.problem = None;
        t.watch = None;
        self.typing = None;
        self.pick_moved();
        if self.t().bin() {
            self.leave_map();
        }
        self.pictures.new_folder();
        self.reload();
        self.survey(false);
    }

    /// Has the shown space map measure the folder, if it hasn't yet.
    fn survey(&mut self, again: bool) {
        let (to, w) = (self.to.clone(), self.w);
        let t = self.t();
        let Some(s) = t.space.as_mut().filter(|s| s.on) else { return };
        s.picked.clear();
        if again || !s.covers(&t.path) {
            // Dropping the old one stops it.
            t.space = Some(Space::new(Scan::start(&t.path, move || post(&to, w, Msg::Scanned)), s.largest));
        }
        self.dirty = true;
    }

    /// Shows the space map of the folder.
    fn map_here(&mut self) {
        let (to, w) = (self.to.clone(), self.w);
        let t = self.t();
        t.scroll = 0.0;
        t.deep = false;
        match &mut t.space {
            Some(s) => s.on = true,
            None => t.space = Some(Space::new(Scan::start(&t.path, move || post(&to, w, Msg::Scanned)), false)),
        }
        self.survey(false);
    }

    fn leave_map(&mut self) {
        let t = self.t();
        t.scroll = 0.0;
        if let Some(s) = &mut t.space {
            s.on = false;
        }
        self.dirty = true;
    }

    fn reload(&mut self) {
        let t = self.t();
        t.stop.store(true, Ordering::Relaxed);
        t.stop = Arc::default();
        t.generation += 1;
        t.loading = true;
        let (id, g, path) = (t.id, t.generation, t.path.clone());
        self.dirty = true;
        if self.t().deep {
            return self.search();
        }
        if self.t().bin() {
            return self.thread(move || Msg::Listed(id, g, bin::list(), None));
        }
        // Watching starts before reading, so no change slips through. Windows
        // ends a watch together with the thread that began it, so not below.
        // A network that is gone would freeze the window; those aren't watched.
        let w = if fileops::remote(&path) { None } else { Watch::new(&path) };
        self.thread(move || Msg::Listed(id, g, model::list(&path), w));
    }

    fn search(&mut self) {
        let hidden = self.set.hidden;
        let (to, w) = (self.to.clone(), self.w);
        let t = self.t();
        t.entries.clear();
        t.shown.clear();
        t.picked = Picked::default();
        t.watch = None;
        let (id, g, path, text, stop) = (t.id, t.generation, t.path.clone(), t.filter.text.trim().to_owned(), t.stop.clone());
        if text.is_empty() {
            t.loading = false;
            return;
        }
        std::thread::spawn(move || {
            model::search(&path, &text, hidden, &stop, |v| post(&to, w, Msg::Found(id, g, v, false)));
            post(&to, w, Msg::Found(id, g, vec![], true));
        });
    }

    fn arrange(&mut self) {
        let (hidden, sort, reverse) = (self.set.hidden, self.set.sort, self.set.reverse);
        let t = self.t();
        let filter = if t.deep { "" } else { t.filter.text.as_str() };
        t.shown = model::arrange(&t.entries, filter, hidden, sort, reverse);
        let t = &mut self.tabs[self.tab];
        if let Some(p) = &self.pick {
            t.shown.retain(|i| p.shows(&t.entries[*i]));
        }
        let known: std::collections::HashSet<&PathBuf> = t.shown.iter().map(|i| &t.entries[*i].path).collect();
        t.picked.set.retain(|p| known.contains(p));
        t.picked.at = t.picked.at.min(t.shown.len().saturating_sub(1));
        self.dirty = true;
    }

    fn focus_wanted(&mut self) {
        let t = self.t();
        if let Some(p) = t.focus.take()
            && let Some(i) = t.shown.iter().position(|i| t.entries[*i].path == p)
        {
            let all: Vec<&Entry> = t.shown.iter().map(|i| &t.entries[*i]).collect();
            t.picked.click(i, &all, false, false);
            self.reveal(i);
        }
    }

    fn receive(&mut self) {
        while let Ok(m) = self.from.try_recv() {
            self.dirty = true;
            match m {
                Msg::Listed(id, g, r, watch) => {
                    let Some(i) = self.tabs.iter().position(|t| t.id == id && t.generation == g) else { continue };
                    let now = std::mem::replace(&mut self.tab, i);
                    let t = self.t();
                    t.loading = false;
                    t.watch = watch;
                    match r {
                        Ok(v) => (t.entries, t.problem) = (v, None),
                        Err(e) => (t.entries, t.problem) = (vec![], Some(e)),
                    }
                    self.arrange();
                    self.focus_wanted();
                    self.tab = now;
                }
                Msg::Found(id, g, v, done) => {
                    let Some(i) = self.tabs.iter().position(|t| t.id == id && t.generation == g) else { continue };
                    let now = std::mem::replace(&mut self.tab, i);
                    let t = self.t();
                    t.entries.extend(v);
                    t.loading = !done;
                    self.arrange();
                    self.tab = now;
                }
                Msg::Picture(k, i) => self.pictures.arrived(k, i),
                Msg::Drives(d) => self.drives = d,
                Msg::Bin(n, size) => {
                    let old = std::mem::replace(&mut self.bin, (n, size));
                    if old != self.bin && self.t().bin() && !self.t().loading {
                        self.reload();
                    }
                }
                // It may turn out that the folder isn't part of what was read.
                Msg::Scanned => {
                    let lost = { let t = self.t(); t.map().is_some_and(|s| !s.covers(&t.path)) };
                    if lost {
                        self.survey(false);
                    }
                }
                Msg::Done(r, what, back) => {
                    self.busy = self.busy.saturating_sub(1);
                    match r {
                        Ok(true) => {
                            self.say(what, false);
                            if !back.is_empty() {
                                self.undo.push(back);
                            }
                        }
                        Ok(false) => self.say("Stopped before everything was done", true),
                        Err(e) => self.say(e, true),
                    }
                    for p in std::mem::take(&mut self.leaving) {
                        if p.symlink_metadata().is_err() {
                            self.tabs.iter_mut().filter_map(|t| t.space.as_mut()).for_each(|s| s.forget(&p));
                        } else if self.busy > 0 {
                            self.leaving.push(p);
                        }
                    }
                    self.reload();
                    self.read_drives();
                }
            }
        }
    }

    // ---- file operations ----

    fn job(&mut self, j: Job, what: &'static str) {
        self.busy += 1;
        self.dirty = true;
        // Undo is only offered where going back can't replace anything.
        let back = match &j {
            Job::Move(from, to) => {
                let pairs: Vec<_> = from.iter().filter_map(|f| Some((to.join(f.file_name()?), f.clone()))).collect();
                if pairs.iter().all(|p| !p.0.exists()) { pairs } else { vec![] }
            }
            _ => vec![],
        };
        if let Job::Move(v, _) | Job::Recycle(v) | Job::Erase(v) = &j {
            self.leaving.extend(v.iter().cloned());
        }
        let w = self.w;
        self.thread(move || Msg::Done(fileops::run(&j, w), what, back));
    }

    /// Copies or moves files into a folder, from the clipboard or a drop.
    fn bring(&mut self, files: Vec<PathBuf>, to: PathBuf, cut: bool) {
        let here = files.iter().all(|f| f.parent() == Some(&to));
        if files.iter().any(|f| to.starts_with(f)) {
            return self.say("A folder can't go inside itself", true);
        }
        match (cut, here) {
            (true, true) => {}
            (true, false) => self.job(Job::Move(files, to), "Moved"),
            (false, _) => self.job(Job::Copy(files, to, here), "Copied"),
        }
    }

    fn undo(&mut self) {
        let Some(v) = self.undo.pop() else { return self.say("Nothing to undo. Deleted files are in the Recycle Bin", false) };
        let bad = v.iter().filter_map(|(now, before)| fileops::rename(now, before).err()).next();
        match bad {
            None => self.say("Undone", false),
            Some(e) => self.say(format!("Couldn't undo everything: {e}"), true),
        }
        self.reload();
    }

    fn finish_typing(&mut self) {
        let Some((what, f)) = self.typing.take() else { return };
        self.dirty = true;
        match what {
            Typing::Path => {
                let s = f.text.trim().trim_matches('"').to_owned();
                if s.eq_ignore_ascii_case(bin::PLACE) {
                    return self.go(bin::PLACE.into());
                }
                let p = match s.strip_prefix('~') {
                    Some(rest) => theme::home().join(rest.trim_start_matches(['/', '\\'])),
                    // "C:" alone would mean the last folder used on C.
                    None if s.len() == 2 && s.ends_with(':') => PathBuf::from(s + "\\"),
                    None => self.t().path.join(s.replace('/', "\\")),
                };
                if p.is_file() {
                    self.open_at(&p);
                } else {
                    self.go(p);
                }
            }
            Typing::Group(i) => {
                let name = f.text.trim();
                if let Some(g) = self.set.groups.get_mut(i).filter(|_| !name.is_empty()) {
                    g.name = name.to_owned();
                    self.set.save();
                }
            }
            Typing::Rename(old) => {
                let name = f.text.trim().to_owned();
                if old.file_name().is_some_and(|n| n.to_string_lossy() == name) {
                    return;
                }
                if let Some(why) = model::bad_name(&name) {
                    return self.say(why, true);
                }
                let new = old.with_file_name(&name);
                match fileops::rename(&old, &new) {
                    Ok(()) => {
                        self.undo.push(vec![(new.clone(), old)]);
                        self.t().focus = Some(new);
                        self.reload();
                    }
                    Err(e) if e.raw_os_error() == Some(183) => self.say(format!("{name} already exists"), true),
                    Err(e) => self.say(format!("Can't rename: {e}"), true),
                }
            }
        }
    }

    /// Shows a file's folder with the file picked.
    fn open_at(&mut self, file: &Path) {
        if let Some(d) = file.parent() {
            self.go(d.to_owned());
            self.t().focus = Some(file.to_owned());
        }
    }

    fn open(&mut self, e: &Entry) {
        if e.dir {
            return self.go(e.path.clone());
        }
        if e.ext() == "lnk"
            && let Some(p) = win::link_target(&e.path.to_string_lossy()).0.map(PathBuf::from).filter(|p| p.is_dir())
        {
            return self.go(p);
        }
        if self.pick.is_some() {
            return self.pick_files(vec![e.path.clone()]);
        }
        if !fileops::execute(self.w, &e.path, "") {
            self.say(format!("Windows couldn't open {}", e.name), true);
        }
    }

    fn run(&mut self, c: Cmd) {
        self.dirty = true;
        let chosen = self.t().chosen();
        let picked: Vec<PathBuf> = chosen.iter().map(|e| e.path.clone()).collect();
        let here = self.t().path.clone();
        let first = chosen.first().cloned();
        let mapped = self.t().map().is_some();
        if let Cmd::Pick(a) = c {
            return self.pick_act(a);
        }
        if self.run_bin(c, &chosen) {
            return;
        }
        match c {
            Cmd::Back | Cmd::Forward => {
                let t = self.t();
                let from = if c == Cmd::Back { &mut t.back } else { &mut t.forward };
                if let Some(p) = from.pop() {
                    let old = std::mem::replace(&mut t.path, p);
                    t.focus = (old.parent() == Some(&t.path)).then(|| old.clone());
                    if c == Cmd::Back { t.forward.push(old) } else { t.back.push(old) }
                    self.enter();
                }
            }
            Cmd::Up => {
                if let Some(p) = self.t().above() {
                    self.go(p);
                }
            }
            // SAFETY: our own window.
            Cmd::Minimise => drop(unsafe { ShowWindow(self.w, 6) } != 0),
            Cmd::Maximise => unsafe {
                ShowWindow(self.w, if IsZoomed(self.w) != 0 { 9 } else { 3 });
            },
            Cmd::Close => unsafe {
                PostMessageW(self.w, 0x10, 0, 0);
            },
            Cmd::NewTab => self.add_tab(here),
            Cmd::CloseTab => self.close_tab(self.tab),
            Cmd::Open => {
                if self.pick.is_some() && chosen.len() > 1 {
                    return self.pick_act(pick::Act::Accept);
                }
                // One folder opens here; many things open one by one.
                if picked.len() > 15 {
                    return self.say("That's a lot to open at once. Pick 15 or fewer", true);
                }
                match chosen.as_slice() {
                    [e] => self.open(e),
                    v => v.iter().for_each(|e| if e.dir { self.add_tab(e.path.clone()) } else { self.open(e) }),
                }
            }
            Cmd::OpenInTab => first.filter(|e| e.dir).into_iter().for_each(|e| self.add_tab(e.path)),
            Cmd::OpenWith | Cmd::Properties => {
                let p = first.map_or(here, |e| e.path);
                fileops::execute(self.w, &p, if c == Cmd::OpenWith { "openas" } else { "properties" });
            }
            Cmd::Cut | Cmd::Copy if !picked.is_empty() => {
                let n = picked.len();
                let ok = fileops::clip_files(self.w, &picked, c == Cmd::Cut);
                self.say(if !ok { "Another program is using the clipboard. Try again".into() } else { format!("{n} {} ready to {}", if n == 1 { "item" } else { "items" }, if c == Cmd::Cut { "move" } else { "paste" }) }, !ok);
            }
            Cmd::Paste => {
                if let Some((v, cut)) = fileops::clipped_files(self.w) {
                    self.bring(v, here, cut);
                    if cut {
                        fileops::clear_clipboard(self.w);
                    }
                } else {
                    self.say("There are no files to paste", false);
                }
            }
            Cmd::Rename => {
                if let Some(e) = first {
                    if mapped {
                        self.reveal_file(&e.path);
                    }
                    let name = e.path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                    // The ending stays unmarked, so it's kept by default.
                    let stem = if e.dir { None } else { name.rfind('.').filter(|i| *i > 0) };
                    let mut f = Field::new(&name);
                    f.caret = stem.map_or(f.len(), |i| name[..i].chars().count());
                    self.typing = Some((Typing::Rename(e.path), f));
                }
            }
            Cmd::Recycle if !picked.is_empty() => self.job(Job::Recycle(picked), "Moved to the Recycle Bin"),
            Cmd::Erase if !picked.is_empty() => self.job(Job::Erase(picked), "Deleted"),
            Cmd::NewFolder | Cmd::NewFile => {
                self.leave_map_if(mapped);
                let p = model::free_name(&here, if c == Cmd::NewFolder { "New folder" } else { "New file.txt" });
                let r = if c == Cmd::NewFolder { std::fs::create_dir(&p) } else { std::fs::File::create_new(&p).map(|_| ()) };
                match r {
                    Ok(()) => {
                        let mut f = Field::new(&p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()));
                        if c == Cmd::NewFile {
                            f.caret -= 4;
                        }
                        self.t().focus = Some(p.clone());
                        self.reload();
                        self.typing = Some((Typing::Rename(p), f));
                    }
                    Err(e) => self.say(format!("Can't create it here: {e}"), true),
                }
            }
            Cmd::CopyPath => {
                let v = if picked.is_empty() { vec![here] } else { picked };
                fileops::clip_text(self.w, &v.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\r\n"));
                self.say("Path copied", false);
            }
            Cmd::Terminal => {
                let d = first.filter(|e| e.dir).map_or(here, |e| e.path);
                let s = |c: &str| std::process::Command::new(c).current_dir(&d).spawn();
                // The terminal chosen in Sanctum, except for Windows' own,
                // which ignores the working folder unless told.
                if let Some((_, open)) = kit::default_app("terminal").filter(|t| !t.1.contains("WindowsTerminal")) {
                    if !win::open_in(&open, "", &d) {
                        self.say("The terminal set in Sanctum can't be started", true);
                    }
                    return;
                }
                if let Some(own) = kit::program("Script")
                    && std::process::Command::new(own).arg(&d).current_dir(&d).spawn().is_ok()
                {
                    return;
                }
                if std::process::Command::new("wt.exe").arg("-d").arg(&d).spawn().or_else(|_| s("powershell.exe")).is_err() {
                    self.say("No terminal found", true);
                }
            }
            Cmd::Editor => {
                let p = first.map_or(here, |e| e.path);
                let (_, editor) = self.editor();
                // A backslash before the last quote would count as part of the name.
                let p = p.to_string_lossy();
                if !win::open(&editor, &format!("\"{p}{}\"", if p.ends_with('\\') { "\\" } else { "" })) {
                    self.say("The editor set in the settings can't be started", true);
                }
            }
            Cmd::More => {
                let v = if picked.is_empty() { vec![here] } else { picked };
                self.draw();
                fileops::windows_menu(self.w, &v, cursor());
                self.reload();
            }
            Cmd::All if mapped => {}
            Cmd::All => {
                let t = self.t();
                t.picked.set = t.shown.iter().map(|i| t.entries[*i].path.clone()).collect();
            }
            Cmd::Refresh => {
                self.reload();
                self.survey(true);
                self.read_drives();
            }
            Cmd::Hidden => {
                self.set.hidden = !self.set.hidden;
                self.set.save();
                self.arrange();
            }
            // The first click only leaves the map.
            Cmd::View if mapped => self.leave_map(),
            Cmd::View => {
                self.set.grid = !self.set.grid;
                self.set.save();
                self.t().scroll = 0.0;
            }
            Cmd::EditPath => self.typing = Some((Typing::Path, Field::new(&here.to_string_lossy()))),
            Cmd::Deep => {
                self.leave_map_if(mapped);
                let t = self.t();
                t.deep = !t.deep;
                self.reload();
            }
            Cmd::Undo => self.undo(),
            Cmd::Pin => {
                let p = first.filter(|e| e.dir).map_or(here, |e| e.path);
                self.aside = self.key_of(&p);
                if marks::find(&self.set.groups, &self.aside).is_some() {
                    self.run(Cmd::AsideRemove);
                } else {
                    self.choose_group();
                }
            }
            Cmd::Space if mapped => self.leave_map(),
            Cmd::Space => {
                self.map_here();
            }
            Cmd::Map | Cmd::Largest => {
                let t = self.t();
                t.scroll = 0.0;
                if let Some(s) = &mut t.space {
                    s.largest = c == Cmd::Largest;
                    s.tiles.clear();
                    s.picked.clear();
                }
            }
            Cmd::Reveal => first.into_iter().for_each(|e| self.reveal_file(&e.path)),
            _ if self.run_side(c) => {}
            Cmd::Bin => drop(win::open("explorer.exe", "shell:RecycleBinFolder")),
            Cmd::Update => self.update(),
            Cmd::LookDaily => {
                self.set.look_for_updates ^= true;
                self.set.save();
            }
            Cmd::Folders(on) => match (folders::set(on), on) {
                (true, true) => self.say("Windows now opens folders in Satchel", false),
                (true, false) => self.say("Windows opens folders as it did before", false),
                (false, _) => self.say("Windows didn't allow the change", true),
            },
            Cmd::Dialogs(on) => match (dialogs::set(on), on) {
                (true, true) => self.say("Programs now open and save with Satchel. Restart those that are running", false),
                (true, false) => self.say("Programs open and save with Windows' own window again", false),
                (false, _) => self.say("That didn't work, so Windows' own window stays", true),
            },
            _ => {}
        }
    }

    /// Commands of the Recycle Bin, and a word about those that make no sense
    /// there. False for all others.
    fn run_bin(&mut self, c: Cmd, chosen: &[Entry]) -> bool {
        let here = self.t().bin();
        match c {
            Cmd::Restore | Cmd::Recycle | Cmd::Erase if here && chosen.is_empty() => self.say("Pick something first", false),
            Cmd::Restore if here => self.restore(chosen.to_vec()),
            Cmd::RestoreAll if here => self.restore(self.tabs[self.tab].entries.clone()),
            Cmd::Recycle | Cmd::Erase if here => {
                self.doomed = chosen.to_vec();
                let size = chosen.iter().map(|e| e.size).sum();
                let what = if let [e] = chosen { e.name.clone() } else { format!("{} items", chosen.len()) };
                self.ask(format!("Delete {what} for good ({})", model::size(size)), Cmd::EraseSure);
            }
            Cmd::Empty if self.bin.0 == 0 => self.say("The Recycle Bin is empty", false),
            Cmd::Empty => {
                let (n, size) = self.bin;
                self.ask(format!("Delete {} for good ({})", if n == 1 { "the only item".into() } else { format!("all {} items", space::number(n)) }, model::size(size)), Cmd::EmptySure);
            }
            Cmd::EraseSure | Cmd::EmptySure => {
                let v = std::mem::take(&mut self.doomed);
                self.busy += 1;
                self.thread(move || {
                    let r = if c == Cmd::EmptySure { bin::list().and_then(|v| bin::erase(&v)) } else { bin::erase(&v) };
                    Msg::Done(r.map(|_| true), if c == Cmd::EmptySure { "The Recycle Bin is empty" } else { "Deleted for good" }, vec![])
                });
            }
            Cmd::Keep => self.doomed.clear(),
            Cmd::Open | Cmd::OpenWith | Cmd::OpenInTab if here => self.say("Restore it first, then it can be opened", false),
            Cmd::Cut | Cmd::Copy | Cmd::Paste | Cmd::Rename | Cmd::NewFolder | Cmd::NewFile | Cmd::CopyPath | Cmd::Properties | Cmd::Terminal | Cmd::Editor | Cmd::More | Cmd::Deep | Cmd::Space if here => self.say("Not in the Recycle Bin", false),
            _ => return false,
        }
        true
    }

    fn restore(&mut self, v: Vec<Entry>) {
        self.busy += 1;
        self.thread(move || {
            let r = bin::restore(&v);
            let what = if r == Ok(true) { "Restored. Where the name was taken, \"(restored)\" was added" } else { "Restored" };
            Msg::Done(r.map(|_| true), what, vec![])
        });
    }

    /// Nothing is deleted for good without this.
    fn ask(&mut self, what: String, yes: Cmd) {
        self.open_menu(self.menu_at, vec![("\u{E74D}", what, "", yes), ("\u{E711}", "Keep".into(), "Esc", Cmd::Keep)]);
    }

    fn bin_context(&mut self, at: Point) {
        let one = |g, l: &str, k, c| (g, l.to_owned(), k, c);
        let m = if self.t().chosen().is_empty() {
            vec![one("\u{E7A7}", "Restore everything", "", Cmd::RestoreAll), one("\u{E74D}", "Empty the Recycle Bin", "", Cmd::Empty)]
        } else {
            vec![one("\u{E7A7}", "Restore", "", Cmd::Restore), one("\u{E74D}", "Delete for good", "Del", Cmd::Erase)]
        };
        self.open_menu(at, m);
    }

    fn leave_map_if(&mut self, on: bool) {
        if on {
            self.leave_map();
        }
    }

    /// Shows a file of the map in its folder, in a tab of its own so the map stays.
    fn reveal_file(&mut self, p: &Path) {
        if let Some(d) = p.parent() {
            self.add_tab(d.to_owned());
            self.t().focus = Some(p.to_owned());
        }
    }

    /// The program behind "Open in ...": (name, what to start). The one chosen
    /// in Sanctum comes before the one in our own settings.
    fn editor(&self) -> (String, String) {
        kit::default_app("editor").unwrap_or_else(|| (Path::new(&self.set.editor).file_stem().map_or(String::new(), |n| n.to_string_lossy().into_owned()), self.set.editor.clone()))
    }

    fn context(&mut self, at: Point) {
        if self.t().bin() {
            return self.bin_context(at);
        }
        let v = self.t().chosen();
        let one = v.first().cloned().filter(|_| v.len() == 1);
        let mapped = self.t().map().is_some();
        let folder = one.as_ref().is_some_and(|e| e.dir);
        let pin = one.as_ref().filter(|e| e.dir).map_or(self.t().path.clone(), |e| e.path.clone());
        let pin = if marks::find(&self.set.groups, &self.key_of(&pin)).is_some() { "Remove from the sidebar" } else { "Add to the sidebar" };
        let editor = Some(self.editor().0);
        if let Some(e) = one.as_ref().filter(|e| e.dir) {
            self.aside = self.key_of(&e.path);
        }
        let mut m: Vec<(&'static str, String, &'static str, Cmd)> = vec![];
        let mut add = |g, l: &str, k, c| m.push((g, l.to_owned(), k, c));
        if v.is_empty() {
            add("\u{E8F4}", "New folder", "Ctrl+Shift+N", Cmd::NewFolder);
            add("\u{E7C3}", "New file", "", Cmd::NewFile);
            add("\u{E77F}", "Paste", "Ctrl+V", Cmd::Paste);
            add("\u{EB05}", if mapped { "Back to the files" } else { "Show what takes up space" }, "Ctrl+M", Cmd::Space);
        } else {
            add("\u{E8E5}", "Open", "Enter", Cmd::Open);
            if folder {
                add("\u{E710}", "Open in a new tab", "", Cmd::OpenInTab);
            } else if one.is_some() {
                add("\u{E7AC}", "Open with...", "", Cmd::OpenWith);
            }
            if folder && !mapped {
                add("\u{EB05}", "Show what takes up space", "", Cmd::AsideSpace);
            }
            if mapped && one.is_some() {
                add("\u{E838}", "Show in its folder", "", Cmd::Reveal);
            }
            add("\u{E8C6}", "Cut", "Ctrl+X", Cmd::Cut);
            add("\u{E8C8}", "Copy", "Ctrl+C", Cmd::Copy);
            if one.is_some() {
                add("\u{E8AC}", "Rename", "F2", Cmd::Rename);
            }
            add("\u{E74D}", "Move to the Recycle Bin", "Del", Cmd::Recycle);
        }
        if v.is_empty() || folder {
            add("\u{E718}", pin, if v.is_empty() { "Ctrl+D" } else { "" }, Cmd::Pin);
            add("\u{E756}", "Open a terminal here", "", Cmd::Terminal);
        }
        if let Some(n) = editor.filter(|n| !n.is_empty() && v.len() < 2) {
            let mut c = n.chars();
            let n: String = c.next().into_iter().flat_map(|c| c.to_uppercase()).chain(c).collect();
            add("\u{E943}", &format!("Open in {n}"), "", Cmd::Editor);
        }
        add("\u{E71B}", "Copy path", "", Cmd::CopyPath);
        add("\u{E946}", "Properties", "", Cmd::Properties);
        add("\u{E712}", "More from Windows...", "", Cmd::More);
        self.open_menu(at, m);
    }

    fn open_menu(&mut self, at: Point, m: Vec<(&'static str, String, &'static str, Cmd)>) {
        self.menu_at = at;
        // Topmost, no taskbar button, never takes the keyboard.
        let hwnd = create("SatchelPopup", "", 0x0800_0088, Rect::default());
        self.popup = Some(Popup { hwnd, canvas: Canvas::new(1, 1), row: (0, 0), styled: String::new(), at, since: Instant::now(), items: m, sel: usize::MAX });
        self.dirty = true;
    }

    // ---- input ----

    /// Total height of the list, and the visible height, in pixels.
    fn extent(&self) -> (f32, f32) {
        let t = &self.tabs[self.tab];
        // The map itself always fits.
        let n = t.map().map_or(t.shown.len(), |s| if s.largest { s.tiles.len() } else { 0 }) as i32;
        (((n + self.columns - 1) / self.columns * self.row) as f32, self.area.h() as f32)
    }
    fn reveal(&mut self, i: usize) {
        let (row, view) = (self.row as f32, self.extent().1);
        let y = (i as i32 / self.columns) as f32 * row;
        let t = self.t();
        t.scroll = t.scroll.min(y).max(y + row - view).max(0.0);
        self.dirty = true;
    }
    fn pick(&mut self, i: usize, ctrl: bool, shift: bool) {
        let t = self.t();
        let all: Vec<&Entry> = t.shown.iter().map(|i| &t.entries[*i]).collect();
        t.picked.click(i, &all, ctrl, shift);
        self.pick_follow();
        self.dirty = true;
    }
    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.has(x, y)).map(|h| h.1.clone())
    }

    fn filtered(&mut self) {
        if self.t().deep {
            // A fresh search for every letter; the old one is told to stop.
            return self.reload();
        }
        self.t().scroll = 0.0;
        self.t().picked = Picked::default();
        self.arrange();
        if self.t().map().is_some() {
            return;
        }
        if !self.t().filter.text.is_empty() && !self.t().shown.is_empty() {
            self.pick(0, false, false);
        }
    }

    fn key(&mut self, k: u32, alt: bool) {
        let (ctrl, shift) = (held(0x11), held(0x10));
        self.press(k, alt, ctrl, shift);
    }

    fn press(&mut self, k: u32, alt: bool, ctrl: bool, shift: bool) {
        self.dirty = true;
        if let Some(p) = &mut self.popup {
            let n = p.items.len();
            match k {
                0x28 => p.sel = if p.sel >= n - 1 { 0 } else { p.sel + 1 },
                0x26 => p.sel = if p.sel == 0 || p.sel >= n { n - 1 } else { p.sel - 1 },
                0x0D => {
                    let c = p.items.get(p.sel).map(|i| i.3);
                    self.popup = None;
                    if let Some(c) = c {
                        self.run(c);
                    }
                }
                0x1B => self.popup = None,
                _ => {}
            }
            return;
        }
        if self.typing.is_none() && self.pick_key(k, alt, ctrl, shift) {
            return;
        }
        if self.typing.is_some() || !self.t().filter.text.is_empty() {
            let w = self.w;
            let typing = self.typing.is_some();
            let f = match &mut self.typing {
                Some((_, f)) => f,
                None => &mut self.tabs[self.tab].filter,
            };
            // With a filter, files keep copy and paste; in a field it's text.
            if typing && ctrl {
                match k {
                    0x43 | 0x58 if f.caret != f.anchor => {
                        fileops::clip_text(w, &f.part(f.range()));
                        if k == 0x58 {
                            f.insert("");
                        }
                        return;
                    }
                    0x56 => return f.insert(&fileops::clipped_text(w).unwrap_or_default()),
                    _ => {}
                }
            }
            match k {
                0x0D if typing => return self.finish_typing(),
                0x1B if typing => return self.typing = None,
                _ if typing => {
                    f.key(k, ctrl, shift);
                    return;
                }
                0x08 => {
                    f.key(k, ctrl, shift);
                    return self.filtered();
                }
                0x1B => {
                    *f = Field::default();
                    self.t().deep = false;
                    return self.reload();
                }
                _ => {}
            }
        }
        if self.t().map().is_some() && !ctrl && !alt && self.step_map(k) {
            return;
        }
        let n = self.t().shown.len();
        let at = self.t().picked.at;
        let none = self.t().picked.set.is_empty();
        let page = (self.area.h() / self.row.max(1)).max(1) * self.columns;
        let cols = self.columns;
        let step = |s: &mut Self, by: i32| {
            if n > 0 {
                let to = if none { 0 } else { (at as i32 + by).clamp(0, n as i32 - 1) } as usize;
                s.pick(to, false, shift);
                s.reveal(to);
            }
        };
        let c = match (k, ctrl, alt, shift) {
            (0x25, _, true, _) => Cmd::Back,
            (0x27, _, true, _) => Cmd::Forward,
            (0x26, _, true, _) => Cmd::Up,
            (0x0D, _, true, _) => Cmd::Properties,
            (0x26, ..) => return step(self, -cols),
            (0x28, ..) => return step(self, cols),
            (0x25, false, ..) if cols > 1 => return step(self, -1),
            (0x27, false, ..) if cols > 1 => return step(self, 1),
            (0x25, false, ..) => Cmd::Up,
            (0x27, false, ..) => {
                // In a list, right goes into a folder.
                match self.t().all().get(at) {
                    Some(e) if e.dir && !none => Cmd::Open,
                    _ => return,
                }
            }
            (0x21, ..) => return step(self, -page),
            (0x22, ..) => return step(self, page),
            (0x24, ..) => return step(self, i32::MIN / 2),
            (0x23, ..) => return step(self, i32::MAX / 2),
            (0x0D, ..) => Cmd::Open,
            (0x08, ..) => Cmd::Up,
            (0x71, ..) => Cmd::Rename,
            (0x74, ..) => Cmd::Refresh,
            (0x2E, _, _, true) => Cmd::Erase,
            (0x2E, ..) => Cmd::Recycle,
            (0x1B, ..) => {
                self.grab = None;
                self.t().picked.set.clear();
                return;
            }
            (0x09, true, ..) => {
                let n = self.tabs.len();
                self.tab = (self.tab + if shift { n - 1 } else { 1 }) % n;
                self.reload();
                return;
            }
            (0x5D, ..) => {
                let p = Point { x: self.area.l + self.row, y: self.area.t + self.row };
                return self.context(p);
            }
            (k, true, ..) => match k as u8 {
                b'A' => Cmd::All,
                b'C' => Cmd::Copy,
                b'X' => Cmd::Cut,
                b'V' => Cmd::Paste,
                b'Z' => Cmd::Undo,
                b'L' => Cmd::EditPath,
                b'F' => Cmd::Deep,
                b'H' => Cmd::Hidden,
                b'T' => Cmd::NewTab,
                b'W' => Cmd::CloseTab,
                b'G' => Cmd::View,
                b'M' => Cmd::Space,
                b'D' => Cmd::Pin,
                b'N' if shift => Cmd::NewFolder,
                b'N' => {
                    let _ = std::env::current_exe().and_then(|e| std::process::Command::new(e).arg(&self.tabs[self.tab].path).spawn());
                    return;
                }
                _ => return,
            },
            _ => return,
        };
        self.menu_at = Point { x: self.area.l + self.row, y: self.area.t + self.row };
        self.run(c);
    }

    fn char(&mut self, c: char) {
        if self.popup.is_some() {
            return;
        }
        self.dirty = true;
        if self.typing.is_none() && self.pick_char(c) {
            return;
        }
        match &mut self.typing {
            Some((_, f)) => f.insert(c.encode_utf8(&mut [0; 4])),
            None => {
                self.t().filter.insert(c.encode_utf8(&mut [0; 4]));
                self.filtered();
            }
        }
    }

    fn down(&mut self, x: i32, y: i32, shift: bool, double: bool) {
        self.mouse = Point { x, y };
        self.dirty = true;
        let hit = self.hit(x, y);
        if self.popup.take().is_some() {
            return;
        }
        if self.typing.is_some() {
            if hit == Some(Hit::PathBar) {
                return;
            }
            // Clicking elsewhere keeps a new name but drops a half typed path.
            match &self.typing {
                Some((Typing::Rename(_) | Typing::Group(_), _)) => self.finish_typing(),
                _ => self.typing = None,
            }
        }
        self.pick_click(&hit);
        let strip = y < STRIP.get() && hit.is_some();
        if strip || matches!(hit, Some(Hit::Tab(_) | Hit::CloseTab(_))) {
            may_move();
            // SAFETY: our own window; released on mouse up.
            unsafe { SetCapture(self.w) };
        }
        if strip || matches!(hit, Some(Hit::CloseTab(_))) {
            self.waits = hit;
            return;
        }
        self.act(hit, x, y, shift, double);
    }

    /// What a click on something does.
    fn act(&mut self, hit: Option<Hit>, x: i32, y: i32, shift: bool, double: bool) {
        let ctrl = held(0x11);
        match hit {
            Some(Hit::Go(p)) => self.go(p),
            Some(Hit::Do(c)) => {
                self.menu_at = Point { x, y };
                self.run(c);
            }
            Some(h @ (Hit::Mark(..) | Hit::Group(_))) => {
                // Opened on release, because it may also be dragged.
                self.grab = Some((Point { x, y }, h, false));
                // SAFETY: our own window; released on mouse up.
                unsafe { SetCapture(self.w) };
            }
            Some(Hit::Drives) => {
                self.set.drives_folded = !self.set.drives_folded;
                self.set.save();
            }
            Some(Hit::Tile(id, rest)) if double && !ctrl => self.open_tile(id, rest),
            Some(Hit::Tile(id, rest)) => self.pick_tile(id, rest, ctrl),
            Some(Hit::PathBar) => self.run(Cmd::EditPath),
            Some(Hit::Tab(i)) => {
                self.tab = i;
                self.reload();
            }
            Some(Hit::CloseTab(i)) => self.close_tab(i),
            Some(Hit::Sort(s)) => {
                self.set.reverse = self.set.sort == s && !self.set.reverse;
                self.set.sort = s;
                self.set.save();
                self.arrange();
            }
            Some(Hit::Item(i)) if double && !ctrl => {
                if let Some(e) = self.t().all().get(i).map(|e| (*e).clone()) {
                    self.open(&e);
                }
            }
            Some(Hit::Item(i)) => {
                let t = self.t();
                let picked = t.shown.get(i).is_some_and(|i| t.picked.set.contains(&t.entries[*i].path));
                if picked && !ctrl && !shift {
                    self.settle = Some(i);
                } else {
                    self.pick(i, ctrl, shift);
                }
                self.down = Some((Point { x, y }, Some(i)));
            }
            Some(Hit::Thumb) => {
                let r = self.thumb.unwrap_or_default();
                // Next to the handle it jumps there first.
                self.holds = Some(if y >= r.t && y < r.b { y - r.t } else { r.h() / 2 });
                // SAFETY: our own window; released on mouse up.
                unsafe { SetCapture(self.w) };
                self.pull(y);
            }
            Some(Hit::List) if self.t().map().is_some() => {
                self.t().space.iter_mut().for_each(|s| s.picked.clear());
            }
            Some(Hit::List) => {
                if !ctrl {
                    self.t().picked.set.clear();
                }
                self.down = Some((Point { x, y }, None));
                // SAFETY: our own window; released on mouse up.
                unsafe { SetCapture(self.w) };
            }
            _ => {}
        }
    }

    /// Moves the scroll bar's handle along with the mouse.
    fn pull(&mut self, y: i32) {
        let (Some(hold), Some(r)) = (self.holds, self.thumb) else { return };
        let (total, view) = self.extent();
        let room = (view - r.h() as f32).max(1.0);
        let at = (y - hold - self.area.t) as f32 / room;
        self.t().scroll = at.clamp(0.0, 1.0) * (total - view).max(0.0);
        self.dirty = true;
    }

    fn moved(&mut self, x: i32, y: i32) {
        self.mouse = Point { x, y };
        if self.holds.is_some() {
            return self.pull(y);
        }
        if let Some((p, _, lifted)) = &mut self.grab {
            *lifted |= (x - p.x).abs().max((y - p.y).abs()) > (5.0 * self.scale) as i32;
            self.dirty = true;
            return;
        }
        if let Some((p, item)) = self.down {
            let far = (x - p.x).abs().max((y - p.y).abs()) > (5.0 * self.scale) as i32;
            match item {
                Some(_) if far && self.t().bin() => {
                    (self.down, self.settle) = (None, None);
                    self.say("Things in the Recycle Bin can only be restored or deleted", false);
                }
                Some(_) if far => {
                    (self.down, self.settle) = (None, None);
                    let v = self.t().paths();
                    self.dragging = v.clone();
                    self.draw();
                    fileops::drag(self.w, &v);
                    // A drop on ourselves is waiting in the queue by now.
                    if !EVENTS.with_borrow(|q| q.iter().any(|e| matches!(e, Ev::Dropped(_)))) {
                        self.dragging.clear();
                        self.reload();
                    }
                }
                None if far || self.band.is_some() => {
                    let b = Rect { l: p.x.min(x), t: p.y.min(y), r: p.x.max(x), b: p.y.max(y) };
                    self.band = Some(b);
                    let hit: Vec<usize> = self.hits.iter().filter_map(|(r, h)| if let Hit::Item(i) = h { (r.l < b.r && r.r > b.l && r.t < b.b && r.b > b.t).then_some(*i) } else { None }).collect();
                    let t = self.t();
                    t.picked.set = hit.iter().map(|i| t.entries[t.shown[*i]].path.clone()).collect();
                    self.pick_follow();
                    self.dirty = true;
                }
                _ => {}
            }
            return;
        }
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            self.dirty = true;
            track_leave(self.w);
        }
    }

    fn dropped(&mut self, d: H) {
        let (files, p) = fileops::dropped(d);
        // Over a folder it goes into that folder, otherwise into this one.
        let to = match self.hit(p.x, p.y) {
            Some(Hit::Item(i)) => self.t().all().get(i).filter(|e| e.dir).map(|e| e.path.clone()),
            Some(Hit::Go(p)) => Some(p),
            Some(Hit::Mark(g, i)) => match self.set.groups[g].items.get(i).and_then(|k| self.mark(k)) {
                Some((_, _, p)) => p,
                None => None,
            },
            Some(Hit::Group(g)) => {
                self.dragging.clear();
                return self.bookmark(files, g);
            }
            // Next to a bookmark nothing should move by accident.
            Some(Hit::Side | Hit::Drives) => {
                self.dragging.clear();
                return self.say("Drop it on a folder, or on a group's name to bookmark it", false);
            }
            _ => None,
        };
        let own = !self.dragging.is_empty();
        self.dragging.clear();
        let to = to.unwrap_or_else(|| self.t().path.clone());
        if to == Path::new(bin::PLACE) {
            return self.job(Job::Recycle(files), "Moved to the Recycle Bin");
        }
        // As in Explorer: move on the same drive, copy between drives.
        let same = files.first().is_some_and(|f| f.components().next() == to.components().next());
        let cut = if held(0x11) { false } else { held(0x10) || same };
        if own && files.contains(&to) {
            return;
        }
        self.bring(files, to, cut);
    }

    fn handle(&mut self, e: Ev) {
        match e {
            Ev::Paint => self.canvas.show(self.w),
            Ev::Resized => {
                // SAFETY: a plain query.
                self.scale = unsafe { GetDpiForWindow(self.w) } as f32 / 96.0;
                self.dirty = true;
            }
            Ev::Active(on) => {
                self.active = on;
                self.popup = None;
                self.restyle();
            }
            Ev::Move(x, y) => self.moved(x, y),
            Ev::Leave => {
                self.hover = None;
                self.dirty = true;
            }
            Ev::Down(x, y, shift) => self.down(x, y, shift, false),
            Ev::Double(x, y) => self.down(x, y, false, true),
            Ev::Carried => {
                (self.waits, self.hover, self.dirty) = (None, None, true);
            }
            Ev::Up => {
                let Point { x, y } = self.mouse;
                if let Some(h) = self.waits.take()
                    && self.hit(x, y).as_ref() == Some(&h)
                {
                    // SAFETY: gives back what `down` took.
                    unsafe { ReleaseCapture() };
                    return self.act(Some(h), x, y, false, false);
                }
                if let Some(i) = self.settle.take() {
                    self.pick(i, false, false);
                }
                if let Some((_, h, lifted)) = self.grab.take() {
                    if lifted { self.put_down(h) } else { self.open_side(h) }
                }
                (self.down, self.band, self.holds) = (None, None, None);
                // SAFETY: gives back what `down` took.
                unsafe { ReleaseCapture() };
                self.dirty = true;
            }
            Ev::Right(x, y) => {
                match self.hit(x, y) {
                    Some(h @ (Hit::Mark(..) | Hit::Group(_) | Hit::Side | Hit::Go(_))) => {
                        self.typing = None;
                        return self.side_context(h, Point { x, y });
                    }
                    Some(Hit::Tile(id, rest)) => {
                        if !self.t().map().is_some_and(|s| s.picked.iter().any(|p| p.0 == id)) || rest {
                            self.pick_tile(id, rest, false);
                        }
                        if rest {
                            return;
                        }
                    }
                    Some(Hit::Item(i)) => {
                        let e = self.t().all().get(i).map(|e| e.path.clone());
                        if e.is_some_and(|e| !self.tabs[self.tab].picked.set.contains(&e)) {
                            self.pick(i, false, false);
                        }
                    }
                    Some(Hit::List) => {
                        let t = self.t();
                        t.picked.set.clear();
                        t.space.iter_mut().for_each(|s| s.picked.clear());
                    }
                    _ => return,
                }
                self.typing = None;
                self.context(Point { x, y });
            }
            Ev::Middle(x, y) => match self.hit(x, y) {
                Some(Hit::Tab(i) | Hit::CloseTab(i)) => {
                    self.close_tab(i);
                    self.dirty = true;
                }
                Some(Hit::Item(i)) => {
                    if let Some(p) = self.t().all().get(i).filter(|e| e.dir).map(|e| e.path.clone()) {
                        self.add_tab(p);
                    }
                }
                Some(Hit::Go(p)) => self.add_tab(p),
                Some(Hit::Mark(g, i)) => {
                    if let Some((_, _, Some(p))) = self.set.groups[g].items.get(i).and_then(|k| self.mark(k)) {
                        self.add_tab(p);
                    }
                }
                Some(Hit::Tile(id, false)) => {
                    let e = self.t().map().map(|s| s.scan.tree().entry(id));
                    e.filter(|e| e.dir).into_iter().for_each(|e| self.add_tab(e.path));
                }
                _ => {}
            },
            Ev::Side(back) => self.run(if back { Cmd::Back } else { Cmd::Forward }),
            Ev::Wheel(by) if self.side.has(self.mouse.x, self.mouse.y) => {
                self.popup = None;
                self.side_scroll = (self.side_scroll - by * self.row_height() * 2.0).clamp(0.0, self.side_most);
                self.dirty = true;
            }
            Ev::Wheel(by) => {
                if held(0x11) {
                    return self.run(Cmd::View);
                }
                self.popup = None;
                let row = if self.set.grid { self.row as f32 * 0.6 } else { self.row as f32 * 3.0 };
                self.t().scroll -= by * row;
                self.dirty = true;
            }
            Ev::Key(k, alt) => self.key(k, alt),
            Ev::Char(c) => self.char(c),
            Ev::Dropped(d) => self.dropped(d),
            Ev::Tick => self.tick(),
            Ev::Wake => {}
            Ev::CloseMenu => {
                self.dirty |= self.popup.take().is_some();
            }
            Ev::Point(y) => {
                if let Some(p) = &mut self.popup {
                    let sel = y.and_then(|y| p.hit(y)).unwrap_or(usize::MAX);
                    self.dirty |= sel != p.sel;
                    p.sel = sel;
                }
            }
            Ev::Pick(y) => {
                // The second half of a double click is no answer to a question.
                let hasty = |p: &Popup, c: Cmd| matches!(c, Cmd::EraseSure | Cmd::EmptySure) && p.since.elapsed().as_millis() < 500;
                if let Some(c) = self.popup.as_ref().and_then(|p| Some(p.items[p.hit(y)?].3).filter(|c| !hasty(p, *c))) {
                    self.popup = None;
                    self.run(c);
                }
            }
            Ev::ShowPopup => {
                if let Some(p) = &mut self.popup {
                    p.canvas.show(p.hwnd);
                }
            }
            // Windows' progress window belongs to ours, so it has to stay.
            Ev::Close if self.busy > 0 => self.say("Still working. Close again when that's done", true),
            // SAFETY: our own window, on its own thread.
            Ev::Close => unsafe {
                self.pick.iter().for_each(|p| p.free_owner());
                DestroyWindow(self.w);
            },
        }
    }

    fn tick(&mut self) {
        self.ticks += 1;
        self.poll_updates();
        if self.live.poll() {
            self.pictures.recolor();
            self.restyle();
        }
        if self.notice.as_ref().is_some_and(|n| n.2.elapsed().as_secs() > 6) {
            self.notice = None;
            self.dirty = true;
        }
        // Not while a name is being typed: the list would move under it.
        if self.typing.is_none() && self.down.is_none() && !self.t().loading && self.t().watch.as_ref().is_some_and(|w| w.changed()) {
            self.reload();
        }
        // Another window may have changed the bookmarks.
        if self.ticks % 4 == 0 && self.typing.is_none() && self.grab.is_none() && self.popup.is_none() {
            self.dirty |= self.set.follow();
        }
        // The map grows while it's being measured.
        self.dirty |= self.t().map().is_some_and(|s| !s.scan.tree().done);
        // While the bin is shown, others may add to it.
        if self.ticks % 12 == 0 && self.t().bin() {
            self.read_bin();
        }
        if self.ticks % 240 == 0 {
            self.read_drives();
        }
        while Instant::now() >= self.script_at {
            let Some(s) = self.script.pop_front() else { return };
            let (what, arg) = s.split_once(' ').unwrap_or((&s, ""));
            match what {
                "wait" => self.script_at = Instant::now() + Duration::from_millis(arg.parse().unwrap_or(300)),
                "type" => arg.chars().for_each(|c| self.char(c)),
                // "key 13", with c, s and a for Ctrl, Shift and Alt.
                "key" => {
                    let k = arg.trim_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0);
                    self.press(k, arg.contains('a'), arg.contains('c'), arg.contains('s'));
                }
                "more" => self.run(Cmd::More),
                // Mouse work: "hover 40 90", "click 40 90", "drag 40 90 300" (down).
                // "move 40 90 300 200" drags to any place, "right 40 90" opens a menu.
                "right" | "double" | "move" | "hold" => {
                    let v: Vec<i32> = arg.split(' ').filter_map(|a| a.parse().ok()).collect();
                    match (what, &v[..]) {
                        ("right", [x, y]) => self.handle(Ev::Right(*x, *y)),
                        ("double", [x, y]) => self.handle(Ev::Double(*x, *y)),
                        (_, [x, y, x2, y2]) => {
                            self.handle(Ev::Down(*x, *y, false));
                            self.moved(*x2, *y2);
                            if what == "move" {
                                self.handle(Ev::Up);
                            }
                        }
                        _ => {}
                    }
                }
                "hover" | "click" | "drag" => {
                    let v: Vec<i32> = arg.split(' ').filter_map(|a| a.parse().ok()).collect();
                    if let [x, y, ..] = v[..] {
                        self.moved(x, y);
                        if what != "hover" {
                            self.handle(Ev::Down(x, y, false));
                            if let Some(to) = v.get(2) {
                                self.moved(x, *to);
                            }
                            self.handle(Ev::Up);
                        }
                    }
                }
                "drop" => self.dropped(fileops::pack(&[PathBuf::from(arg)])),
                "undo" => self.run(Cmd::Undo),
                "update" => self.run(Cmd::Update),
                "side" => self.side_context(Hit::Side, Point { x: 60, y: 60 }),
                "menu" => self.context(Point { x: self.area.l + self.area.w() / 3, y: self.area.t + self.row * 2 }),
                "accept" => self.run(Cmd::Pick(pick::Act::Accept)),
                "sure" => self.run(Cmd::Pick(pick::Act::Sure)),
                "quit" => self.run(Cmd::Close),
                _ => {}
            }
        }
    }
}

fn post(to: &Sender<Msg>, w: H, m: Msg) {
    let _ = to.send(m);
    // SAFETY: wakes our window's loop; harmless if it's gone.
    unsafe { PostMessageW(w, WAKE, 0, 0) };
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(what) = args.first().filter(|a| *a == "--folders" || *a == "--dialogs") {
        let set = if what == "--folders" { folders::set } else { dialogs::set };
        let ok = match args.get(1).map(String::as_str) {
            Some("on") => set(true),
            Some("off") => set(false),
            _ => false,
        };
        std::process::exit(!ok as i32);
    }
    if args.first().is_some_and(|a| a == "--watch") {
        return watch::run();
    }
    if args.first().is_some_and(|a| a == "--updated") {
        return updates::finish();
    }
    let picker = args.first().is_some_and(|a| a == "--pick").then(|| {
        let mut s = vec![];
        let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut s);
        pick::Pick::read(&String::from_utf8_lossy(&s))
    });
    let picking = picker.is_some();
    let select = args.first().filter(|a| *a == "--select").and(args.get(1)).map(|s| folders::argument(s));
    let script = args.iter().position(|a| a == "--do");
    let start = args.first().filter(|_| script != Some(0)).map(|s| folders::argument(s));
    dpi_aware();
    // SAFETY: start-up calls, once, on the only thread that has windows.
    // OLE is needed for dragging.
    unsafe { fileops::OleInitialize(std::ptr::null_mut()) };
    gfx::start();
    register("SatchelWindow", window_proc);
    register("SatchelPopup", popup_proc);
    let Some(m) = monitor_at(cursor()) else { return };
    let (w, h) = ((1180.0 * m.scale) as i32, (740.0 * m.scale) as i32);
    let r = Rect::new(m.area.l + (m.area.w() - w).max(0) / 2, m.area.t + (m.area.h() - h).max(0) / 2, w.min(m.area.w()), h.min(m.area.h()));
    let w = create_app("SatchelWindow", "Satchel", r);
    let (dir, file) = match start {
        Some(_) if picking => (picker.as_ref().map_or_else(theme::home, |p| p.start()), None),
        Some(_) if select.is_some() => (select.as_deref().and_then(Path::parent).map_or_else(theme::home, Path::to_owned), select),
        Some(p) if p == Path::new(bin::PLACE) => (p, None),
        Some(p) if p.is_file() => (p.parent().map(Path::to_owned).unwrap_or_default(), Some(p)),
        Some(p) => (std::path::absolute(&p).unwrap_or(p), None),
        None => (theme::home(), None),
    };
    let mut app = App::new(w, dir, script.map_or("", |i| args.get(i + 1).map_or("", |s| s)));
    app.tabs[0].focus = file;
    app.scale = m.scale;
    if let Some(p) = &picker {
        p.place(w, m.scale);
    }
    app.pick = picker;
    // Someone who picks a file waits for that only.
    if !picking {
        app.updates.start(app.set.look_for_updates);
    }
    APP.set(Some(app));
    // SAFETY: our own window. 0x27 = apply the new frame, keep place and size.
    unsafe {
        fileops::DragAcceptFiles(w, 1);
        SetWindowPos(w, 0, 0, 0, 0, 0, 0x27);
        SetTimer(w, 1, 250, 0);
        // With settings of its own it's a test, which shouldn't take the keyboard.
        ShowWindow(w, if std::env::var_os("SATCHEL_CONFIG").is_some() { 4 } else { 5 });
    }
    // Started by the watcher, which Windows doesn't let hand over the keyboard.
    if args.iter().any(|a| a == "--front") {
        bring(w);
    }
    pump();
    run_loop(pump);
    if picking {
        let p = APP.take().and_then(|a| a.pick).filter(|p| !p.result.is_empty());
        let sent = p.map(|p| std::io::Write::write_all(&mut std::io::stdout(), p.answer().as_bytes()));
        std::process::exit(match sent {
            Some(Ok(())) => 0,
            Some(Err(_)) => 2,
            None => 1,
        });
    }
}
