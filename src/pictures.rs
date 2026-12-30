//! Icons and previews, loaded in the background so scrolling never waits.

use super::model::Entry;
use kit::{gfx, win::*};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
};
use theme::Theme;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// Shared by all files of a kind: "folder" or an extension.
    Kind(String, i32),
    /// Programs and shortcuts have their own icon.
    Own(PathBuf, i32),
    /// A preview, remade when the file changes.
    Preview(PathBuf, u64, i32),
}

type Queue = Arc<(Mutex<Vec<(Key, PathBuf)>>, Condvar)>;

pub struct Pictures {
    raw: HashMap<Key, Option<Image>>,
    themed: HashMap<Key, Image>,
    asked: HashSet<Key>,
    queue: Queue,
}

impl Pictures {
    pub fn new(ready: impl Fn(Key, Option<Image>) + Send + 'static) -> Self {
        let queue: Queue = Arc::default();
        let q = queue.clone();
        std::thread::spawn(move || {
            // SAFETY: each thread that uses COM has to start it.
            unsafe { CoInitializeEx(std::ptr::null_mut(), 2) };
            loop {
                let (key, path) = {
                    let Ok(mut l) = q.0.lock() else { return };
                    // Newest first: that is what's on screen now.
                    loop {
                        if let Some(x) = l.pop() {
                            break x;
                        }
                        match q.1.wait(l) {
                            Ok(x) => l = x,
                            Err(_) => return,
                        }
                    }
                };
                let p = path.to_string_lossy();
                let i = match &key {
                    Key::Kind(_, s) | Key::Own(_, s) => file_icon(&p, (*s * 2).max(48)).map(|i| gfx::resize(&i, *s)),
                    Key::Preview(_, _, s) => thumbnail(&p, *s),
                };
                ready(key, i);
            }
        });
        Self { raw: HashMap::new(), themed: HashMap::new(), asked: HashSet::new(), queue }
    }

    fn ask(&mut self, key: &Key, path: PathBuf) {
        if self.asked.insert(key.clone())
            && let Ok(mut l) = self.queue.0.lock()
        {
            l.push((key.clone(), path));
            self.queue.1.notify_one();
        }
    }

    pub fn arrived(&mut self, key: Key, i: Option<Image>) {
        self.raw.insert(key, i);
    }
    pub fn recolor(&mut self) {
        self.themed.clear();
    }
    /// Forgets waiting requests and, when there are many, old previews.
    pub fn new_folder(&mut self) {
        if let Ok(mut l) = self.queue.0.lock() {
            for (k, _) in l.drain(..) {
                self.asked.remove(&k);
            }
        }
        if self.raw.len() > 800 {
            self.raw.clear();
            self.themed.clear();
            self.asked.clear();
        }
    }

    /// The icon in the theme's colours, once it's loaded.
    pub fn icon(&mut self, e: &Entry, size: i32, t: &Theme) -> Option<&Image> {
        let ext = e.ext();
        let (key, path) = if e.dir {
            // Any plain folder will do as a model.
            (Key::Kind("folder".into(), size), std::env::var_os("WINDIR").map_or("C:\\Windows".into(), PathBuf::from))
        } else if matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "scr" | "cur") {
            (Key::Own(e.path.clone(), size), e.path.clone())
        } else {
            (Key::Kind(format!(".{ext}"), size), e.path.clone())
        };
        self.ask(&key, path);
        if !self.themed.contains_key(&key) {
            let i = gfx::themed(self.raw.get(&key)?.as_ref()?, t);
            self.themed.insert(key.clone(), i);
        }
        self.themed.get(&key)
    }

    /// Previews keep their real colours.
    pub fn preview(&mut self, e: &Entry, size: i32) -> Option<&Image> {
        let known = matches!(e.ext().as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "heic" | "avif" | "svg" | "mp4" | "mov" | "mkv" | "avi" | "webm" | "wmv" | "pdf" | "psd" | "tga" | "uasset");
        if e.dir || !known {
            return None;
        }
        let key = Key::Preview(e.path.clone(), e.modified, size);
        self.ask(&key, e.path.clone());
        self.raw.get(&key)?.as_ref()
    }
}
