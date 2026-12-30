# Satchel

A small themed file manager for Windows. Written in Rust without any third-party libraries.

    .\build.ps1                            build, also while Satchel is open
    target\release\satchel.exe [folder]    run it

The drawing, the glass, the menus and the theme come from libraries in the
Sanctum repository (`kit`, `theme` and `icon`), so that has to be in a folder
next to this one:

    Repos\Sanctum
    Repos\Satchel

It runs without the Sanctum shell. With it, it is in the menu, has a key, and
uses the default apps chosen there.

## Use

Opens from the menu under Files, or with Win+E while the shell runs (see
Keybinds). It isn't Windows' default for folders, so other
programs still open Explorer.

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

## Tests

    cargo test
