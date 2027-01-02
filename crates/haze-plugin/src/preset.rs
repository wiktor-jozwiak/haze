//! A Haze library tone (patch + Studio document) turned into engine parameters and the objects
//! the engine takes over its command ring. Main thread only: allocates and reads files.

use haze_dsp::conv::{
    builtin_cab, level_by_band, load_wav, CabMix, CabShape, IrSpectrum, MicPos, CABS, CAB_SLOTS,
    USER_SLOT,
};
use haze_dsp::desk::Desk;
use haze_dsp::dual::Branch;
use haze_dsp::nam::NamAmp;
use haze_dsp::rack::{Block, Rack};
use haze_dsp::{Cmd, Params, P};
use katana_core::patch::Patch;
use katana_core::{Library, Model};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The app's own code, cut out of its sources by `build.rs`, with stand-ins for what it
/// touches of the app and its UI.
#[allow(dead_code, clippy::all)]
mod studio {
    use crate::panel::{NodeDef, Panel};
    use haze_dsp::desk::Desk;
    use haze_dsp::dual::Settings;
    use haze_dsp::rack::{Block, Kind, LIMIT};
    use haze_dsp::{conv::CabMix, conv::MicPos, Fx, Host, Params, Route, Seg, Unit, TWINS};
    use katana_core::chain::{Node, Routing};
    use katana_core::map::ParamRef;
    use katana_core::patch::Patch;
    use katana_core::Model as AmpModel;
    use serde::{Deserialize, Serialize};
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    type GearLook = ();
    enum Family {
        Drive,
        Delay,
        Reverb,
        Other,
    }
    fn look(_: Family, _: &str, _: usize) -> GearLook {}

    struct Ui;
    impl Ui {
        fn set_dsp_voicing(&self, _: i32) {}
    }

    pub struct RackState {
        pub rig: Rig,
    }
    impl RackState {
        fn has_dual(&self) -> bool {
            self.rig.dual.is_some()
        }
    }

    pub struct App {
        pub dsp: Arc<Params>,
        pub edit: Patch,
        pub panel: Panel,
        pub user_ir: bool,
        pub nam_on: bool,
        pub rack: RackState,
        pub eq2_kept: bool,
    }

    impl App {
        fn ui(&self) -> Ui {
            Ui
        }
        fn block_face<T>(&self, _: T) -> GearLook {}
    }

    pub fn open(data: Option<&Value>) -> Option<Parsed> {
        decode(data)
    }
    pub fn apply(app: &mut App) {
        app.sync_dsp()
    }
    /// The second copies of preset blocks, each with its own engine values.
    pub fn twins(app: &mut App) -> Vec<haze_dsp::Twin> {
        let copies = app.rack.rig.twins.clone();
        let twin = |t: &Twin| haze_dsp::Twin {
            id: t.id,
            fx: t.of,
            params: app.twin_params(t),
        };
        copies.iter().map(twin).collect()
    }
    /// The preset's own order of the chain, if it has one. A desk needs its place in the chain
    /// spelled out too.
    pub fn order(app: &App) -> Option<Route> {
        let rig = &app.rack.rig;
        let desk = rig.desk.is_some() || rig.dual.as_ref().is_some_and(|d| d.desk.is_some());
        (rig.order.is_some() || desk).then(|| app.route())
    }

    include!(concat!(env!("OUT_DIR"), "/studio.rs"));
}

/// `pcfx.conf`, `practice.conf`, `tuner.conf` and the TONE3000 notes: what the app applies in
/// PC mode besides the preset. Read only, never on the audio thread.
#[allow(dead_code, clippy::all)]
mod pcfx_conf {
    use haze_dsp::{Params, P};
    use std::path::Path;
    include!(concat!(env!("OUT_DIR"), "/pcfx.rs"));

    /// Every parameter `pcfx.conf` holds.
    pub fn kept() -> impl Iterator<Item = P> {
        saved()
    }
}
#[allow(dead_code, clippy::all)]
mod practice_conf {
    use haze_dsp::practice::{self as dp, KIT_GROUPS, USER};
    use std::path::Path;
    include!(concat!(env!("OUT_DIR"), "/practice.rs"));
}
#[allow(dead_code, clippy::all)]
mod t3k {
    use serde_json::Value;
    use std::path::{Path, PathBuf};
    include!(concat!(env!("OUT_DIR"), "/t3k.rs"));
}

/// The app's settings that hold for every preset, into a new instance's parameters.
pub fn settings(root: &Path, params: &Params) {
    pcfx_conf::load(root, params);
    let pr = practice_conf::PracticeCfg::load(root);
    // the mixer's mute is left out: a plugin silenced by a practice page looks broken
    params.set(P::GuitarLevel, practice_conf::gain(pr.mix[0]));
    // until the host says its tempo
    params.set(P::Bpm, pr.bpm as f32);
}

/// The parameters [`settings`] fills in that a project has to keep: the PC effects and the guitar
/// fader. The tempo is the host's.
pub fn kept() -> impl Iterator<Item = P> {
    pcfx_conf::kept().chain([P::GuitarLevel])
}

/// Concert pitch of the app's tuner, which the pitch-aware effects follow.
pub fn reference(root: &Path) -> f32 {
    let conf = std::fs::read_to_string(root.join("tuner.conf")).unwrap_or_default();
    conf.lines()
        .filter_map(|l| l.strip_prefix("ref=")?.parse::<u32>().ok())
        .rfind(|x| (430..=450).contains(x))
        .unwrap_or(440) as f32
}

/// The capture and the cabinet IR that play where a preset pins none, by file name.
pub type Global = [Option<String>; 2];

/// Their folders in the library.
const DIRS: [&str; 2] = ["nam", "irs"];

/// The ones last picked in the app, if their files are there.
pub fn global_assets(root: &Path) -> Global {
    let pr = practice_conf::PracticeCfg::load(root);
    let there = |dir: &str, name: String| {
        (!name.is_empty() && haze_dsp::stock::available(&root.join(dir).join(&name)))
            .then_some(name)
    };
    [there(DIRS[0], pr.nam), there(DIRS[1], pr.ir)]
}

/// Their files. A project may name one that this computer does not have.
fn locate(root: &Path, global: &Global, warnings: &mut Vec<String>) -> [Option<PathBuf>; 2] {
    std::array::from_fn(|i| {
        let path = root.join(DIRS[i]).join(global[i].as_ref()?);
        if haze_dsp::stock::available(&path) {
            return Some(path);
        }
        warnings.push(format!("missing file: {}", path.display()));
        None
    })
}

/// The sound without a preset: the global choice only.
pub fn global_sound(root: &Path, params: &Params, global: &Global) -> Sound {
    let mut warnings = Vec::new();
    let [nam, ir] = locate(root, global, &mut warnings);
    params.set(P::NamOn, if nam.is_some() { 1.0 } else { 0.0 });
    if ir.is_some() {
        params.set(P::CabIr, 3.0);
    } else if params.get(P::CabIr) == 3.0 {
        params.set(P::CabIr, 2.0);
    }
    Sound {
        nam,
        ir,
        warnings,
        ..Sound::default()
    }
}

/// A capture as the app loads it: its TONE3000 note says whether a cabinet is in it.
fn load_amp(path: &Path, fs: f32) -> Result<NamAmp, String> {
    let rig = t3k::credit(path).map(|c| c.has_cab());
    NamAmp::load_with(path, fs, rig)
}

/// The parts of a library tone file (`tones/<id>.json`) that make its sound.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Tone {
    #[serde(default)]
    pub name: String,
    pub model: Model,
    /// block key → bytes as hex, like the library stores them
    pub blocks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub studio: Option<Value>,
}

impl Tone {
    pub fn patch(&self) -> Result<Patch, String> {
        let mut p = Patch::new(self.model);
        for (k, v) in &self.blocks {
            if !v.is_ascii() || v.len() % 2 != 0 {
                return Err(format!("block {k}: not hex"));
            }
            let bytes = (0..v.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&v[i..i + 2], 16))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| format!("block {k}: not hex"))?;
            if let Some(i) = self.model.block_index(k) {
                p.set_block(i, &bytes);
            }
        }
        Ok(p)
    }
}

/// Tone files of the library, by name. Reads only: nothing is created.
pub fn library_tones(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(root.join("tones"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| Some((read_tone(&p).ok()?.name, p)))
        .collect();
    out.sort_by_cached_key(|(n, p)| (n.to_lowercase(), p.clone()));
    out
}

pub fn read_tone(path: &Path) -> Result<Tone, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub fn library_root() -> PathBuf {
    Library::default_root()
}

/// What a preset needs inside the engine besides its parameter values.
#[derive(Default)]
pub struct Sound {
    blocks: Vec<Block>,
    order: Option<haze_dsp::Route>,
    twins: Vec<haze_dsp::Twin>,
    nam: Option<PathBuf>,
    /// first cabinet IR: samples at the engine rate come from here
    ir: Option<PathBuf>,
    /// mic B; no file: it hears whatever A hears
    cab: Option<(Option<PathBuf>, CabMix)>,
    mics: [MicPos; 2],
    /// the mixer behind the cabinet
    desk: Option<Desk>,
    dual: Option<SecondAmp>,
    /// the curve of Tone Match, over both cabinets
    tone: Option<haze_dsp::tonematch::ToneMatch>,
    /// things the preset asks for that are not available
    pub warnings: Vec<String>,
}

/// Amp B with its capture, its IR and the mics of its cabinet.
struct SecondAmp {
    settings: haze_dsp::dual::Settings,
    nam: Option<PathBuf>,
    ir: Option<PathBuf>,
    /// mic B of its cabinet, like `Sound::cab`
    cab: Option<(Option<PathBuf>, CabMix)>,
    mics: [MicPos; 2],
    desk: Option<Desk>,
}

/// Write the preset's values into `params` and describe the rest of it.
/// `global`: what plays where the preset pins no file of its own.
pub fn apply(
    tone: &Tone,
    params: &Arc<Params>,
    root: &Path,
    global: &Global,
) -> Result<Sound, String> {
    let patch = tone.patch()?;
    let mut warnings = Vec::new();
    let (rig, assets) = studio::open(tone.studio.as_ref()).unwrap_or_else(|| {
        warnings.push("Studio document not understood: PC effects skipped".into());
        Default::default()
    });
    // the Studio document as JSON: its fields are private to the app's code
    let doc = tone.studio.as_ref().filter(|_| warnings.is_empty());
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(String::from);
    let mut file = |name: Option<String>, dir: &str| {
        let path = root.join(dir).join(name?);
        if haze_dsp::stock::available(&path) {
            return Some(path);
        }
        warnings.push(format!("missing file: {}", path.display()));
        None
    };
    // a file the preset pins wins, also when it is gone; else the global choice
    let [nam, ir] = assets;
    let free = [
        nam.is_none().then(|| global[0].clone()).flatten(),
        ir.is_none().then(|| global[1].clone()).flatten(),
    ];
    let mut missing = Vec::new();
    let [global_nam, global_ir] = locate(root, &free, &mut missing);
    let nam = match nam {
        Some(name) => file(Some(name), "nam"),
        None => global_nam,
    };
    let ir = match ir {
        Some(name) => file(Some(name), "irs"),
        None => global_ir,
    };
    let cab = doc.and_then(|d| d.get("cab")).and_then(|c| {
        let mix: CabMix = serde_json::from_value(c.get("mix")?.clone()).ok()?;
        let second = match text(c.get("ir")) {
            Some(name) if !name.is_empty() => Some(file(Some(name), "irs")?),
            _ => None,
        };
        Some((second, mix))
    });
    let mics = ["a", "b"].map(|k| {
        doc.and_then(|d| d.get("mics")?.get(k))
            .and_then(|v| serde_json::from_value::<MicPos>(v.clone()).ok())
            .unwrap_or_default()
    });
    let curve = rig.tone_match.clone();
    let desk = rig.desk;
    // the room is always written: the last preset's must not carry over
    let room = |k: &str, usual: u64| {
        let v = doc.and_then(|d| d.get("room")?.get(k)?.as_u64());
        v.unwrap_or(usual) as f32 * 0.01
    };
    params.set(P::RoomMix, room("mix", 0));
    params.set(P::RoomSize, room("size", 40));
    let dual = doc.and_then(|d| d.get("dual")).and_then(|d| {
        let settings = serde_json::from_value(d.get("settings")?.clone()).ok()?;
        let cab = d.get("cab").and_then(|c| {
            let mix: CabMix = serde_json::from_value(c.get("mix")?.clone()).ok()?;
            let second = match text(c.get("ir")) {
                Some(name) if !name.is_empty() => Some(file(Some(name), "irs")?),
                _ => None,
            };
            Some((second, mix))
        });
        let mics = ["a", "b"].map(|k| {
            d.get("mics")
                .and_then(|m| m.get(k))
                .and_then(|v| serde_json::from_value::<MicPos>(v.clone()).ok())
                .unwrap_or_default()
        });
        Some(SecondAmp {
            settings,
            nam: file(text(d.get("nam")), "nam"),
            ir: file(text(d.get("ir")), "irs"),
            cab,
            mics,
            desk: rig.dual.as_ref().and_then(|d| d.desk),
        })
    });

    let mut app = studio::App {
        dsp: params.clone(),
        edit: patch,
        panel: crate::panel::Panel::for_model(tone.model),
        user_ir: ir.is_some(),
        nam_on: nam.is_some(),
        rack: studio::RackState { rig },
        eq2_kept: false,
    };
    studio::apply(&mut app);
    let order = studio::order(&app);
    let twins = studio::twins(&mut app);
    let blocks = doc
        .and_then(|d| d.get("blocks"))
        .and_then(|b| serde_json::from_value::<Vec<Block>>(b.clone()).ok())
        .unwrap_or_default();
    // version 1 documents (delays only) have no `Block` list in JSON
    if doc.is_some_and(|d| d.get("version").and_then(Value::as_u64) == Some(1)) {
        warnings.push("old Studio document: extra delays skipped (save it again in Haze)".into());
    }
    warnings.extend(missing);
    Ok(Sound {
        blocks,
        order,
        twins,
        nam,
        ir,
        cab,
        mics,
        desk,
        dual,
        tone: curve,
        warnings,
    })
}

fn ir_samples(path: &Path, fs: f32) -> Result<Vec<f32>, String> {
    let mut x = load_wav(path, fs, Some(8192))?;
    level_by_band(&mut x, fs);
    Ok(x)
}

/// The engine objects of a preset at sample rate `fs`, plus the latency they and the cabinet add.
pub struct Built {
    pub cmds: Vec<Cmd>,
    pub latency: u32,
    pub warnings: Vec<String>,
}

/// Mic B of a cabinet with the samples of its file. One that cannot be read leaves it out.
fn second_mic(
    cab: &Option<(Option<PathBuf>, CabMix)>,
    fs: f32,
    warnings: &mut Vec<String>,
) -> Option<(CabMix, Option<Vec<f32>>)> {
    let (path, mix) = cab.as_ref()?;
    let Some(p) = path else {
        return Some((*mix, None));
    };
    match ir_samples(p, fs) {
        Ok(x) => Some((*mix, Some(x))),
        Err(e) => {
            warnings.push(format!("{}: {e}", p.display()));
            None
        }
    }
}

/// The cabinet responses as the preset's mics hear them: the user IR (slot 3) and, once a mic
/// has moved or a second one is there, the built-in slots too. `was_shaped` puts them back.
fn cabinets(
    sound: &Sound,
    fs: f32,
    params: &Params,
    was_shaped: &mut bool,
    cmds: &mut Vec<Cmd>,
    warnings: &mut Vec<String>,
) {
    let shape = CabShape {
        mics: sound.mics,
        second: second_mic(&sound.cab, fs, warnings),
        solo: 0,
        tone: sound.tone.clone(),
        desk: sound.desk,
    };
    let shaped = shape.shaped();
    let mut send = |slot: usize, a: &[f32], name: &str| {
        let (a, b) = shape.pair(a, fs);
        cmds.push(Cmd::SetIr(slot, Box::new(IrSpectrum::new(&a, name))));
        if let Some(b) = b {
            cmds.push(Cmd::SetIrB(0, slot, Box::new(IrSpectrum::new(&b, name))));
        }
    };

    if let Some(path) = &sound.ir {
        match ir_samples(path, fs) {
            Ok(a) => send(USER_SLOT, &a, "preset"),
            Err(e) => {
                warnings.push(format!("{}: {e}", path.display()));
                params.set(P::CabIr, 2.0);
            }
        }
    }
    if shaped || *was_shaped {
        for (k, name) in CABS.iter().enumerate() {
            send(CAB_SLOTS[k], &builtin_cab(k, fs), name);
        }
    }
    *was_shaped = shaped;
    // without a desk too: the last preset's goes away
    let second = shape.second.is_some();
    cmds.push(Cmd::SetDesk(0, shape.desk, second, 0));
}

pub fn build(
    sound: &Sound,
    fs: f32,
    params: &Params,
    was_routed: &mut bool,
    was_shaped: &mut bool,
) -> Built {
    let mut warnings = Vec::new();
    let mut cmds = Vec::new();
    let routed = sound.order.is_some();
    cmds.push(Cmd::SetRack(if routed || *was_routed {
        Rack::prepare_twinned(
            fs,
            &sound.blocks,
            &sound.twins,
            sound.order.as_ref(),
            params,
        )
    } else {
        Rack::prepare(fs, &sound.blocks)
    }));
    *was_routed = routed;

    cabinets(sound, fs, params, was_shaped, &mut cmds, &mut warnings);

    let load = |path: &Option<PathBuf>, warnings: &mut Vec<String>| {
        let path = path.as_ref()?;
        load_amp(path, fs)
            .map_err(|e| warnings.push(format!("{}: {e}", path.display())))
            .ok()
    };
    let nam = load(&sound.nam, &mut warnings);
    let full_rig = nam.as_ref().is_some_and(NamAmp::full_rig);
    let nam_latency = nam.as_ref().map_or(0.0, NamAmp::latency);
    cmds.push(Cmd::SetNam(nam.map(Box::new)));

    let dual = sound.dual.as_ref().map(|d| {
        let amp = load(&d.nam, &mut warnings);
        let shape = CabShape {
            mics: d.mics,
            second: second_mic(&d.cab, fs, &mut warnings),
            solo: 0,
            tone: sound.tone.clone(),
            desk: d.desk,
        };
        Box::new(Branch::shaped(
            fs,
            d.settings,
            [true, true],
            amp,
            d.ir.as_deref(),
            &shape,
        ))
    });
    cmds.push(Cmd::SetDual(dual));

    let cab = params.on(P::CabOn) && !full_rig;
    let latency = nam_latency.round() as u32
        + if cab { haze_dsp::conv::B as u32 } else { 0 }
        + haze_dsp::blocks::limiter_latency(fs) as u32;
    Built {
        cmds,
        latency,
        warnings,
    }
}

#[cfg(test)]
mod desk_tests {
    use super::*;

    #[test]
    fn a_desk_and_a_stock_cabinet_reach_the_engine() {
        let desk = Desk {
            room_size: 70,
            ..Desk::default()
        };
        let stock = haze_dsp::stock::file_name(0);
        let mut tone = Tone {
            name: "desk".into(),
            model: Model::Gen3,
            blocks: BTreeMap::new(),
            studio: Some(serde_json::json!({
                "version": 2,
                "blocks": [],
                "ir": stock,
                "cab": {"ir": "", "mix": CabMix::default()},
                "desk": desk,
            })),
        };
        let params = Arc::new(Params::default());
        let (mut routed, mut shaped) = (false, false);
        let mut cmds = |tone: &Tone| {
            let root = Path::new("/nonexistent");
            let sound = apply(tone, &params, root, &Global::default()).unwrap();
            assert!(sound.warnings.is_empty(), "{:?}", sound.warnings);
            build(&sound, 48_000.0, &params, &mut routed, &mut shaped).cmds
        };
        let with = cmds(&tone);
        let count = |cmds: &[Cmd], f: fn(&Cmd) -> bool| cmds.iter().filter(|c| f(c)).count();
        assert_eq!(
            count(&with, |c| matches!(c, Cmd::SetIrB(0, ..))),
            CABS.len() + 1
        );
        assert!(with
            .iter()
            .any(|c| matches!(c, Cmd::SetDesk(0, Some(d), true, 0) if d.room_size == 70)));
        // the next preset has none
        tone.studio = None;
        let without = cmds(&tone);
        assert_eq!(count(&without, |c| matches!(c, Cmd::SetIrB(..))), 0);
        assert_eq!(
            count(&without, |c| matches!(c, Cmd::SetDesk(0, None, ..))),
            1
        );
    }
}

#[cfg(test)]
mod mic_tests {
    use super::*;

    #[test]
    fn mics_and_room_of_a_preset_reach_the_engine() {
        let params = Arc::new(Params::default());
        let mut tone = Tone {
            name: "mics".into(),
            model: Model::Gen3,
            blocks: BTreeMap::new(),
            studio: Some(serde_json::json!({
                "version": 2,
                "blocks": [],
                "mics": {"a": {"pos": 80, "dist": 12}},
                "room": {"mix": 30, "size": 70},
            })),
        };
        let (mut routed, mut shaped) = (false, false);
        let mut irs = |tone: &Tone| {
            let sound =
                apply(tone, &params, Path::new("/nonexistent"), &Global::default()).unwrap();
            let built = build(&sound, 48_000.0, &params, &mut routed, &mut shaped);
            let n = built
                .cmds
                .iter()
                .filter(|c| matches!(c, Cmd::SetIr(..)))
                .count();
            (n, (params.get(P::RoomMix) * 100.0).round() as i32)
        };
        assert_eq!(irs(&tone), (CABS.len(), 30));
        tone.studio = None;
        // the stock responses go back once, and the room is off again
        assert_eq!(irs(&tone), (CABS.len(), 0));
        assert_eq!(irs(&tone), (0, 0));
        // the curve of a Tone Match changes the responses too, without any other mic
        let bands = [30; haze_dsp::tonematch::BANDS];
        tone.studio = Some(serde_json::json!({
            "version": 2,
            "blocks": [],
            "tone_match": {"bands": bands, "amount": 100, "name": "riff.wav"},
        }));
        assert_eq!(irs(&tone), (CABS.len(), 0));
    }
}
