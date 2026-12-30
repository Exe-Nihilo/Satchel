//! Updates of Satchel itself, in the sidebar. The work is done by the `update`
//! library in the "common" repository.

use crate::{App, Cmd, dialogs, folders};
use std::{path::PathBuf, process::Command};
use update::{News, State, Updates};

/// The public half of the key that signs releases. Only someone with the secret
/// half can make an update that is accepted.
const KEY: &str = "cbbb9a12a8fb7535948c70bd012d61c5e516c5e086fec77a133b096f8d12b0615688ca20a6a281230ae30f105d425ee33c0d78ec54dc16d0919eb4f033e2d68b";
/// release.ps1 looks for this in the finished program.
const VERSION: &str = concat!("Version ", env!("CARGO_PKG_VERSION"));

pub fn new(folder: PathBuf) -> Updates {
    let app = update::App { name: "satchel".into(), version: env!("CARGO_PKG_VERSION").into(), site: "https://github.com/Exe-Nihilo/Satchel".into(), key: KEY.into() };
    Updates::new(app, folder)
}

/// Runs in the new version (`--updated`) right after it was put in place. What
/// Windows was told to use of this Satchel is still of the old one.
pub fn finish() {
    if let Ok(exe) = std::env::current_exe() {
        dialogs::renew(&exe);
        folders::renew(&exe);
    }
}

impl App {
    pub fn poll_updates(&mut self) {
        let Some(n) = self.updates.poll() else { return };
        match n {
            News::Found(v) => self.say(format!("Satchel {v} is there: the arrow by Home"), false),
            News::Newest => self.say("This is the newest version", false),
            News::Installed(v) => {
                let _ = std::env::current_exe().and_then(|e| Command::new(e).arg("--updated").spawn());
                self.say(format!("Satchel {v} is installed. New windows use it"), false);
            }
            News::Failed(e) => self.say(e, true),
        }
    }

    /// What the button in the sidebar does; it is there while this is some.
    pub fn update_label(&self) -> Option<String> {
        match &self.updates.state {
            State::Found(r) => Some(format!("Update to {}", r.version)),
            State::Installing(r) => Some(format!("Installing {}...", r.version)),
            _ => None,
        }
    }

    /// For the menu; nothing in a Satchel that was built here.
    pub fn update_items(&self) -> Vec<(&'static str, String, &'static str, Cmd)> {
        if !self.updates.possible() {
            return vec![];
        }
        let now = self.update_label().unwrap_or_else(|| match &self.updates.state {
            State::Looking => "Looking for updates...".into(),
            State::Installed(v) => format!("{v} is in new windows"),
            _ => "Look for updates".into(),
        });
        vec![("\u{E896}", now, VERSION, Cmd::Update), ("\u{E787}", "Look once a day".into(), if self.set.look_for_updates { "on" } else { "off" }, Cmd::LookDaily)]
    }

    pub fn update(&mut self) {
        match self.updates.state {
            State::None => {
                self.say("Looking for updates...", false);
                self.updates.look(true);
            }
            State::Found(_) => {
                self.say("Downloading the update...", false);
                self.updates.install();
            }
            _ => {}
        }
    }
}
