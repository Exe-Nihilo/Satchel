//! The icon: a folder closed like a bag, with a flap and two buckled straps.
//! And for releases, the library in `src/dialog` as a part of the program.

use icon::*;

const SATCHEL: [Shape; 9] = [
    // The tab of a folder, then the bag itself.
    (6.0, 8.0, 30.0, 26.0, 5.0, 0.0, FLAP_LOW, FLAP_LOW),
    (4.0, 15.0, 60.0, 57.0, 6.0, 8.0, BODY, DARK),
    // The shadow of the flap, and the flap.
    (4.0, 17.0, 60.0, 41.0, 6.0, 13.0, DARK, DARK),
    (4.0, 15.0, 60.0, 38.0, 6.0, 12.0, FLAP, FLAP_LOW),
    // Two straps, each with a hole in its buckle.
    (14.0, 26.0, 23.0, 48.0, 1.0, 4.0, LIGHT, LIGHT),
    (41.0, 26.0, 50.0, 48.0, 1.0, 4.0, LIGHT, LIGHT),
    (17.0, 39.0, 20.0, 43.0, 1.0, 1.0, DARK, DARK),
    (44.0, 39.0, 47.0, 43.0, 1.0, 1.0, DARK, DARK),
    (10.0, 15.0, 54.0, 16.2, 0.5, 0.5, LIGHT, FLAP),
];

fn main() {
    icon("satchel", &SATCHEL);

    // With both in one file an update can't leave them out of step.
    println!("cargo:rerun-if-env-changed=SATCHEL_DIALOG");
    let code = std::env::var("SATCHEL_DIALOG").map_or("None".to_owned(), |p| {
        println!("cargo:rerun-if-changed={p}");
        format!("Some(include_bytes!({p:?}))")
    });
    let to = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("dialog.rs");
    std::fs::write(to, format!("const LIBRARY: Option<&[u8]> = {code};\n")).unwrap();
}
