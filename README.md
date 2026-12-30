# Satchel

A small themed file manager for Windows. Written in Rust without any third-party libraries.

    .\build.ps1                            build, also while Satchel is open
    target\release\satchel.exe [folder]    run it

The drawing, the glass, the menus and the theme come from libraries in the
`common` repository (`kit`, `theme` and `icon`), so that has to be in a folder next
to this one:

    Repos\common
    Repos\Satchel

It runs without the Sanctum shell. With it, it is in the menu, has a key, and
uses the default apps chosen there.

## Use

Opens from the menu under Files, or with Win+E while the shell runs (see
Keybinds). Other programs open folders in Explorer, unless you change that:
right-click the empty part of the sidebar and choose "Open folders from Windows
here", or run

    target\release\satchel.exe --folders on      and "off" to undo it

This is for your user only and needs no administrator. "off" puts back what was
set before. Turn it off before moving or deleting Satchel, or folders won't open.

Programs that never ask Windows (they start Explorer by name, or have a "show in
folder" button) are covered as well: a copy of Satchel without a window starts
when you sign in, opens in Satchel what a new Explorer window was going to show,
picked file included, and closes that window. Hold Shift to get Explorer anyway.
Explorer keeps what Satchel can't show (Control Panel, zip files, phones), the
windows that were already open, and new tabs in those.

Programs can also show Satchel where they show Windows' window for opening,
saving or choosing a folder: "Open and save in programs with Satchel" in the
same menu, or

    target\release\satchel.exe --dialogs on      and "off" to undo it

Restart programs that were running. This puts a small library of ours into every
program that opens such a window, so do turn it on again after building a new
version. (An update does that by itself.) Windows' own window still appears when Satchel can't do what a program
asks (extra controls in the window, places that aren't on a disk) or doesn't
start, in 32-bit programs, in those run as administrator, and in those that use
the older kind of window.

    type anything        filter this folder; Ctrl+F also searches subfolders
    Enter, Backspace     open, go up; Alt+Left and Alt+Right go back and forward
    Ctrl+L               type a path
    Ctrl+T, Ctrl+W       new tab, close tab; Ctrl+Tab switches
    Ctrl+C, X, V         works with Explorer in both directions
    F2, Ctrl+Shift+N     rename, new folder
    Del, Shift+Del       Recycle Bin, delete for good (Windows asks first)
    Ctrl+Z               undo a rename or move
    Ctrl+G, H, D         grid or list, hidden files, bookmark the folder
    Ctrl+M               what takes up space, and back

Drag files in or out as usual: same drive moves, another drive copies, Ctrl
always copies. "More from Windows" in the right-click menu shows what other
programs added. Settings are in `~/.config/satchel/config.json`; `editor` there
is the program behind "Open in ..." unless one is chosen in Default apps.

The sidebar holds bookmarks in groups, with the drives at the bottom. Click a
title to fold it; that is remembered. "new group" adds one, right-click a title
to rename or remove it. Drag bookmarks and whole groups to where you want them,
or drop folders on a group's title to bookmark them.

At the very bottom are Home and the Recycle Bin (grey when empty). Drop files on
the bin to delete them, right-click it to empty it. Opened, it shows where each
thing was and when it was deleted, with buttons to restore, delete for good and
empty. Restoring never replaces a file: the restored one is named "(restored)"
if its place is taken. Deleting for good always asks first.

The space view (the pie button) measures the folder and everything in it. "Map"
shows it as tiles by size, coloured by kind of file; double-click goes in.
"Largest files" lists the 200 biggest, however deep. Links are not followed, and
files with several names (as in the Windows folder) count once per name. What is
deleted or moved in Satchel leaves the map at once; for other changes, measure again.

## Updates

Once a day, when a window opens, Satchel looks for a newer release on GitHub and
says so. The arrow that appears next to Home at the bottom of the sidebar downloads
it, checks its signature and puts it in place; open windows go on, and new ones are
the new version. To turn the looking off, right-click the empty part of the sidebar
and choose "Look once a day" (`look_for_updates` in the settings). A Satchel built
from source is left alone and doesn't have these lines in its menu.

A release is one file: the library for other programs is inside `satchel.exe`.

To make a release:

1. Raise the version in `Cargo.toml`, commit it, and push it with a tag of the same
   version: `git tag v0.2.0`, then `git push origin master v0.2.0`.
2. GitHub tests and builds it and makes a draft under Releases. Download
   `satchel.exe` from there.
3. `.\release.ps1 <the download>` signs it and writes `update.txt` next to it.
4. Add `update.txt` to the draft and publish it.

## Tests

    cargo test
