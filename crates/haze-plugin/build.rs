//! The patch → engine mapping and the Studio document decoder live in the `haze` app, which is a
//! binary crate. Rather than keeping a second copy that drifts, their items are cut out of the
//! app's sources here, verbatim, and compiled against small stand-ins (`src/preset.rs`).
//! If the app changes shape, this fails the build instead of sounding different.

use std::path::PathBuf;

/// The item that starts at `indent` with `head`, plus its attributes and doc comments.
/// rustfmt guarantees it ends at the first `}` (or `;` for one-liners) at the same indent.
fn item(src: &str, file: &str, indent: &str, head: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let start = format!("{indent}{head}");
    let at = lines
        .iter()
        .position(|l| l.starts_with(&start))
        .unwrap_or_else(|| panic!("{file}: `{head}` not found, update haze-plugin/build.rs"));
    let mut first = at;
    while first > 0 {
        let above = lines[first - 1].trim_start();
        if !(above.starts_with("#[") || above.starts_with("///")) {
            break;
        }
        first -= 1;
    }
    let end = if lines[at].ends_with(';') {
        at
    } else {
        let close = if lines[at].ends_with('[') {
            format!("{indent}]")
        } else {
            format!("{indent}}}")
        };
        at + lines[at..]
            .iter()
            .position(|l| *l == close || *l == format!("{close};"))
            .unwrap_or_else(|| panic!("{file}: `{head}` has no end"))
    };
    let mut out = lines[first..=end].join("\n");
    out.push_str("\n\n");
    out
}

fn main() {
    let studio = PathBuf::from("../katana-studio/src");
    let read = |f: &str| {
        let p = studio.join(f);
        println!("cargo:rerun-if-changed={}", p.display());
        std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
            .replace("\r\n", "\n")
    };
    let (app, chain, rack) = (read("app.rs"), read("pc_chain.rs"), read("rack_ui.rs"));
    let mut out = String::new();

    for head in [
        "struct Document",
        "pub(super) struct Twin",
        "pub(super) fn twin_patch(",
        "pub(super) struct Rig",
        "pub(super) struct Dual",
        "pub(super) struct Cab",
        "fn is_default<",
        "pub(super) struct Mics",
        "pub(super) struct Ambience",
        "impl Default for Ambience",
        "pub(super) type Assets",
        "struct OldRack",
        "struct OldDelay",
        "type Parsed",
        "fn decode(",
    ] {
        out += &item(&rack, "rack_ui.rs", "", head);
    }
    for head in [
        "enum Class",
        "fn class_of(",
        "struct Part",
        "fn fx_of(",
        "pub(super) fn node_of(",
        "fn ousted(",
        "fn played(",
        "fn usual(",
        "fn reconcile(",
        "pub(super) fn end_of(",
    ] {
        out += &item(&chain, "pc_chain.rs", "", head);
    }
    out += &item(&app, "app.rs", "", "fn voicing_of_patch(");
    out += &item(&app, "app.rs", "", "pub(super) fn eq2_switch_ref(");
    out += &item(&app, "app.rs", "", "pub(super) fn eq2_pos_ref(");
    out += &item(&app, "app.rs", "", "fn voicing_of(");
    out += "impl App {\n";
    for head in [
        "fn routing(",
        "fn node_on(",
        "fn node_param(",
        "fn type_name(",
        "pub(crate) fn sync_dsp(",
    ] {
        out += &item(&app, "app.rs", "    ", head);
    }
    out += &item(&rack, "rack_ui.rs", "    ", "pub(super) fn twin_params(");
    out += &item(&chain, "pc_chain.rs", "    ", "fn parts(");
    out += &item(&chain, "pc_chain.rs", "    ", "pub(super) fn route(");
    out += "}\n";

    let dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(dir.join("studio.rs"), out).unwrap();

    // the app's global settings, read the way the app reads them
    let (pcfx, practice, t3k) = (read("pcfx.rs"), read("practice.rs"), read("t3k.rs"));
    let cut = |src: &str, file: &str, heads: &[(&str, &str)]| -> String {
        heads.iter().map(|(i, h)| item(src, file, i, h)).collect()
    };
    let pcfx = cut(
        &pcfx,
        "pcfx.rs",
        &[
            ("", "const VOICES:"),
            ("", "const VOICES_1:"),
            ("", "const KEYS:"),
            ("", "enum Fmt"),
            ("", "enum Ctl"),
            ("", "struct CardDef"),
            ("", "const CARDS:"),
            ("", "fn ctl_param("),
            ("", "fn saved("),
            ("", "fn name("),
            ("", "pub fn load("),
        ],
    );
    std::fs::write(dir.join("pcfx.rs"), pcfx).unwrap();
    let mut out = cut(
        &practice,
        "practice.rs",
        &[
            ("", "pub const CHANNELS"),
            ("", "pub const UNITY"),
            ("", "pub const USER_SLOTS"),
            ("", "pub const TABS"),
            ("", "pub fn gain("),
            ("", "pub struct PracticeCfg"),
            ("", "impl Default for PracticeCfg"),
            ("", "fn list<"),
        ],
    );
    out += "impl PracticeCfg {\n";
    out += &item(&practice, "practice.rs", "    ", "pub fn load(");
    out += "}\n";
    std::fs::write(dir.join("practice.rs"), out).unwrap();
    let t3k = cut(
        &t3k,
        "t3k.rs",
        &[
            ("", "pub struct Credit"),
            ("", "impl Credit"),
            ("", "pub fn sidecar("),
            ("", "pub fn credit("),
        ],
    );
    std::fs::write(dir.join("t3k.rs"), t3k).unwrap();
}
