//! The sidebar: bookmarks in groups, and the drives below them.

use super::{App, Cmd, Hit, Typing, bin, dialogs, draw::field, folders, marks, marks::Group, model};
use kit::{
    gfx::{Align, Canvas, GLYPHS},
    win::*,
};
use std::path::{Path, PathBuf};
use theme::Theme;

const OPEN: &str = "\u{E70D}";
const FOLDED: &str = "\u{E76C}";

impl App {
    pub fn row_height(&self) -> f32 {
        self.live.theme.font_size * self.scale * 2.1
    }

    /// Symbol, name and path of a bookmark.
    /// None if Windows doesn't know the place.
    pub fn mark(&self, key: &str) -> Option<(&'static str, String, Option<PathBuf>)> {
        if let Some((name, glyph, path)) = self.places.iter().find(|p| p.0 == key) {
            return Some((glyph, (*name).to_owned(), Some(path.clone())));
        }
        let p = PathBuf::from(key);
        p.is_absolute().then(|| ("\u{E8B7}", p.file_name().map_or_else(|| key.to_owned(), |n| n.to_string_lossy().into_owned()), Some(p.clone())))
    }

    pub fn key_of(&self, p: &Path) -> String {
        self.places.iter().find(|x| x.2 == p).map_or_else(|| p.to_string_lossy().into_owned(), |x| x.0.to_owned())
    }

    fn aside_path(&self) -> Option<PathBuf> {
        self.mark(&self.aside)?.2
    }

    /// Home and the Recycle Bin have their own buttons and need no bookmark.
    fn fixed(&mut self) -> bool {
        let yes = marks::FIXED.contains(&self.aside.as_str());
        if yes {
            self.say("That is always at the bottom of the sidebar", false);
        }
        yes
    }

    fn put_aside(&mut self, group: usize) {
        if self.fixed() {
            return;
        }
        let key = self.aside.clone();
        marks::put(&mut self.set.groups, &key, group, usize::MAX);
        if let Some(g) = self.set.groups.get_mut(group) {
            g.folded = false;
        }
        self.set.save();
    }

    /// Asks which group the folder in `aside` belongs to. With only one there
    /// is nothing to ask.
    pub fn choose_group(&mut self) {
        if self.fixed() {
            return;
        }
        let now = marks::find(&self.set.groups, &self.aside).map(|f| f.0);
        if now.is_none() && self.set.groups.len() == 1 {
            return self.put_aside(0);
        }
        let mut m: Vec<_> = self.set.groups.iter().enumerate().map(|(i, g)| (if now == Some(i) { "\u{E73E}" } else { "\u{E8B7}" }, g.name.clone(), "", Cmd::PutIn(i))).collect();
        m.push(("\u{E710}", "New group".into(), "", Cmd::PutNew));
        self.open_menu(self.menu_at, m);
    }

    fn name_group(&mut self, i: usize) {
        if let Some(g) = self.set.groups.get(i) {
            self.typing = Some((Typing::Group(i), model::Field::new(&g.name)));
        }
    }

    /// Commands about the sidebar. False if it's none of them.
    pub fn run_side(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::AsideTab => self.aside_path().into_iter().for_each(|p| self.add_tab(p)),
            Cmd::AsideSpace => {
                if let Some(p) = self.aside_path() {
                    self.go(p);
                    self.map_here();
                }
            }
            Cmd::AsideMove => self.choose_group(),
            Cmd::AsideRemove => {
                if let Some((g, i)) = marks::find(&self.set.groups, &self.aside) {
                    self.set.groups[g].items.remove(i);
                    self.set.save();
                }
            }
            Cmd::PutIn(g) => self.put_aside(g),
            Cmd::PutNew | Cmd::GroupNew => {
                self.set.groups.push(Group::new("New group"));
                let i = self.set.groups.len() - 1;
                if c == Cmd::PutNew {
                    self.put_aside(i);
                }
                self.set.save();
                self.name_group(i);
            }
            Cmd::PinHere(g) => {
                self.aside = self.key_of(&self.tabs[self.tab].path);
                self.put_aside(g);
            }
            Cmd::GroupRename(g) => self.name_group(g),
            Cmd::GroupRemove(g) => {
                marks::dissolve(&mut self.set.groups, g);
                self.set.save();
            }
            _ => return false,
        }
        true
    }

    pub fn side_context(&mut self, h: Hit, at: Point) {
        let mut m: Vec<(&'static str, String, &'static str, Cmd)> = vec![];
        let mut add = |g, l: &str, c| m.push((g, l.to_owned(), "", c));
        let key = match &h {
            Hit::Mark(g, i) => self.set.groups[*g].items.get(*i).cloned(),
            Hit::Go(p) => Some(self.key_of(p)),
            _ => None,
        };
        if let Some(key) = key {
            let marked = marks::find(&self.set.groups, &key).is_some();
            self.aside = key;
            add("\u{E710}", "Open in a new tab", Cmd::AsideTab);
            if self.aside == bin::PLACE {
                add("\u{E74D}", "Empty the Recycle Bin", Cmd::Empty);
                add("\u{E712}", "Open it in Explorer", Cmd::Bin);
            } else {
                add("\u{EB05}", "Show what takes up space", Cmd::AsideSpace);
            }
            if !marks::FIXED.contains(&self.aside.as_str()) {
                add("\u{E8DE}", if marked { "Move to a group" } else { "Add to the sidebar" }, Cmd::AsideMove);
            }
            if marked {
                add("\u{E77A}", "Remove from the sidebar", Cmd::AsideRemove);
            }
        } else {
            if let Hit::Group(g) = h {
                add("\u{E718}", "Add this folder", Cmd::PinHere(g));
                add("\u{E8AC}", "Rename the group", Cmd::GroupRename(g));
                if self.set.groups.len() > 1 {
                    add("\u{E77A}", "Remove the group, keep its bookmarks", Cmd::GroupRemove(g));
                }
            }
            add("\u{E8F4}", "New group", Cmd::GroupNew);
            if h == Hit::Side {
                let on = folders::on();
                add("\u{E838}", if on { "Give folders back to Windows" } else { "Open folders from Windows here" }, Cmd::Folders(!on));
                let on = dialogs::on();
                add("\u{E8E5}", if on { "Open and save with Windows' window" } else { "Open and save in programs with Satchel" }, Cmd::Dialogs(!on));
                m.extend(self.update_items());
            }
        }
        self.open_menu(at, m);
    }

    /// Folders dropped on a group's title.
    pub fn bookmark(&mut self, files: Vec<PathBuf>, group: usize) {
        let v: Vec<PathBuf> = files.into_iter().filter(|p| p.is_dir()).collect();
        if v.is_empty() {
            return self.say("Only folders can be bookmarks", true);
        }
        for p in v {
            self.aside = self.key_of(&p);
            self.put_aside(group);
        }
    }

    /// A click on a bookmark or a group's title.
    pub fn open_side(&mut self, h: Hit) {
        match h {
            Hit::Mark(g, i) => {
                if let Some((_, _, Some(p))) = self.set.groups[g].items.get(i).and_then(|k| self.mark(k)) {
                    self.go(p);
                }
            }
            Hit::Group(g) => {
                self.set.groups[g].folded = !self.set.groups[g].folded;
                self.set.save();
            }
            _ => {}
        }
    }

    /// Lets go of a dragged bookmark or group.
    pub fn put_down(&mut self, h: Hit) {
        let Some((g, at, _)) = self.landing(&h, &self.hits) else { return };
        match h {
            Hit::Mark(from, i) => {
                let Some(key) = self.set.groups[from].items.get(i).cloned() else { return };
                marks::put(&mut self.set.groups, &key, g, at);
            }
            Hit::Group(from) => marks::shift(&mut self.set.groups, from, g),
            _ => return,
        }
        self.set.save();
    }

    /// Where something dragged would go: the group, the place in it, and what
    /// to mark on the screen.
    fn landing(&self, held: &Hit, hits: &[(Rect, Hit)]) -> Option<(usize, usize, Rect)> {
        let (x, y) = (self.mouse.x, self.mouse.y);
        if !self.side.has(x, y) {
            return None;
        }
        let line = |r: &Rect, y: i32| Rect { t: y - 1, b: y + 1, ..*r };
        let rows = hits.iter().filter(|h| matches!(h.1, Hit::Mark(..) | Hit::Group(_)));
        if let Hit::Group(_) = held {
            // Groups go between groups.
            let mut spans: Vec<(usize, Rect)> = vec![];
            for (r, h) in rows {
                match (h, spans.last_mut()) {
                    (Hit::Mark(g, _), Some(s)) if s.0 == *g => s.1.b = r.b,
                    (Hit::Mark(g, _) | Hit::Group(g), _) => spans.push((*g, *r)),
                    _ => {}
                }
            }
            let last = *spans.last()?;
            return Some(spans.iter().find(|s| y < (s.1.t + s.1.b) / 2).map_or((last.0 + 1, 0, line(&last.1, last.1.b)), |s| (s.0, 0, line(&s.1, s.1.t))));
        }
        let mut end = None;
        for (r, h) in rows {
            let over = y >= r.t && y < r.b;
            let spot = match h {
                Hit::Mark(g, i) if over && y < (r.t + r.b) / 2 => (*g, *i, line(r, r.t)),
                Hit::Mark(g, i) => (*g, i + 1, line(r, r.b)),
                Hit::Group(g) if self.set.groups[*g].folded => (*g, usize::MAX, *r),
                Hit::Group(g) => (*g, 0, line(r, r.b)),
                _ => continue,
            };
            if over {
                return Some(spot);
            }
            // Between or below the rows it's the one above that counts.
            if r.b <= y {
                end = Some(spot);
            }
        }
        end
    }

    pub fn draw_side(&mut self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>, t: &Theme, side: Rect, inner: Rect) {
        let s = self.scale;
        let px = |n: f32| (n * s).round() as i32;
        let (font, glyph, small) = (t.font_size * s, (t.font_size + 1.0) * s, (t.radius * 0.5).min(8.0) * s);
        let row = self.row_height() as i32;
        let (picked, over) = (t.picked(), t.hover());
        let hover = self.hover.clone().filter(|_| self.grab.is_none());
        let hot = |h: &Hit| hover.as_ref() == Some(h);
        let here = self.tabs[self.tab].path.clone();
        let home = theme::home();
        let between = px(6.0);

        // Home and the Recycle Bin are always in reach, below everything.
        let tall = row + px(4.0);
        let dock = Rect { t: inner.b - tall, ..inner };
        let inner = Rect { b: dock.t - between, ..inner };

        // The drives come above that. In a low window everything scrolls.
        let shown: Vec<Vec<_>> = self.set.groups.iter().map(|g| if g.folded { vec![] } else { g.items.iter().enumerate().filter_map(|(i, k)| Some((i, self.mark(k)?))).collect() }).collect();
        let marks_h = shown.iter().map(|g| row * (1 + g.len() as i32) + between).sum::<i32>() + row;
        let drive_h = row + px(16.0);
        let drives_h = row + between * 2 + if self.set.drives_folded { 0 } else { drive_h * self.drives.len() as i32 };
        let pinned = inner.h() - drives_h >= marks_h.min(row * 5);
        let top = if pinned { Rect { b: inner.b - drives_h, ..inner } } else { inner };
        self.side = side;
        self.side_most = (marks_h + if pinned { 0 } else { drives_h } - top.h()).max(0) as f32;
        self.side_scroll = self.side_scroll.clamp(0.0, self.side_most);
        hits.push((side, Hit::Side));
        c.fill(Rect::new(dock.l, dock.t - between / 2, dock.w(), 1), 0.0, t.line(), 1.0);
        let trash = PathBuf::from(bin::PLACE);
        for (l, symbol, path, full) in [(dock.l, "\u{E80F}", &home, true), (dock.r - tall * 5 / 4, "\u{E74D}", &trash, self.bin.0 > 0)] {
            let r = Rect::new(l, dock.t, tall * 5 / 4, tall);
            let hit = Hit::Go(path.clone());
            let on = here == *path;
            if on || hot(&hit) {
                let (color, a) = if on { picked } else { over };
                c.fill(r, small, color, a);
            }
            // An empty bin is grey.
            c.text(r, Align::Center, GLYPHS, glyph * 1.2, if full { t.accent } else { t.quiet() }, symbol);
            hits.push((r, hit));
        }
        if self.update_label().is_some() {
            let r = Rect::new((dock.l + dock.r) / 2 - tall * 5 / 8, dock.t, tall * 5 / 4, tall);
            let hit = Hit::Do(Cmd::Update);
            let (color, a) = if hot(&hit) { over } else { picked };
            c.fill(r, small, color, a);
            c.text(r, Align::Center, GLYPHS, glyph * 1.2, t.accent, "\u{E896}");
            hits.push((r, hit));
        }
        let from = hits.len();

        let title = |c: &Canvas, r: Rect, name: Option<&str>, folded: bool, on: bool| {
            if on {
                c.fill(r, small, over.0, over.1);
            }
            c.text(Rect { r: r.l + row, ..r }, Align::Center, GLYPHS, font * 0.65, t.quiet(), if folded { FOLDED } else { OPEN });
            if let Some(name) = name {
                c.text(Rect { l: r.l + row + px(4.0), ..r }, Align::Left, &t.font, font * 0.92, t.quiet(), name);
            }
        };

        // ---- bookmarks ----
        c.clip(Some(top));
        let mut y = top.t - self.side_scroll as i32;
        for (g, items) in shown.iter().enumerate() {
            let group = &self.set.groups[g];
            let r = Rect::new(inner.l, y, inner.w(), row);
            let (hit, plus) = (Hit::Group(g), Hit::Do(Cmd::PinHere(g)));
            let on = hot(&hit) || hot(&plus);
            let named = match &self.typing {
                Some((Typing::Group(i), f)) if *i == g => Some(f),
                _ => None,
            };
            let button = Rect { l: r.r - row, ..r };
            let room = Rect { r: if on { button.l } else { r.r }, ..r };
            title(c, r, None, group.folded, on);
            match named {
                Some(f) => {
                    let fr = Rect { l: r.l + row, t: r.t + px(2.0), r: r.r, b: r.b - px(2.0) };
                    c.fill(fr, small, t.bg, 1.0);
                    c.stroke(fr, small, s.max(1.0), t.accent);
                    field(c, Rect { l: fr.l + px(3.0), r: fr.r - px(3.0), ..fr }, f, t, font, true);
                    c.clip(Some(top));
                    // Clicks in the field don't fold the group.
                    hits.push((r, Hit::PathBar));
                }
                None => {
                    c.text(Rect { l: r.l + row + px(4.0), ..room }, Align::Left, &t.font, font * 0.92, t.quiet(), &group.name);
                    hits.push((r, hit));
                    if on {
                        c.text(button, Align::Center, GLYPHS, font * 0.85, if hot(&plus) { t.accent } else { t.quiet() }, "\u{E710}");
                        hits.push((button, plus));
                    }
                }
            }
            y += row;
            for (i, (symbol, name, path)) in items {
                let r = Rect::new(inner.l, y, inner.w(), row);
                let hit = Hit::Mark(g, *i);
                let on = path.as_ref() == Some(&here);
                if on || hot(&hit) {
                    let (color, a) = if on { picked } else { over };
                    c.fill(r, small, color, a);
                }
                c.text(Rect::new(r.l, r.t, row, row), Align::Center, GLYPHS, glyph, t.accent, symbol);
                c.text(Rect { l: r.l + row + px(4.0), ..r }, Align::Left, &t.font, font, t.fg, name);
                hits.push((r, hit));
                y += row;
            }
            y += between;
        }
        let r = Rect::new(inner.l, y, inner.w(), row);
        let hit = Hit::Do(Cmd::GroupNew);
        let color = if hot(&hit) { t.accent } else { t.quiet() };
        if hot(&hit) {
            c.fill(r, small, over.0, over.1);
        }
        c.text(Rect { r: r.l + row, ..r }, Align::Center, GLYPHS, font * 0.8, color, "\u{E710}");
        c.text(Rect { l: r.l + row + px(4.0), ..r }, Align::Left, &t.font, font * 0.92, color, "new group");
        hits.push((r, hit));
        y += row;
        if self.side_most > 0.0 {
            let (view, total) = (top.h() as f32, top.h() as f32 + self.side_most);
            let slim = Rect::new(side.r - px(5.0), top.t + (view * self.side_scroll / total) as i32, px(3.0), (view * view / total) as i32);
            c.clip(None);
            c.fill(slim, slim.w() as f32 / 2.0, t.fg, 0.3);
        }
        // Only the visible part can be clicked.
        let visible = |hits: &mut Vec<(Rect, Hit)>, from: usize, area: Rect| hits[from..].iter_mut().for_each(|(r, _)| (r.t, r.b) = (r.t.max(area.t), r.b.min(area.b)));
        visible(hits, from, top);

        // ---- drives ----
        let from = hits.len();
        let area = if pinned { Rect { t: top.b, ..inner } } else { inner };
        c.clip(Some(area));
        y = if pinned { top.b } else { y } + between;
        c.fill(Rect::new(inner.l, y, inner.w(), 1), 0.0, t.line(), 1.0);
        y += between;
        let r = Rect::new(inner.l, y, inner.w(), row);
        title(c, r, Some("Drives"), self.set.drives_folded, hot(&Hit::Drives));
        hits.push((r, Hit::Drives));
        y += row;
        for d in self.drives.iter().filter(|_| !self.set.drives_folded) {
            let r = Rect::new(inner.l, y, inner.w(), drive_h - px(4.0));
            let hit = Hit::Go(d.root.clone());
            let on = here.starts_with(&d.root) && !home.starts_with(&here) && !here.starts_with(&home);
            if on || hot(&hit) {
                let (color, a) = if on { picked } else { over };
                c.fill(r, small, color, a);
            }
            c.text(Rect::new(r.l, r.t, row, row), Align::Center, GLYPHS, glyph, t.accent, "\u{EDA2}");
            c.text(Rect { l: r.l + row + px(4.0), b: r.t + row, ..r }, Align::Left, &t.font, font, t.fg, &d.name);
            let bar = Rect::new(r.l + row + px(6.0), r.t + row, r.w() - row - px(14.0), px(4.0));
            let part = if d.total > 0 { 1.0 - d.free as f64 / d.total as f64 } else { 0.0 };
            c.fill(bar, px(2.0) as f32, t.line(), 1.0);
            c.fill(Rect { r: bar.l + (bar.w() as f64 * part) as i32, ..bar }, px(2.0) as f32, if part > 0.9 { t.ansi[1] } else { t.accent3 }, 1.0);
            hits.push((r, hit));
            y += drive_h;
        }
        visible(hits, from, area);
        c.clip(None);

        // ---- what is being dragged ----
        if let Some((_, h, true)) = &self.grab {
            if let Some((_, _, r)) = self.landing(h, hits) {
                if r.h() > 4 { c.stroke(r, small, s.max(1.0), t.accent) } else { c.fill(r, 1.0, t.accent, 1.0) }
            }
            let name = match h {
                Hit::Mark(g, i) => self.set.groups[*g].items.get(*i).and_then(|k| self.mark(k)).map(|m| m.1),
                Hit::Group(g) => self.set.groups.get(*g).map(|g| g.name.clone()),
                _ => None,
            }
            .unwrap_or_default();
            let r = Rect::new(self.mouse.x + px(12.0), self.mouse.y - row / 2, c.measure(&t.font, font, &name) + px(16.0), row);
            c.fill(r, small, t.raised(), 0.95);
            c.stroke(r, small, s.max(1.0), t.accent);
            c.text(Rect { l: r.l + px(6.0), ..r }, Align::Left, &t.font, font, t.fg, &name);
        }
    }
}
