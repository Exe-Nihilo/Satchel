//! Satchel as the window in which another program has a file or folder picked.
//!
//! The program itself talks to our `dialog` library, which starts
//! `satchel --pick`. The request comes in on standard input and the answer goes
//! out on standard output, one "word value" on each line. We end with 0 when
//! something was picked and 1 when not; after anything else the library shows
//! Windows' own window.

use super::{App, Cmd, Hit, bin, draw::field, model, model::Entry, model::Field, settings_file};
use kit::{
    fileops,
    gfx::{Align, Canvas, GLYPHS},
    win::{self, *},
};
use std::path::{Path, PathBuf};
use theme::{Theme, json::Json};

#[link(name = "user32")]
unsafe extern "system" {
    fn EnableWindow(w: H, on: i32) -> i32;
    #[link_name = "SetWindowLongPtrW"]
    fn set_long(w: H, i: i32, v: isize) -> isize;
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Open,
    Save,
    Folder,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Accept,
    Cancel,
    /// The answer to "replace it?" and "create it?".
    Sure,
    No,
    /// Shows the kinds of files there are, and chooses one.
    Types,
    Type(usize),
}

#[derive(Default)]
pub struct Pick {
    pub kind: Kind,
    multi: bool,
    must_exist: bool,
    ask_create: bool,
    ask_replace: bool,
    keep_links: bool,
    title: String,
    button: String,
    label: String,
    /// The program that asks. It gets the folder it used last.
    app: String,
    folder: Option<PathBuf>,
    usual: Option<PathBuf>,
    /// What to put after a name without an ending. None = the program does that.
    ext: Option<String>,
    /// Kinds of files: a name and patterns as in "*.jpg;*.png".
    types: Vec<(String, String)>,
    kind_at: usize,
    pub owner: H,
    pub name: Field,
    /// The name was typed, not taken from what is picked.
    typed: bool,
    /// The keyboard goes to the name.
    focused: bool,
    pending: Vec<PathBuf>,
    pub result: Vec<PathBuf>,
}

/// Whether a name fits patterns as in "*.jpg;*.png".
fn fits(name: &str, patterns: &str) -> bool {
    fn one(n: &[char], p: &[char]) -> bool {
        match p {
            [] => n.is_empty(),
            ['*', rest @ ..] => (0..=n.len()).any(|i| one(&n[i..], rest)),
            ['?', rest @ ..] => !n.is_empty() && one(&n[1..], rest),
            [c, rest @ ..] => n.first() == Some(c) && one(&n[1..], rest),
        }
    }
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let mut all = patterns.split(';').map(str::trim).filter(|p| !p.is_empty()).peekable();
    // "*.*" also means names without a dot.
    all.peek().is_none() || all.any(|p| p == "*.*" || one(&n, &p.to_lowercase().chars().collect::<Vec<_>>()))
}

/// The first real ending in patterns: "jpg" for "*.jpg;*.png".
fn ending(patterns: &str) -> Option<&str> {
    patterns.split(';').filter_map(|p| p.trim().strip_prefix("*.")).find(|e| !e.is_empty() && !e.contains(['*', '?']))
}

/// What was typed for several files: "a.txt" "b.txt".
fn names(s: &str) -> Vec<String> {
    let s = s.trim();
    if s.matches('"').count() > 2 {
        s.split('"').map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect()
    } else {
        let one = s.trim_matches('"').trim();
        if one.is_empty() { vec![] } else { vec![one.to_owned()] }
    }
}

fn full(here: &Path, s: &str) -> PathBuf {
    match s.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => theme::home().join(rest.trim_start_matches(['/', '\\'])),
        // "C:" alone would mean the last folder used on C.
        _ if s.len() == 2 && s.ends_with(':') => PathBuf::from(format!("{s}\\")),
        _ => here.join(s.replace('/', "\\")),
    }
}

fn memory() -> PathBuf {
    settings_file().with_file_name("picked.json")
}
fn remembered() -> Json {
    std::fs::read_to_string(memory()).ok().and_then(|s| Json::parse(&s)).unwrap_or_default()
}

impl Pick {
    pub fn read(text: &str) -> Self {
        let mut p = Self::default();
        for l in text.lines() {
            let (k, v) = l.split_once(' ').unwrap_or((l, ""));
            match k {
                "kind" => p.kind = match v { "save" => Kind::Save, "folder" => Kind::Folder, _ => Kind::Open },
                "multi" => p.multi = true,
                "must-exist" => p.must_exist = true,
                "ask-create" => p.ask_create = true,
                "ask-replace" => p.ask_replace = true,
                "keep-links" => p.keep_links = true,
                "title" => p.title = v.into(),
                // An "&" marks the letter for Alt.
                "button" => p.button = v.replace('&', ""),
                "label" => p.label = v.replace('&', ""),
                "app" => p.app = v.to_lowercase(),
                "folder" => p.folder = Some(v.into()),
                "usual" => p.usual = Some(v.into()),
                "ext" => p.ext = Some(v.trim_start_matches('.').into()),
                "type" => {
                    let (patterns, name) = v.split_once('|').unwrap_or((v, v));
                    p.types.push((name.into(), patterns.into()));
                }
                "type-at" => p.kind_at = v.parse().unwrap_or(0),
                "owner" => p.owner = v.parse().unwrap_or(0),
                "name" => p.name = Field::new(v),
                _ => {}
            }
        }
        p.kind_at = p.kind_at.min(p.types.len().saturating_sub(1));
        // The name may come with its folder.
        let given = PathBuf::from(&p.name.text);
        if given.is_absolute() && let (Some(d), Some(n)) = (given.parent(), given.file_name()) {
            p.folder = Some(d.into());
            p.name = Field::new(&n.to_string_lossy());
        }
        p.typed = !p.name.text.is_empty();
        p.focused = p.kind == Kind::Save;
        // The ending stays unmarked, so it's kept by default.
        if let Some(i) = p.name.text.rfind('.').filter(|i| *i > 0 && p.kind == Kind::Save) {
            p.name.caret = p.name.text[..i].chars().count();
        }
        p
    }

    /// Where to begin: where the program says, where it was last, where it
    /// would like to, or the documents.
    pub fn start(&self) -> PathBuf {
        let last = remembered().get(&self.app).str().map(PathBuf::from);
        let documents = || fileops::known_folders().into_iter().find(|k| k.0 == "Documents").map(|k| k.2);
        [self.folder.clone(), last, self.usual.clone()].into_iter().flatten().find(|p| p.is_dir()).or_else(documents).unwrap_or_else(theme::home)
    }

    /// The picker belongs to the window that asks, which waits meanwhile.
    pub fn place(&self, w: H, scale: f32) {
        let px = |n: f32| (n * scale) as i32;
        let around = Some(win::window_rect(self.owner)).filter(|r| self.owner != 0 && r.w() > 200 && r.h() > 100);
        let Some(m) = monitor_at(around.map_or_else(cursor, |r| Point { x: (r.l + r.r) / 2, y: (r.t + r.b) / 2 })) else { return };
        let (cw, ch) = (px(980.0).min(m.area.w()), px(640.0).min(m.area.h()));
        let o = around.unwrap_or(m.area);
        let x = (o.l + (o.w() - cw) / 2).clamp(m.area.l, m.area.r - cw);
        let y = (o.t + (o.h() - ch) / 2).clamp(m.area.t, m.area.b - ch);
        // SAFETY: our own window; -8 = the window it belongs to. 0x14 = keep
        // the order and don't activate.
        unsafe {
            if self.owner != 0 && IsWindow(self.owner) != 0 {
                set_long(w, -8, self.owner);
            }
            SetWindowPos(w, 0, x, y, cw, ch, 0x14);
        }
    }

    /// Before our window goes, or Windows would hand the focus to another program.
    pub fn free_owner(&self) {
        if self.owner != 0 {
            // SAFETY: works on any handle.
            unsafe { EnableWindow(self.owner, 1) };
        }
    }

    pub fn answer(&self) -> String {
        let mut s = format!("type-at {}\n", self.kind_at);
        self.result.iter().for_each(|p| s += &format!("path {}\n", p.display()));
        s
    }

    pub fn shows(&self, e: &Entry) -> bool {
        e.dir || (self.kind != Kind::Folder && self.types.get(self.kind_at).is_none_or(|t| fits(&e.path.file_name().unwrap_or_default().to_string_lossy(), &t.1) || (e.ext() == "lnk" && !self.keep_links)))
    }

    /// The name with the ending that belongs to the chosen kind of file.
    fn with_ending(&self, name: &str) -> String {
        let Some(usual) = &self.ext else { return name.into() };
        let patterns = self.types.get(self.kind_at).map_or("", |t| t.1.as_str());
        let has = Path::new(name).extension().is_some();
        match ending(patterns) {
            Some(_) if has && fits(name, patterns) => name.into(),
            Some(e) => format!("{name}.{}", if usual.is_empty() || !fits(&format!("x.{usual}"), patterns) { e } else { usual }),
            None if has || usual.is_empty() => name.into(),
            None => format!("{name}.{usual}"),
        }
    }

    fn choose_type(&mut self, i: usize) {
        let old = self.types.get(self.kind_at).map_or("", |t| &t.1).to_owned();
        self.kind_at = i.min(self.types.len().saturating_sub(1));
        let Some(new) = self.types.get(self.kind_at).and_then(|t| ending(&t.1)) else { return };
        let name = &self.name.text.clone();
        if self.kind == Kind::Save && self.ext.is_some() && let Some((stem, _)) = name.rsplit_once('.') && ending(&old).is_some() && fits(name, &old) {
            self.name = Field::new(&format!("{stem}.{new}"));
            self.name.caret = stem.chars().count();
        }
        if self.ext.is_some() {
            self.ext = Some(new.to_owned());
        }
    }
}

impl App {
    fn p(&mut self) -> &mut Pick {
        self.pick.get_or_insert_default()
    }

    /// Shows the name of what was just picked.
    pub fn pick_follow(&mut self) {
        let Some(kind) = self.pick.as_ref().map(|p| p.kind) else { return };
        let v: Vec<Entry> = self.t().chosen().into_iter().filter(|e| e.dir == (kind == Kind::Folder)).collect();
        let name = |e: &Entry| e.path.file_name().map_or_else(|| e.path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        let text = match v.as_slice() {
            // A name that was typed stays when folders are looked through.
            [] => return,
            [e] => name(e),
            v if self.p().multi => v.iter().map(|e| format!("\"{}\"", name(e))).collect::<Vec<_>>().join(" "),
            v => name(&v[0]),
        };
        let p = self.p();
        p.name = Field::new(&text);
        p.typed = kind == Kind::Save;
    }

    /// In another folder a picked name means nothing. For saving it stays.
    pub fn pick_moved(&mut self) {
        if let Some(p) = self.pick.as_mut() {
            if p.kind == Kind::Save {
                p.focused = true;
            } else {
                (p.name, p.typed) = (Field::default(), false);
            }
        }
    }

    /// A click anywhere: the keyboard follows it.
    pub fn pick_click(&mut self, hit: &Option<Hit>) {
        if let Some(p) = self.pick.as_mut() {
            match hit {
                Some(Hit::NameBox) => p.focused = true,
                Some(Hit::Do(_)) => {}
                _ => p.focused = false,
            }
        }
    }

    pub fn pick_char(&mut self, c: char) -> bool {
        let Some(p) = self.pick.as_mut().filter(|p| p.focused) else { return false };
        p.name.insert(c.encode_utf8(&mut [0; 4]));
        p.typed = true;
        true
    }

    /// True when the key was for the picker.
    pub fn pick_key(&mut self, k: u32, alt: bool, ctrl: bool, shift: bool) -> bool {
        let filtering = !self.t().filter.text.is_empty() || self.t().deep;
        let w = self.w;
        let Some(p) = self.pick.as_mut() else { return false };
        match (k, ctrl) {
            _ if alt => return false,
            // A second window or the space map can't answer.
            (0x4E, true) if !shift => return true,
            (0x4D, true) => return true,
            (0x09, false) => p.focused = !p.focused,
            (0x0D, _) if p.focused => self.pick_act(Act::Accept),
            (0x1B, _) if p.focused || !filtering => self.pick_act(Act::Cancel),
            _ if !p.focused => return false,
            (0x26 | 0x28, _) => {
                p.focused = false;
                return false;
            }
            (0x43 | 0x58, true) => {
                if p.name.caret != p.name.anchor {
                    fileops::clip_text(w, &p.name.part(p.name.range()));
                    if k == 0x58 {
                        p.name.insert("");
                        p.typed = true;
                    }
                }
            }
            (0x56, true) => {
                p.name.insert(&fileops::clipped_text(w).unwrap_or_default());
                p.typed = true;
            }
            (0x08 | 0x2E | 0x41 | 0x23..=0x25 | 0x27, _) if k != 0x41 || ctrl => {
                p.typed |= matches!(k, 0x08 | 0x2E);
                p.name.key(k, ctrl, shift);
            }
            _ => return false,
        }
        true
    }

    pub fn pick_act(&mut self, a: Act) {
        self.dirty = true;
        match a {
            Act::Cancel => {
                self.p().result.clear();
                self.run(Cmd::Close);
            }
            Act::Accept => self.accept(),
            Act::Sure => {
                let v = std::mem::take(&mut self.p().pending);
                self.answer_with(v);
            }
            Act::No => self.p().pending.clear(),
            Act::Types => {
                let m = self.p().types.iter().enumerate().map(|(i, t)| ("\u{E7C3}", t.0.clone(), "", Cmd::Pick(Act::Type(i)))).collect();
                self.open_menu(self.menu_at, m);
            }
            Act::Type(i) => {
                self.p().choose_type(i);
                self.arrange();
            }
        }
    }

    fn accept(&mut self) {
        let here = self.t().path.clone();
        let chosen = self.t().chosen();
        let (kind, typed, multi) = { let p = self.p(); (p.kind, p.typed, p.multi) };
        let mut v: Vec<PathBuf> = if typed {
            let mut n = names(&self.p().name.text);
            if kind == Kind::Save {
                n.truncate(1);
            }
            n.iter().map(|n| full(&here, n)).collect()
        } else {
            // Picked along with files, folders don't count.
            let files = kind != Kind::Folder && chosen.iter().any(|e| !e.dir);
            chosen.iter().filter(|e| if files { !e.dir } else { kind != Kind::Folder || e.dir }).map(|e| e.path.clone()).collect()
        };
        if v.is_empty() && kind == Kind::Folder {
            v = vec![here];
        }
        if v.iter().any(|p| p.starts_with(bin::PLACE)) {
            return self.say("Not in the Recycle Bin", false);
        }
        if !multi && v.len() > 1 {
            return self.say("Pick only one", true);
        }
        match v.as_slice() {
            [] => self.say(if kind == Kind::Save { "Type a name first" } else { "Pick a file first" }, false),
            // The name of a folder leads there.
            [d] if kind != Kind::Folder && d.is_dir() => {
                let d = d.clone();
                if kind == Kind::Save {
                    self.p().name = Field::default();
                }
                self.go(d);
            }
            _ => self.offer(v),
        }
    }

    /// Files that were opened, by a double click or Enter.
    pub fn pick_files(&mut self, v: Vec<PathBuf>) {
        if self.t().bin() {
            return self.say("Not in the Recycle Bin", false);
        }
        self.offer(v);
    }

    /// Checks what was picked, and asks where the program wants that.
    fn offer(&mut self, mut v: Vec<PathBuf>) {
        let p = self.p();
        let (kind, must, create, replace, links) = (p.kind, p.must_exist, p.ask_create, p.ask_replace, p.keep_links);
        let short = |p: &Path| p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        match kind {
            Kind::Folder => {
                if let Some(bad) = v.iter().find(|p| !p.is_dir()) {
                    return self.say(format!("There is no folder {}", short(bad)), true);
                }
            }
            Kind::Open => {
                for f in v.iter_mut().filter(|f| !links && f.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))) {
                    if let Some(to) = win::link_target(&f.to_string_lossy()).0.map(PathBuf::from).filter(|t| t.is_file()) {
                        *f = to;
                    }
                }
                if v.iter().any(|p| p.is_dir()) {
                    return self.say("Pick files, without folders", true);
                }
                if let Some(bad) = v.iter().find(|p| !p.exists()).cloned() {
                    if create && bad.parent().is_some_and(Path::is_dir) {
                        self.p().pending = v;
                        return self.question(format!("{} doesn't exist. Create it", short(&bad)));
                    }
                    if must || !bad.parent().is_some_and(Path::is_dir) {
                        return self.say(format!("Can't find {}", short(&bad)), true);
                    }
                }
            }
            Kind::Save => {
                let Some(f) = v.pop() else { return };
                let name = short(&f);
                if let Some(why) = model::bad_name(&name) {
                    return self.say(why, true);
                }
                let f = f.with_file_name(self.p().with_ending(&name));
                if !f.parent().is_some_and(Path::is_dir) {
                    return self.say("That folder doesn't exist", true);
                }
                if f.is_dir() {
                    return self.say(format!("{} is a folder", short(&f)), true);
                }
                v = vec![f];
                if replace && v[0].exists() {
                    let what = format!("Replace {}", short(&v[0]));
                    self.p().pending = v;
                    return self.question(what);
                }
            }
        }
        self.answer_with(v);
    }

    fn question(&mut self, what: String) {
        self.open_menu(self.menu_at, vec![("\u{E74E}", what, "", Cmd::Pick(Act::Sure)), ("\u{E711}", "No".into(), "Esc", Cmd::Pick(Act::No))]);
    }

    fn answer_with(&mut self, v: Vec<PathBuf>) {
        // An answer that can't be written on a line of text would be a wrong one.
        if v.iter().any(|p| p.to_str().is_none_or(|s| s.contains(['\n', '\r']))) {
            return self.say("This name has characters that can't be passed on", true);
        }
        let dir = v.first().and_then(|f| if self.p().kind == Kind::Folder { Some(f.as_path()) } else { f.parent() }).map(|d| d.to_string_lossy().into_owned());
        if let Some(d) = dir.filter(|_| !v.is_empty()) {
            let mut j = remembered();
            j.set(&[self.p().app.as_str()], d.into());
            let _ = theme::write(&memory(), &j.pretty());
        }
        self.p().result = v;
        self.run(Cmd::Close);
    }

    /// The line with the name, the kinds of files and the buttons.
    pub fn draw_pick(&self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>, t: &Theme, r: Rect) {
        let Some(p) = &self.pick else { return };
        let s = self.scale;
        let px = |n: f32| (n * s).round() as i32;
        let (font, small) = (t.font_size * s, (t.radius * 0.5).min(8.0) * s);
        let mut right = r.r;
        let accept = match p.kind {
            _ if !p.button.is_empty() => p.button.as_str(),
            Kind::Open => "Open",
            Kind::Save => "Save",
            Kind::Folder => "Select folder",
        };
        for (name, act, main) in [("Cancel", Act::Cancel, false), (accept, Act::Accept, true)] {
            let w = (c.measure(&t.font, font, name) + px(30.0)).max(px(84.0));
            let b = Rect { l: right - w, r: right, ..r };
            let h = Hit::Do(Cmd::Pick(act));
            let (color, a) = if main { (t.accent, if self.hover.as_ref() == Some(&h) { 0.4 } else { 0.25 }) } else if self.hover.as_ref() == Some(&h) { t.hover() } else { t.field() };
            c.fill(b, small, color, a);
            c.stroke(b, small, s.max(1.0), if main { t.accent } else { t.line() });
            c.text(b, Align::Center, &t.font, font, t.fg, name);
            hits.push((b, h));
            right = b.l - px(6.0);
        }
        if p.kind != Kind::Folder && let Some(k) = p.types.get(p.kind_at) {
            let w = px(210.0).min(r.w() / 4);
            let b = Rect { l: right - w, r: right, ..r };
            let h = Hit::Do(Cmd::Pick(Act::Types));
            let (color, a) = if self.hover.as_ref() == Some(&h) { t.hover() } else { t.field() };
            c.fill(b, small, color, a);
            c.stroke(b, small, s.max(1.0), t.line());
            let arrow = Rect { l: b.r - b.h(), ..b };
            c.text(Rect { l: b.l + px(8.0), r: arrow.l, ..b }, Align::Left, &t.font, font, t.fg, &k.0);
            c.text(arrow, Align::Center, GLYPHS, font * 0.7, t.quiet(), "\u{E70D}");
            hits.push((b, h));
            right = b.l - px(6.0);
        }
        let label = if !p.label.is_empty() { p.label.trim_end_matches(':') } else if p.kind == Kind::Folder { "folder" } else { "name" };
        let lw = c.measure(&t.font, font, label) + px(14.0);
        c.text(Rect { r: r.l + lw, ..r }, Align::Left, &t.font, font, t.quiet(), label);
        let b = Rect { l: r.l + lw, r: right, ..r };
        let (color, a) = t.field();
        c.fill(b, small, color, a);
        let on = p.focused && self.typing.is_none();
        c.stroke(b, small, s.max(1.0), if on { t.accent } else { t.line() });
        let inner = Rect { l: b.l + px(6.0), r: b.r - px(6.0), ..b };
        if p.name.text.is_empty() && !on {
            let hint = if p.kind == Kind::Folder { "this folder" } else { "" };
            c.text(inner, Align::Left, &t.font, font, t.quiet(), hint);
        } else {
            field(c, inner, &p.name, t, font, on);
        }
        hits.push((b, Hit::NameBox));
    }

    /// What the program wants, for the bottom line.
    pub fn pick_title(&self) -> Option<&str> {
        self.pick.as_ref().map(|p| match p.kind {
            _ if !p.title.is_empty() => p.title.as_str(),
            Kind::Open if p.multi => "Pick one or more files",
            Kind::Open => "Pick a file",
            Kind::Save => "Save as",
            Kind::Folder => "Pick a folder",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(fits("a.JPG", "*.png;*.jpg") && !fits("a.jpg.txt", "*.jpg") && fits("README", "*.*") && fits("x", "") && fits("log1.txt", "log?.*"));
        assert_eq!((ending("*.*"), ending("*.tar.gz; *.zip"), ending("*")), (None, Some("tar.gz"), None));
    }

    #[test]
    fn typed_names() {
        assert_eq!(names(" \"a b.txt\" \"c.txt\" "), ["a b.txt", "c.txt"]);
        assert_eq!(names("\"a b.txt\""), ["a b.txt"]);
        assert!(names(" \"\" ").is_empty());
        assert_eq!(full(Path::new("D:\\x"), "C:"), Path::new("C:\\"));
        assert_eq!(full(Path::new("D:\\x"), "y/z.txt"), Path::new("D:\\x\\y\\z.txt"));
    }

    #[test]
    fn endings_follow_the_kind() {
        let mut p = Pick::read("kind save\next txt\ntype *.txt|Text\ntype *.jpg;*.jpeg|Picture\ntype *.*|All\nname C:\\Windows\\notes.txt\n");
        assert_eq!((p.folder.as_deref(), p.name.text.as_str(), p.name.caret), (Some(Path::new("C:\\Windows")), "notes.txt", 5));
        assert_eq!((p.with_ending("a"), p.with_ending("a.TXT"), p.with_ending("v1.2")), ("a.txt".into(), "a.TXT".into(), "v1.2.txt".into()));
        p.choose_type(1);
        assert_eq!((p.name.text.as_str(), p.with_ending("b.jpeg"), p.with_ending("b")), ("notes.jpg", "b.jpeg".into(), "b.jpg".into()));
        // Without an ending from the program it adds its own.
        assert_eq!(Pick::read("kind save\ntype *.txt|Text").with_ending("a"), "a");
    }
}
