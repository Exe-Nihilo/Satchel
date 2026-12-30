//! Draws the window and remembers what is where.

use super::{App, bin, Cmd, Hit, SOLID, STRIP, Typing, model, model::Field, model::Sort};
use kit::{
    fileops,
    gfx::{Align, Canvas, GLYPHS, panel, window_buttons},
    win::*,
};
use theme::{Blur, Rgb, Theme};

/// A text field with its caret and marked part. Long text scrolls.
pub fn field(c: &mut Canvas, r: Rect, f: &Field, t: &Theme, size: f32, focused: bool) {
    // Measured with a full stop because trailing spaces count as nothing.
    let width = |c: &Canvas, n: usize| if n == 0 { 0 } else { c.measure(&t.font, size, &(f.part(0..n) + ".")) - c.measure(&t.font, size, ".") };
    let caret = width(c, f.caret);
    let shift = (caret - r.w() + size as i32).max(0);
    c.clip(Some(r));
    if focused && f.caret != f.anchor {
        let (a, b) = (width(c, f.range().start), width(c, f.range().end));
        let pad = r.h() / 6;
        c.fill(Rect { l: r.l + a - shift, t: r.t + pad, r: r.l + b - shift, b: r.b - pad }, 0.0, t.bg.mix(t.selection, 0.45), 1.0);
    }
    // GDI+ adds a little space before text; the caret has to allow for it.
    let lead = (size / 6.0) as i32;
    c.text(Rect { l: r.l - shift, r: r.l + shift.max(0) + 4000, ..r }, Align::Left, &t.font, size, t.fg, &f.text);
    if focused {
        c.fill(Rect::new(r.l + caret - shift + lead, r.t + r.h() / 5, (size / 8.0).max(1.0) as i32, r.h() * 3 / 5), 0.0, t.cursor, 1.0);
    }
    c.clip(None);
}

fn date(v: u64, today: &SystemTime) -> String {
    let d = fileops::local_time(v);
    if (d.year, d.month, d.day) == (today.year, today.month, today.day) {
        format!("today {:02}:{:02}", d.hour, d.minute)
    } else {
        format!("{}-{:02}-{:02} {:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute)
    }
}

impl App {
    pub fn draw(&mut self) {
        self.dirty = false;
        let mut all = Rect::default();
        // SAFETY: fills in one Rect.
        unsafe { GetClientRect(self.w, &mut all) };
        if all.w() < 50 || all.h() < 50 {
            return;
        }
        if (self.canvas.w, self.canvas.h) != (all.w(), all.h()) {
            self.canvas = Canvas::new(all.w(), all.h());
        }
        let t = self.live.theme.seen(self.active);
        let s = self.scale;
        let px = |n: f32| (n * s).round() as i32;
        let (font, glyph) = (t.font_size * s, (t.font_size + 1.0) * s);
        let (radius, small) = (t.radius * s, (t.radius * 0.5).min(8.0) * s);
        let gap = px(t.gap).max(px(2.0));
        let mut hits: Vec<(Rect, Hit)> = vec![];
        let hover = self.hover.clone();
        let mut c = std::mem::replace(&mut self.canvas, Canvas::new(1, 1));
        c.clear();
        c.fill(all, 0.0, t.bg, t.window());
        // SAFETY: a plain query.
        let whole = unsafe { IsZoomed(self.w) } != 0;
        let glass = t.blur == Blur::Glass;
        let (picked, over) = (t.picked(), t.hover());
        // A place to type in, outlined while it's used.
        let typed = |c: &Canvas, r: Rect, on: bool| {
            let (color, a) = t.field();
            c.fill(r, small, color, a);
            if on || !glass {
                c.stroke(r, small, s.max(1.0), if on { t.accent } else { t.line() });
            }
        };

        // ---- top strip ----
        let bar = (font * 2.4) as i32;
        let top = gap;
        STRIP.set(top + bar + gap / 2);
        let button = |c: &Canvas, hits: &mut Vec<(Rect, Hit)>, r: Rect, g: &str, cmd: Cmd, on: bool, color: Rgb| {
            let h = Hit::Do(cmd);
            let hot = hover.as_ref() == Some(&h) && on;
            // Deleting is red only while the mouse is on it.
            let red = hot && matches!(cmd, Cmd::Recycle);
            if hot {
                c.fill(r.shrink(px(2.0)), small, if red { t.ansi[1] } else { over.0 }, if red { 0.16 } else { over.1 });
            }
            c.text(r, Align::Center, GLYPHS, glyph, if red { t.ansi[1] } else if on { color } else { t.line() }, g);
            hits.push((r, h));
        };
        let tab = self.tab;
        let mut x = gap;
        for (g, cmd, on) in [("\u{E72B}", Cmd::Back, !self.tabs[tab].back.is_empty()), ("\u{E72A}", Cmd::Forward, !self.tabs[tab].forward.is_empty()), ("\u{E74A}", Cmd::Up, self.tabs[tab].above().is_some())] {
            button(&c, &mut hits, Rect::new(x, top, bar, bar), g, cmd, on, t.accent);
            x += bar;
        }
        let ends = [Cmd::Close, Cmd::Maximise, Cmd::Minimise];
        let hot = ends.iter().position(|e| hover == Some(Hit::Do(*e)));
        let places = window_buttons(&c, &t, s, Rect { b: STRIP.get(), ..all }, top + bar / 2, whole, hot);
        let mut right = places[2].l;
        hits.extend(places.into_iter().zip(ends.map(Hit::Do)));
        right -= bar + px(6.0);
        button(&c, &mut hits, Rect::new(right, top, bar, bar), if self.set.grid { "\u{E8FD}" } else { "\u{E80A}" }, Cmd::View, true, t.accent);
        right -= bar;
        let mapped = self.tabs[tab].map().is_some();
        button(&c, &mut hits, Rect::new(right, top, bar, bar), "\u{EB05}", Cmd::Space, true, if mapped { t.accent } else { t.quiet() });

        // Search box.
        let f = self.tabs[tab].filter.clone();
        let deep = self.tabs[tab].deep;
        let sw = px(260.0).min(all.w() / 4);
        let sr = Rect::new(right - sw - px(6.0), top, sw, bar);
        let using = !f.text.is_empty() || deep;
        typed(&c, sr, using);
        c.text(Rect::new(sr.l, sr.t, bar, bar), Align::Center, GLYPHS, glyph, if using { t.accent } else { t.quiet() }, "\u{E721}");
        hits.push((sr, Hit::SearchBox));
        let sub = Rect::new(sr.r - bar, sr.t, bar, bar);
        button(&c, &mut hits, sub, "\u{E8B7}", Cmd::Deep, true, if deep { t.accent } else { t.quiet() });
        let room = Rect { l: sr.l + bar, r: sub.l, ..sr };
        if f.text.is_empty() {
            c.text(room, Align::Left, &t.font, font, t.quiet(), if deep { "search subfolders" } else { "type to filter" });
        } else {
            field(&mut c, room, &f, &t, font, self.typing.is_none());
        }

        // Path bar.
        let pr = Rect { l: x + px(6.0), t: top, r: sr.l - px(6.0), b: top + bar };
        let editing = matches!(self.typing, Some((Typing::Path, _)));
        typed(&c, pr, editing);
        hits.push((pr, Hit::PathBar));
        if let Some((Typing::Path, f)) = &self.typing {
            field(&mut c, Rect { l: pr.l + px(8.0), r: pr.r - px(8.0), ..pr }, f, &t, font, true);
        } else {
            let parts = model::crumbs(&self.tabs[tab].path);
            let widths: Vec<i32> = parts.iter().map(|p| c.measure(&t.font, font, &p.0) + px(8.0)).collect();
            let sep = px(14.0);
            // The end of a long path matters most, so the start is dropped.
            let mut from = parts.len().saturating_sub(1);
            let mut used = widths.last().copied().unwrap_or(0);
            while from > 0 && used + widths[from - 1] + sep < pr.w() - px(30.0) {
                from -= 1;
                used += widths[from] + sep;
            }
            let mut x = pr.l + px(6.0);
            for (i, (name, path)) in parts.iter().enumerate().skip(from) {
                if i > from || from > 0 {
                    c.text(Rect::new(x, pr.t, sep, bar), Align::Center, GLYPHS, font * 0.65, t.quiet(), "\u{E76C}");
                    x += sep;
                }
                let r = Rect::new(x, pr.t, widths[i].min(pr.r - x), bar);
                let h = Hit::Go(path.clone());
                let last = i + 1 == parts.len();
                if hover.as_ref() == Some(&h) {
                    c.fill(Rect { t: r.t + px(4.0), b: r.b - px(4.0), ..r }, small, over.0, over.1);
                }
                c.text(r, Align::Left, &t.font, font, if last { t.fg } else { t.quiet() }, name);
                hits.push((r, h));
                x += widths[i];
            }
        }
        SOLID.set(hits.iter().map(|h| h.0).collect());
        let mut y = top + bar + gap;

        // ---- tabs ----
        if self.tabs.len() > 1 {
            let n = self.tabs.len() as i32;
            let tw = ((all.w() - gap * 2 - bar) / n).min(px(220.0));
            for (i, tb) in self.tabs.iter().enumerate() {
                let r = Rect::new(gap + i as i32 * tw, y, tw - px(4.0), bar);
                let on = i == tab;
                if on || matches!(&hover, Some(Hit::Tab(h) | Hit::CloseTab(h)) if *h == i) {
                    let (color, a) = if on { picked } else { over };
                    c.fill(r, small, color, a);
                }
                if on {
                    c.fill(Rect::new(r.l, r.b - px(2.0), r.w(), px(2.0)), 0.0, t.accent2, 1.0);
                }
                let name = tb.path.file_name().map_or_else(|| tb.path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
                let x = Rect::new(r.r - bar, r.t, bar, bar);
                c.text(Rect { l: r.l + px(8.0), r: x.l, ..r }, Align::Left, &t.font, font, if on { t.fg } else { t.quiet() }, &name);
                hits.push((r, Hit::Tab(i)));
                c.text(x, Align::Center, GLYPHS, font * 0.7, if hover == Some(Hit::CloseTab(i)) { t.ansi[1] } else { t.quiet() }, "\u{E8BB}");
                hits.push((x, Hit::CloseTab(i)));
            }
            button(&c, &mut hits, Rect::new(gap + n * tw, y, bar, bar), "\u{E710}", Cmd::NewTab, true, t.quiet());
            y += bar + gap / 2;
        }

        // ---- sidebar ----
        let foot = (font * 2.0) as i32;
        let tile = |c: &mut Canvas, r: Rect, on: bool| {
            c.fill(r, radius, t.bg, t.pane());
            if !glass {
                c.stroke(r, radius, t.border * s, if on { t.accent } else { t.line() });
            } else if t.border > 0.0 {
                c.lit(r, radius, s, t.line());
            }
        };
        let side = Rect { l: gap, t: y, r: gap + px(210.0), b: all.b - foot - gap / 2 - if self.pick.is_some() { bar + gap } else { 0 } };
        let inner = side.shrink(px(6.0) + (radius * 0.3) as i32);
        let wide = all.w() > px(700.0);
        let row = (font * 2.1) as i32;
        if wide {
            tile(&mut c, side, false);
            self.draw_side(&mut c, &mut hits, &t, side, inner);
        } else {
            self.side = Rect::default();
        }

        // ---- files ----
        let main = Rect { l: if wide { side.r + gap } else { gap }, t: side.t, r: all.r - gap, b: side.b };
        tile(&mut c, main, self.active);
        let mut body = main.shrink(px(6.0) + (radius * 0.3) as i32);
        let grid = self.set.grid;
        let (size_w, date_w, kind_w) = (px(90.0), c.measure(&t.font, font, "2026-12-29 13:58") + px(20.0), px(90.0));
        let roomy = body.w() > px(560.0);
        // In the Recycle Bin there is a line of buttons, and the place a thing
        // came from instead of its kind.
        let trash = self.tabs[tab].bin();
        let kind_w = if trash { body.w() * 2 / 5 } else { kind_w };
        if trash {
            let some = !self.tabs[tab].picked.set.is_empty();
            let mut x = body.l;
            for (g, name, cmd, on) in [("\u{E7A7}", "Restore", Cmd::Restore, some), ("\u{E74D}", "Delete for good", Cmd::Erase, some), ("\u{E894}", "Empty the bin", Cmd::Empty, self.bin.0 > 0)] {
                let r = Rect::new(x, body.t, row + c.measure(&t.font, font, name) + px(12.0), row);
                let h = Hit::Do(cmd);
                let hot = on && hover.as_ref() == Some(&h);
                let red = hot && cmd != Cmd::Restore;
                if hot {
                    c.fill(r, small, if red { t.ansi[1] } else { over.0 }, if red { 0.16 } else { over.1 });
                }
                let ink = |usual: Rgb| if red { t.ansi[1] } else if on { usual } else { t.line() };
                c.text(Rect { r: r.l + row, ..r }, Align::Center, GLYPHS, glyph, ink(t.accent), g);
                c.text(Rect { l: r.l + row, ..r }, Align::Left, &t.font, font, ink(t.fg), name);
                hits.push((r, h));
                x = r.r + px(6.0);
            }
            body.t += row + px(4.0);
        }
        if mapped {
            body = self.draw_map_frame(&mut c, &mut hits, &t, body);
        } else if !grid {
            // Column titles sort when clicked.
            let mut edge = body.r - px(8.0);
            let mut title = |c: &Canvas, s2: Sort, l: i32, align: Align| {
                let r = Rect { l, t: body.t, r: edge, b: body.t + row };
                let (hit, on) = (Hit::Sort(s2), self.set.sort == s2);
                let name = Sort::ALL.iter().find(|x| x.0 == s2).map_or("", |x| x.1);
                let name = match s2 {
                    Sort::Kind if trash => "was in",
                    Sort::Modified if trash => "deleted",
                    _ => name,
                };
                let text = if on { format!("{name} {}", if self.set.reverse { "\u{2191}" } else { "\u{2193}" }) } else { name.to_owned() };
                c.text(r, align, &t.font, font * 0.92, if on || hover.as_ref() == Some(&hit) { t.accent2 } else { t.quiet() }, &text);
                hits.push((r, hit));
                edge = l;
            };
            if roomy {
                title(&c, Sort::Modified, body.r - px(8.0) - date_w, Align::Right);
                title(&c, Sort::Size, body.r - px(8.0) - date_w - size_w, Align::Right);
                title(&c, Sort::Kind, body.r - px(8.0) - date_w - size_w - kind_w, Align::Left);
            }
            title(&c, Sort::Name, body.l + row, Align::Left);
            c.fill(Rect::new(body.l, body.t + row, body.w(), 1), 0.0, t.line(), 1.0);
            body.t += row + px(3.0);
        }
        self.area = body;
        let cell = px(124.0);
        (self.columns, self.row) = if grid && !mapped { ((body.w() / cell).max(1), px(128.0)) } else { (1, row) };
        let (total, view) = self.extent();
        let tb = &mut self.tabs[tab];
        tb.scroll = tb.scroll.min(total - view).max(0.0);
        let scroll = tb.scroll as i32;
        hits.push((body, Hit::List));
        c.clip(Some(body));
        let first = (scroll / self.row * self.columns) as usize;
        let count = if mapped { 0 } else { (body.h() / self.row + 2) * self.columns } as usize;
        let mut today = SystemTime::default();
        // SAFETY: fills in one struct.
        unsafe { GetLocalTime(&mut today) };
        for (i, at) in tb.shown.iter().enumerate().skip(first).take(count) {
            let e = &tb.entries[*at];
            let (col, line) = (i as i32 % self.columns, i as i32 / self.columns);
            let w = if grid { body.w() / self.columns } else { body.w() - px(6.0) };
            let r = Rect::new(body.l + col * w, body.t + line * self.row - scroll, w, self.row);
            let on = tb.picked.set.contains(&e.path);
            if on || hover == Some(Hit::Item(i)) {
                let (color, a) = if on { picked } else { over };
                c.fill(if grid { r.shrink(px(3.0)) } else { r }, small, color, a);
            }
            let dim = if e.hidden { 0.5 } else { 1.0 };
            let renaming = match &self.typing {
                Some((Typing::Rename(p), f)) if *p == e.path => Some(f.clone()),
                _ => None,
            };
            if grid {
                let size = px(72.0);
                let pic = Rect::new(r.l + (r.w() - size) / 2, r.t + px(10.0), size, size);
                let has = match self.pictures.preview(e, size) {
                    Some(p) => {
                        c.image(pic.l + (size - p.w) / 2, pic.t + (size - p.h) / 2, p, dim);
                        true
                    }
                    None => false,
                };
                if !has {
                    match self.pictures.icon(e, px(56.0), &t) {
                        Some(p) => c.image(pic.l + (size - p.w) / 2, pic.t + (size - p.h) / 2, p, dim),
                        None => c.text(pic, Align::Center, GLYPHS, size as f32 * 0.6, t.accent, if e.dir { "\u{E8B7}" } else { "\u{E7C3}" }),
                    }
                }
                let nr = Rect { l: r.l + px(6.0), t: pic.b + px(4.0), r: r.r - px(6.0), b: pic.b + px(4.0) + row };
                match renaming {
                    Some(f) => {
                        c.fill(nr, small, t.bg, 1.0);
                        c.stroke(nr, small, s.max(1.0), t.accent);
                        field(&mut c, nr.shrink(px(2.0)), &f, &t, font, true);
                        c.clip(Some(body));
                    }
                    None => c.text(nr, Align::Center, &t.font, font * 0.95, if e.hidden { t.quiet() } else { t.fg }, &e.name),
                }
            } else {
                let size = (font * 1.5) as i32;
                let ir = Rect::new(r.l, r.t, row, row);
                match self.pictures.icon(e, size, &t) {
                    Some(p) => c.image(ir.l + (row - size) / 2, ir.t + (row - size) / 2, p, dim),
                    None => c.text(ir, Align::Center, GLYPHS, glyph, t.accent, if e.dir { "\u{E8B7}" } else { "\u{E7C3}" }),
                }
                let right = body.r - px(8.0);
                let end = if roomy { right - date_w - size_w - kind_w } else { right };
                let nr = Rect { l: r.l + row + px(4.0), r: end - px(8.0), ..r };
                match renaming {
                    Some(f) => {
                        c.fill(nr, small, t.bg, 1.0);
                        c.stroke(nr, small, s.max(1.0), t.accent);
                        field(&mut c, Rect { l: nr.l + px(3.0), r: nr.r - px(3.0), ..nr }, &f, &t, font, true);
                        c.clip(Some(body));
                    }
                    None => c.text(nr, Align::Left, &t.font, font, if e.hidden { t.quiet() } else { t.fg }, &e.name),
                }
                if roomy {
                    c.text(Rect { l: end, r: end + kind_w, ..r }, Align::Left, &t.font, font, t.quiet(), &e.origin.as_ref().and_then(|o| o.parent()).map_or_else(|| e.kind(), |p| p.to_string_lossy().into_owned()));
                    if !e.dir || trash {
                        c.text(Rect { l: end + kind_w, r: end + kind_w + size_w, ..r }, Align::Right, &t.font, font, t.quiet(), &model::size(e.size));
                    }
                    c.text(Rect { l: right - date_w, r: right, ..r }, Align::Right, &t.font, font, t.quiet(), &date(e.modified, &today));
                }
            }
            // Only the part inside the list can be clicked.
            hits.push((Rect { t: r.t.max(body.t), b: r.b.min(body.b), ..r }, Hit::Item(i)));
        }
        if mapped {
            self.draw_map(&mut c, &mut hits, &t, body);
        }
        let tb = &self.tabs[tab];
        if let Some(b) = self.band {
            c.fill(b, 0.0, t.accent3, 0.15);
            c.stroke(b, 0.0, s.max(1.0), t.accent3);
        }
        c.clip(None);
        self.thumb = (total > view).then(|| {
            let len = (view * view / total).max(px(32.0) as f32);
            let y = body.t as f32 + (view - len) * scroll as f32 / (total - view);
            let wide = px(12.0);
            Rect::new(main.r - wide, y as i32, wide - px(3.0), len as i32)
        });
        if let Some(r) = self.thumb {
            // Slim until the mouse is on it.
            let hot = self.holds.is_some() || hover == Some(Hit::Thumb);
            let slim = Rect { l: r.r - px(if hot { 7.0 } else { 4.0 }), ..r };
            c.fill(slim, slim.w() as f32 / 2.0, if hot { t.accent } else { t.fg }, if hot { 0.9 } else { 0.35 });
            hits.push((Rect { t: body.t, b: body.b, r: main.r, ..r }, Hit::Thumb));
        }
        let empty = match &tb.problem {
            Some(p) => Some((p.as_str(), t.ansi[3])),
            None if mapped => self.map_problem().map(|p| (p, t.quiet())),
            None if !tb.shown.is_empty() => None,
            None if tb.loading => Some((if tb.deep { "Searching..." } else { "" }, t.quiet())),
            None if tb.deep && tb.filter.text.is_empty() => Some(("Type a name to search this folder and everything in it", t.quiet())),
            None if !tb.filter.text.is_empty() => Some(("Nothing matches", t.quiet())),
            None if trash => Some(("The Recycle Bin is empty", t.quiet())),
            None => Some(("This folder is empty", t.quiet())),
        };
        if let Some((text, color)) = empty {
            c.text(Rect { b: body.t + body.h() / 2, ..body }, Align::Center, &t.font, font, color, text);
        }

        // ---- bottom line ----
        self.draw_pick(&mut c, &mut hits, &t, Rect { l: gap + px(6.0), t: side.b + gap, r: all.r - gap, b: side.b + gap + bar });
        let fr = Rect { l: gap + px(6.0), t: all.b - foot - px(1.0), r: all.r - gap - px(6.0), b: all.b - px(1.0) };
        let picked = tb.chosen();
        let n = tb.shown.len();
        let mut text = format!("{n} {}", if n == 1 { "item" } else { "items" });
        if let Some(what) = self.pick_title().filter(|_| picked.is_empty()) {
            text = what.to_owned();
        }
        if !picked.is_empty() {
            text += &format!("   {} picked", picked.len());
            let bytes: u64 = picked.iter().map(|e| e.size).sum();
            if bytes > 0 {
                text += &format!(", {}", model::size(bytes));
            }
        }
        if tb.deep && tb.loading {
            text += "   searching...";
        }
        c.text(fr, Align::Left, &t.font, font, t.quiet(), &text);
        // The usual actions, for the mouse. Grey when there is nothing to act on.
        let some = !picked.is_empty();
        let actions = [
            ("\u{E8F4}", Cmd::NewFolder, true),
            ("\u{E8C6}", Cmd::Cut, some),
            ("\u{E8C8}", Cmd::Copy, some),
            ("\u{E77F}", Cmd::Paste, true),
            ("\u{E8AC}", Cmd::Rename, picked.len() == 1),
            ("\u{E7A7}", Cmd::Undo, !self.undo.is_empty()),
            ("\u{E74D}", Cmd::Recycle, some),
        ];
        let mut x = fr.l + (fr.w() - foot * 3 / 2 * actions.len() as i32) / 2;
        // None of these work in the Recycle Bin.
        for (g, cmd, on) in actions.into_iter().filter(|_| !trash) {
            button(&c, &mut hits, Rect::new(x, fr.t, foot * 3 / 2, foot), g, cmd, on, t.accent);
            x += foot * 3 / 2;
        }
        let free = self.drives.iter().filter(|d| tb.path.starts_with(&d.root)).map(|d| format!("{} free", model::size(d.free))).next().unwrap_or_default();
        let (text, color) = match &self.notice {
            _ if self.busy > 0 => ("working...".to_owned(), t.ansi[3]),
            Some((s, bad, _)) => (s.clone(), if *bad { t.ansi[1] } else { t.ansi[2] }),
            None => match hover.as_ref().and_then(|h| match h {
                Hit::Do(Cmd::Update) => self.update_label(),
                Hit::Do(c) => c.label().map(str::to_owned),
                Hit::Go(p) if *p == theme::home() => Some("Home".into()),
                Hit::Go(p) if p.as_os_str() == bin::PLACE => Some(match self.bin {
                    (0, _) => "Recycle Bin, empty".into(),
                    (n, size) => format!("Recycle Bin, {} {}, {}", super::space::number(n), if n == 1 { "item" } else { "items" }, model::size(size)),
                }),
                _ => None,
            }) {
                Some(name) => (name, t.fg),
                None => (free, t.quiet()),
            },
        };
        c.text(Rect { l: x + px(8.0), ..fr }, Align::Right, &t.font, font, color, &text);

        // Windows rounds the window itself, by 8.
        if self.clear && t.border > 0.0 && !whole {
            let round = if t.radius < 1.0 { 0.0 } else if t.radius <= 5.0 { 4.0 } else { 8.0 } * s;
            if glass {
                c.lit(all, round, s, t.line());
            } else {
                c.stroke(all, round, t.border * s, if self.active { t.accent } else { t.line() });
            }
        }
        c.show(self.w);
        self.canvas = c;
        self.hits = hits;
        self.draw_popup(&t);
    }

    fn draw_popup(&mut self, t: &Theme) {
        let Some(p) = &mut self.popup else { return };
        let mut origin = Point::default();
        // SAFETY: fills in one Point: where the screen's corner is seen from here.
        unsafe { ScreenToClient(self.w, &mut origin) };
        let at = Point { x: p.at.x - origin.x, y: p.at.y - origin.y };
        let Some(m) = monitor_at(at) else { return };
        let s = self.scale;
        let px = |n: f32| (n * s).round() as i32;
        let (font, glyph) = (t.font_size * s, (t.font_size + 1.0) * s);
        let radius = t.radius * s;
        let row = (font * 2.1) as i32;
        let pad = px(6.0) + (radius * 0.3) as i32;
        let widest = |f: &dyn Fn(&(&'static str, String, &'static str, Cmd)) -> i32| p.items.iter().map(f).max().unwrap_or(0);
        let (label, keys) = (widest(&|i| p.canvas.measure(&t.font, font, &i.1)), widest(&|i| p.canvas.measure(&t.font, font, i.2)));
        let (w, h) = (row + label + keys + px(36.0) + pad * 2, p.items.len() as i32 * row + pad * 2);
        let r = Rect::new(at.x.min(m.area.r - w).max(m.area.l), at.y.min(m.area.b - h).max(m.area.t), w, h);
        if (p.canvas.w, p.canvas.h) != (w, h) {
            p.canvas = Canvas::new(w, h);
        }
        p.row = (row, pad);
        let c = &mut p.canvas;
        c.clear();
        panel(c, t, s, t.accent);
        for (i, (g, name, key, cmd)) in p.items.iter().enumerate() {
            let r = Rect::new(pad, pad + i as i32 * row, w - pad * 2, row);
            let red = p.sel == i && matches!(cmd, Cmd::Recycle | Cmd::Erase | Cmd::EraseSure | Cmd::Empty | Cmd::EmptySure);
            if p.sel == i {
                let (color, a) = if red { (t.ansi[1], 0.16) } else { t.picked() };
                c.fill(r, (t.radius * 0.5).min(8.0) * s, color, a);
            }
            c.text(Rect::new(r.l, r.t, row, row), Align::Center, GLYPHS, glyph, if red { t.ansi[1] } else { t.accent }, g);
            c.text(Rect { l: r.l + row + px(4.0), ..r }, Align::Left, &t.font, font, if red { t.ansi[1] } else { t.fg }, name);
            c.text(Rect { r: r.r - px(6.0), ..r }, Align::Right, &t.font, font, t.quiet(), key);
        }
        let style = format!("{r:?} {} {:?}", t.radius, t.blur);
        if style != p.styled {
            p.styled = style;
            glass(p.hwnd, t.blur, radius as i32, r);
            // SAFETY: our own window. 0x50 = show, don't activate.
            unsafe { SetWindowPos(p.hwnd, TOPMOST, r.l, r.t, w, h, 0x50) };
        }
        p.canvas.show(p.hwnd);
    }
}
