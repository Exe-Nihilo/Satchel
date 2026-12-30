//! The bookmarks in the sidebar, sorted into groups.

use theme::json::Json;

/// A bookmark is a full path, or the name of a place such as "Home" or
/// "Downloads", which Windows may move.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub folded: bool,
    pub items: Vec<String>,
}

/// These have their own buttons at the bottom of the sidebar.
pub const FIXED: [&str; 2] = ["Home", super::bin::PLACE];

impl Group {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), folded: false, items: vec![] }
    }
}

/// None if nothing was saved yet.
pub fn load(j: &Json) -> Option<Vec<Group>> {
    let text = |j: &Json| j.str().map(str::to_owned);
    let v: Vec<Group> = j.arr().iter().filter_map(|g| Some(Group { name: text(g.get("name"))?, folded: g.get("folded").bool().unwrap_or(false), items: g.get("items").arr().iter().filter_map(text).filter(|i| !FIXED.contains(&i.as_str())).collect() })).collect();
    (!v.is_empty()).then_some(v)
}

pub fn save(v: &[Group]) -> Json {
    let one = |g: &Group| {
        let mut j = Json::Null;
        j.set(&["name"], g.name.as_str().into());
        j.set(&["folded"], g.folded.into());
        j.set(&["items"], Json::Arr(g.items.iter().map(|i| i.as_str().into()).collect()));
        j
    };
    Json::Arr(v.iter().map(one).collect())
}

pub fn find(v: &[Group], key: &str) -> Option<(usize, usize)> {
    v.iter().enumerate().find_map(|(g, x)| Some((g, x.items.iter().position(|i| i.eq_ignore_ascii_case(key))?)))
}

/// Puts a bookmark before place `at` of a group. It leaves its old place, so
/// everything is in the sidebar only once.
pub fn put(v: &mut [Group], key: &str, group: usize, mut at: usize) {
    if group >= v.len() {
        return;
    }
    if let Some((g, i)) = find(v, key) {
        v[g].items.remove(i);
        if g == group && i < at {
            at -= 1;
        }
    }
    let items = &mut v[group].items;
    items.insert(at.min(items.len()), key.to_owned());
}

/// Moves a whole group before the one at `to`.
pub fn shift(v: &mut Vec<Group>, from: usize, to: usize) {
    if from < v.len() {
        let g = v.remove(from);
        v.insert(if from < to { to - 1 } else { to }.min(v.len()), g);
    }
}

/// Its bookmarks move to the group above, or below for the first one. The last
/// group stays.
pub fn dissolve(v: &mut Vec<Group>, i: usize) {
    if v.len() > 1 && i < v.len() {
        let g = v.remove(i);
        v[i.saturating_sub(1)].items.extend(g.items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups() -> Vec<Group> {
        [("Places", "Desktop Music"), ("Dev", "C:\\a C:\\b C:\\c"), ("Assets", "")].map(|(n, i)| Group { items: i.split_whitespace().map(str::to_owned).collect(), ..Group::new(n) }).into()
    }

    #[test]
    fn moving_bookmarks() {
        let mut v = groups();
        put(&mut v, "C:\\a", 1, 3);
        assert_eq!(v[1].items, ["C:\\b", "C:\\c", "C:\\a"]);
        put(&mut v, "C:\\a", 1, 0);
        put(&mut v, "C:\\a", 1, 1);
        assert_eq!(v[1].items, ["C:\\a", "C:\\b", "C:\\c"], "dropped where it was");
        put(&mut v, "c:\\B", 2, 9);
        assert_eq!((v[1].items.len(), v[2].items.len()), (2, 1), "one place only, whatever the case");
        put(&mut v, "x", 7, 0);
        assert_eq!(find(&v, "x"), None);
    }

    #[test]
    fn moving_groups() {
        let names = |v: &[Group]| v.iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(" ");
        let mut v = groups();
        shift(&mut v, 0, 3);
        assert_eq!(names(&v), "Dev Assets Places");
        shift(&mut v, 2, 0);
        shift(&mut v, 1, 1);
        shift(&mut v, 1, 2);
        assert_eq!(names(&v), "Places Dev Assets");
        dissolve(&mut v, 1);
        assert_eq!((names(&v).as_str(), v[0].items.len()), ("Places Assets", 5));
        dissolve(&mut v, 0);
        dissolve(&mut v, 0);
        assert_eq!((names(&v).as_str(), v[0].items.len()), ("Assets", 5), "nothing is lost");
    }

    #[test]
    fn survives_saving() {
        let mut v = groups();
        v[1].folded = true;
        assert_eq!(load(&Json::parse(&save(&v).pretty()).unwrap()), Some(v.clone()));
        assert_eq!(load(&Json::Null), None);
        // Up to 2026-12-29 these two were bookmarks as well.
        let mut old = v.clone();
        old[0].items.extend(FIXED.map(str::to_owned));
        assert_eq!(load(&save(&old)), Some(v));
    }
}
