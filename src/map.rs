//! The space view: a map of tiles by size, and the largest files.

use super::{
    App, Cmd, Hit, model,
    model::Entry,
    space::{KINDS, Tile, number},
};
use kit::{
    gfx::{Align, Canvas, GLYPHS},
    win::*,
};
use theme::{Rgb, Theme};

/// One theme colour per kind. Red stays free for deleting.
fn color(t: &Theme, kind: usize) -> Rgb {
    match kind {
        5 => t.quiet(),
        k => t.ansi[[5, 6, 3, 4, 2][k]],
    }
}

fn ago(seconds: u64) -> String {
    match seconds / 60 {
        0 => String::new(),
        m @ 1..60 => format!(", measured {m} min ago"),
        m => format!(", measured {} h ago", m / 60),
    }
}

impl App {
    pub fn open_tile(&mut self, id: u32, rest: bool) {
        let Some(e) = self.t().map().map(|s| s.scan.tree().entry(id)) else { return };
        // Small things have no tile of their own; their folder's list has them.
        if rest && e.path == self.t().path {
            self.leave_map();
        } else {
            self.open(&e);
        }
    }

    pub fn pick_tile(&mut self, id: u32, rest: bool, ctrl: bool) {
        let Some(s) = &mut self.t().space else { return };
        if !ctrl {
            s.picked.clear();
        }
        if rest {
            return;
        }
        match s.picked.iter().position(|p| p.0 == id) {
            Some(i) => drop(s.picked.remove(i)),
            None => {
                let e = s.scan.tree().entry(id);
                // A folder and something in it would count twice.
                s.picked.retain(|p| !p.1.path.starts_with(&e.path) && !e.path.starts_with(&p.1.path));
                s.picked.push((id, e));
            }
        }
    }

    /// Arrow keys in the space view. False for keys that mean the same as ever.
    pub fn step_map(&mut self, k: u32) -> bool {
        let (_, view) = self.extent();
        let t = self.t();
        let Some(s) = &mut t.space else { return false };
        let by = match k {
            0x25 | 0x26 => -1,
            0x27 | 0x28 => 1,
            0x21 => { t.scroll -= view; return true }
            0x22 => { t.scroll += view; return true }
            0x23 | 0x24 => { t.scroll = if k == 0x24 { 0.0 } else { f32::MAX }; return true }
            0x1B => { s.picked.clear(); return true }
            _ => return false,
        };
        // On the map they go through this folder's own content, by size.
        let v: Vec<u32> = s.tiles.iter().filter(|t| t.depth == 0 && t.rest.is_none()).map(|t| t.id).collect();
        let at = s.picked.last().and_then(|p| v.iter().position(|i| *i == p.0));
        let to = at.map_or(0, |i| (i as i32 + by).clamp(0, v.len() as i32 - 1) as usize);
        let largest = s.largest;
        if let Some(id) = v.get(to) {
            self.pick_tile(*id, false, false);
            if largest {
                self.reveal(to);
            }
        }
        true
    }

    /// The lines above and below the map. Returns what is left for the map.
    pub fn draw_map_frame(&mut self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>, t: &Theme, body: Rect) -> Rect {
        let s = self.scale;
        let px = |n: f32| (n * s).round() as i32;
        let (font, small) = (t.font_size * s, (t.radius * 0.5).min(8.0) * s);
        let row = self.row_height() as i32;
        let hover = self.hover.clone();
        let tab = &mut self.tabs[self.tab];
        let (path, filter) = (tab.path.clone(), tab.filter.text.clone());
        let Some(space) = tab.space.as_mut() else { return body };
        let mut inside = Rect { t: body.t + row + px(4.0), b: body.b - row, ..body };
        space.lay(&path, inside, &filter, s, (font * 1.7) as i32);

        // Which of the two views.
        let mut x = body.l;
        for (name, cmd, on) in [("Map", Cmd::Map, !space.largest), ("Largest files", Cmd::Largest, space.largest)] {
            let r = Rect::new(x, body.t, c.measure(&t.font, font, name) + px(18.0), row - px(2.0));
            let h = Hit::Do(cmd);
            if on || hover.as_ref() == Some(&h) {
                let (color, a) = if on { t.picked() } else { t.hover() };
                c.fill(r, small, color, a);
            }
            c.text(r, Align::Center, &t.font, font, if on { t.fg } else { t.quiet() }, name);
            hits.push((r, h));
            x = r.r + px(4.0);
        }
        let again = Rect::new(body.r - row, body.t, row, row);
        let h = Hit::Do(Cmd::Refresh);
        c.text(again, Align::Center, GLYPHS, font, if hover.as_ref() == Some(&h) { t.accent } else { t.quiet() }, "\u{E72C}");
        hits.push((again, h));

        let tree = space.scan.tree();
        let Some(id) = tree.find(&path) else {
            inside.b = body.b;
            return inside;
        };
        let all = &tree.nodes[id as usize];
        // About the tile under the mouse, otherwise about the whole folder.
        let part = |n: u64| format!("{:.1}%", n as f64 * 100.0 / all.size.max(1) as f64);
        let files = |n: u32| format!("{} {}", number(n as u64), if n == 1 { "file" } else { "files" });
        let text = match hover {
            Some(Hit::Tile(i, false)) => {
                let n = &tree.nodes[i as usize];
                let p = tree.path(i);
                let p = p.strip_prefix(&path).unwrap_or(&p).to_string_lossy().into_owned();
                let count = if n.dir { format!(", {}", files(n.files)) } else { String::new() };
                format!("{}, {}{count}   {p}", model::size(n.size), part(n.size))
            }
            Some(Hit::Tile(i, true)) => match space.tiles.iter().find_map(|t| t.rest.filter(|_| t.id == i)) {
                Some((n, size)) => format!("{}, {}   {} too small to show here", model::size(size), part(size), files(n)),
                None => String::new(),
            },
            _ => {
                let mut s = format!("{} in {}", model::size(all.size), files(all.files));
                s += &if tree.done { ago(space.scan.began.elapsed().as_secs()) } else { ", still measuring...".into() };
                if tree.done && tree.locked > 0 {
                    s += &format!(", {} locked by Windows", if tree.locked == 1 { "1 folder".into() } else { format!("{} folders", number(tree.locked as u64)) });
                }
                s
            }
        };
        let kinds = all.kinds();
        drop(tree);
        c.text(Rect { l: x + px(8.0), r: again.l, t: body.t, b: body.t + row }, Align::Left, &t.font, font, t.quiet(), &text);

        // The kinds with their colours and sizes, as far as they fit.
        let mut x = body.l + px(4.0);
        for (i, size) in kinds.into_iter().enumerate().filter(|k| k.1 > 0) {
            let text = format!("{} {}", KINDS[i].0, model::size(size));
            let r = Rect::new(x, body.b - row + px(4.0), c.measure(&t.font, font * 0.9, &text) + px(22.0), row - px(4.0));
            if r.r > body.r {
                break;
            }
            let h = Hit::Kind(i);
            let on = self.hover.as_ref() == Some(&h);
            let dot = px(9.0);
            c.fill(Rect::new(r.l, r.t + (r.h() - dot) / 2, dot, dot), px(2.0) as f32, color(t, i), 1.0);
            c.text(Rect { l: r.l + dot + px(3.0), r: r.r + px(8.0), ..r }, Align::Left, &t.font, font * 0.9, if on { t.fg } else { t.quiet() }, &text);
            hits.push((r, h));
            x = r.r + px(8.0);
        }
        inside
    }

    pub fn draw_map(&mut self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>, t: &Theme, body: Rect) {
        let s = self.scale;
        let px = |n: f32| (n * s).round() as i32;
        let (font, small) = (t.font_size * s, (t.radius * 0.5).min(8.0) * s);
        let row = self.row_height() as i32;
        let hover = self.hover.clone();
        let tab = &self.tabs[self.tab];
        let Some(space) = tab.map() else { return };
        let want = tab.filter.text.trim().to_lowercase();
        let picked = |i: u32| space.picked.iter().any(|p| p.0 == i);

        if space.largest {
            let most = space.tiles.first().map_or(1, |t| t.size.max(1));
            let first = (tab.scroll as i32 / row) as usize;
            let icon = (font * 1.5) as i32;
            for (i, tile) in space.tiles.iter().enumerate().skip(first).take((body.h() / row + 2) as usize) {
                let r = Rect::new(body.l, body.t + i as i32 * row - tab.scroll as i32, body.w() - px(6.0), row);
                let on = picked(tile.id);
                let h = Hit::Tile(tile.id, false);
                if on || hover.as_ref() == Some(&h) {
                    let (color, a) = if on { t.picked() } else { t.hover() };
                    c.fill(r, small, color, a);
                }
                let e: Entry = space.scan.tree().entry(tile.id);
                match self.pictures.icon(&e, icon, t) {
                    Some(p) => c.image(r.l + (row - icon) / 2, r.t + (row - icon) / 2, p, 1.0),
                    None => c.text(Rect { r: r.l + row, ..r }, Align::Center, GLYPHS, font, t.accent, "\u{E7C3}"),
                }
                let size = Rect { l: r.r - px(80.0), ..r };
                let bar = Rect::new(size.l - px(110.0), r.t + (row - px(6.0)) / 2, px(110.0), px(6.0));
                c.fill(Rect { r: bar.l + ((bar.w() as f64 * tile.size as f64 / most as f64) as i32).max(px(2.0)), ..bar }, px(3.0) as f32, color(t, tile.kind), 0.9);
                c.text(size, Align::Right, &t.font, font, t.fg, &model::size(tile.size));
                let names = Rect { l: r.l + row + px(4.0), r: bar.l - px(12.0), ..r };
                let width = c.measure(&t.font, font, &e.name).min(names.w() * 3 / 5);
                c.text(Rect { r: names.l + width + px(4.0), ..names }, Align::Left, &t.font, font, t.fg, &e.name);
                let dir = e.path.parent().and_then(|p| p.strip_prefix(&tab.path).ok()).map_or(String::new(), |p| p.to_string_lossy().into_owned());
                c.text(Rect { l: names.l + width + px(10.0), ..names }, Align::Left, &t.font, font * 0.92, t.quiet(), &dir);
                hits.push((Rect { t: r.t.max(body.t), b: r.b.min(body.b), ..r }, h));
            }
            return;
        }

        for Tile { r, id, rest, open, name, size, kind, .. } in &space.tiles {
            let (r, id, open, kind) = (*r, *id, *open, *kind);
            let h = Hit::Tile(id, rest.is_some());
            let (hot, on) = (hover.as_ref() == Some(&h), rest.is_none() && picked(id));
            // Long names of many small tiles aren't worth drawing.
            let label = r.w() > px(44.0) && r.h() > (font * 1.4) as i32;
            let other = matches!(hover, Some(Hit::Kind(k)) if k != kind) || (!want.is_empty() && (rest.is_some() || !name.to_lowercase().contains(&want)));
            let round = small.min(r.w().min(r.h()) as f32 / 4.0);
            if open {
                // Only a frame: what is in it carries the colours.
                c.fill(r, round, t.fg, if hot { 0.13 } else { 0.06 });
            } else {
                let strength = if other { 0.12 } else if hot { 0.62 } else { 0.42 };
                c.fill(r, round, t.bg.mix(color(t, kind), strength), 1.0);
            }
            if on || hot {
                c.stroke(r, round, (if on { 2.0 } else { 1.0 } * s).max(1.0), if on { t.accent } else { t.fg });
            }
            hits.push((r, h));
            if !label {
                continue;
            }
            let ink = if other && !open { t.quiet() } else { t.fg };
            let line = (font * 1.5) as i32;
            let tr = Rect { l: r.l + px(4.0), t: r.t + px(1.0), r: r.r - px(2.0), b: r.t + px(1.0) + line };
            let size = model::size(*size);
            if open {
                let w = c.measure(&t.font, font * 0.85, &size) + px(4.0);
                let wide = tr.w() > w * 2;
                c.text(Rect { r: if wide { tr.r - w } else { tr.r }, ..tr }, Align::Left, &t.font, font * 0.9, ink, name);
                if wide {
                    c.text(tr, Align::Right, &t.font, font * 0.85, t.quiet(), &size);
                }
            } else {
                c.text(tr, Align::Left, &t.font, font * 0.9, ink, name);
                if r.h() > line * 2 {
                    c.text(Rect { t: tr.t + line, b: tr.b + line, ..tr }, Align::Left, &t.font, font * 0.85, ink, &size);
                }
            }
        }
    }

    /// What to say instead of an empty map.
    pub fn map_problem(&self) -> Option<&'static str> {
        let tab = &self.tabs[self.tab];
        let s = tab.map()?;
        let tree = s.scan.tree();
        if !s.tiles.is_empty() {
            return None;
        }
        Some(match tree.find(&tab.path) {
            Some(i) if tree.done && tree.nodes[i as usize].size == 0 && tree.locked > 0 => "Windows doesn't let you look in here",
            _ if !tree.done => "Measuring...",
            Some(_) if s.largest && !tab.filter.text.is_empty() => "Nothing matches",
            _ => "Nothing here takes up space",
        })
    }
}
