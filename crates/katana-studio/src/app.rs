//! Application state and UI binding. Runs on the UI thread only.

#[path = "gear_look.rs"]
mod gear_look;
pub(crate) use gear_look::STOCK_CAB;
#[path = "pc_chain.rs"]
mod pc_chain;
#[path = "rack_ui.rs"]
mod rack_ui;
#[path = "studio.rs"]
mod studio;
#[path = "tone_match.rs"]
mod tone_match;
use crate::history::History;
use crate::panel::{group_of, NodeDef, Panel, STATUS};
use crate::{
    BlockChip, Essential, MainWindow, NavItem, Opt, ParamRow, Pedal, PedalFinish, PedalKnob, Slot,
    TemplateRow, ToneRow, T,
};
use katana_core::chain::{self, Node, Routing, PATTERN_NAMES};
use katana_core::map::{amp_name, ParamRef, AMP_PANEL};
use katana_core::patch::{Led, Patch, GEN3_AMP_FAMILY};
use katana_core::sysex::SLOT_LABELS;
use katana_core::Model as AmpModel;
use katana_core::{Library, SetlistKind};
use katana_midi::{Cmd, Device, Event};
use slint::platform::WindowEvent;
use slint::winit_030::{
    winit::event::WindowEvent as NativeWindowEvent, EventResult, WinitWindowAccessor,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
#[cfg(test)]
pub(crate) use studio::midi_in;

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

enum Popup {
    Param(ParamRef),
    /// TYPE of the block open in the inspector
    Type,
    /// audio device lists shown in the picker (value = index + 1, 0 = none / system)
    AudioIn(Vec<haze_dsp::DeviceInfo>),
    AudioOut(Vec<haze_dsp::DeviceInfo>),
    /// which input of the picked interface carries the guitar (value 0 = auto, 1.. = input)
    AudioCh,
    /// tuner string set (value = index into TUNINGS)
    Tuning,
}

/// Audio device choice, kept next to the library: `in=…`, `ch=…` (1-based, empty = auto),
/// `out=…`, `buffer=…`, `rate=…`.
fn load_audio_cfg(root: &std::path::Path) -> haze_dsp::Config {
    let mut c = haze_dsp::Config::default();
    for l in std::fs::read_to_string(root.join("audio.conf"))
        .unwrap_or_default()
        .lines()
    {
        match l.split_once('=') {
            Some(("in", v)) if !v.is_empty() => c.input = Some(v.to_string()),
            Some(("ch", v)) => {
                c.channel = v.parse::<usize>().ok().filter(|n| *n >= 1).map(|n| n - 1)
            }
            Some(("out", v)) if !v.is_empty() => c.output = Some(v.to_string()),
            Some(("buffer", v)) => c.buffer = v.parse().unwrap_or(c.buffer),
            Some(("rate", v)) => c.rate = v.parse().unwrap_or(c.rate),
            _ => {}
        }
    }
    c
}

/// Interface preferences (`ui.conf`).
#[derive(Clone)]
struct UiCfg {
    /// size in percent: 100, 125, 150
    scale: i32,
    /// library sort order 0..3
    sort: i32,
    /// look: 0 Studio, 1 Katana panel (`T.skin`)
    skin: i32,
    /// container pedals named by effect (true) or by slot
    effect_names: bool,
    gear_pedals: bool,
    /// help line over the signal chain
    hints: bool,
    /// input and output level of the PC engine, dB from where it starts
    gains: [f32; 2],
    /// favourites of the gear browser
    favs: std::collections::BTreeSet<String>,
}

impl Default for UiCfg {
    fn default() -> Self {
        UiCfg {
            scale: 100,
            sort: 0,
            skin: 0,
            effect_names: true,
            gear_pedals: false,
            hints: true,
            gains: [0.0; 2],
            favs: Default::default(),
        }
    }
}

/// Range of the input and the output fader, dB; and what an output of 0 is for the engine.
const GAINS: [(f32, f32); 2] = [(-24.0, 24.0), (-30.0, 18.0)];
const OUT_ZERO: f32 = -18.0;

fn load_ui_cfg(root: &std::path::Path) -> UiCfg {
    let mut c = UiCfg::default();
    for l in std::fs::read_to_string(root.join("ui.conf"))
        .unwrap_or_default()
        .lines()
    {
        match l.split_once('=') {
            Some(("scale", v)) => {
                c.scale = v
                    .parse()
                    .ok()
                    .filter(|x| [100, 125, 150].contains(x))
                    .unwrap_or(100)
            }
            Some(("sort", v)) => {
                c.sort = v.parse().ok().filter(|x| (0..3).contains(x)).unwrap_or(0)
            }
            Some(("skin", v)) => {
                c.skin = v.parse().ok().filter(|x| (0..2).contains(x)).unwrap_or(0)
            }
            Some(("pedals", v)) => c.gear_pedals = v == "gear",
            Some(("names", v)) => c.effect_names = v != "slot",
            Some(("hints", v)) => c.hints = v != "0",
            Some((k @ ("in" | "out"), v)) => {
                let i = (k == "out") as usize;
                let v = v.parse().ok().filter(|v: &f32| v.is_finite());
                c.gains[i] = v.map_or(0.0, |v| v.clamp(GAINS[i].0, GAINS[i].1));
            }
            Some(("fav", v)) => {
                c.favs.insert(v.to_string());
            }
            _ => {}
        }
    }
    c
}

fn save_ui_cfg(root: &std::path::Path, c: &UiCfg) {
    let txt = format!(
        "scale={}\nsort={}\nskin={}\nnames={}\nhints={}\npedals={}\nin={}\nout={}\n",
        c.scale,
        c.sort,
        c.skin,
        if c.effect_names { "effect" } else { "slot" },
        c.hints as i32,
        if c.gear_pedals { "gear" } else { "standard" },
        c.gains[0],
        c.gains[1]
    );
    let favs: String = c.favs.iter().map(|f| format!("fav={f}\n")).collect();
    let _ = std::fs::write(root.join("ui.conf"), txt + &favs);
}

use crate::practice::PracticeCfg;

fn voicing_of_patch(p: &Patch) -> i32 {
    if p.model() == AmpModel::Gen3 {
        let var = p.value("AMP", "PRMID_PATCH_AMP_PREAMP_VARIATION") != 0;
        return match p.amp_type() {
            0 => 0,        // ACOUSTIC
            1 if var => 2, // CLEAN VARIATION
            1 => 1,        // CLEAN
            2 if var => 3, // PUSHED VARIATION
            2 => 2,        // PUSHED
            3 => 3,        // CRUNCH
            4 => 4,        // LEAD
            5 if var => 6, // BROWN VARIATION
            5 => 5,        // BROWN
            _ => 1,
        };
    }
    voicing_of(p.amp_type())
}

pub(super) fn eq2_switch_ref(model: AmpModel) -> Option<ParamRef> {
    match model {
        AmpModel::Mk2 => ParamRef::find_in(model, "Eq(2)", katana_core::map::Key::Prm("PRM_EQ_SW")),
        AmpModel::Gen3 => ParamRef::find_in(
            model,
            "EQ_EACH(2)",
            katana_core::map::Key::Prm("PRMID_PATCH_EQ_EACH_SW"),
        ),
    }
}

pub(super) fn eq2_pos_ref(model: AmpModel) -> Option<ParamRef> {
    match model {
        AmpModel::Mk2 => ParamRef::find_in(
            model,
            "Patch_1",
            katana_core::map::Key::Prm("PRM_POSITION_EQ2"),
        ),
        AmpModel::Gen3 => ParamRef::find_in(
            model,
            "EQ_EACH(2)",
            katana_core::map::Key::Prm("PRMID_PATCH_EQ_EACH_POSITION"),
        ),
    }
}

/// DSP voicing (`haze_dsp::blocks::VOICINGS`) of a preamp TYPE value: the five panel types
/// and their variations, and the 26 models Tone Studio can put in a patch.
fn voicing_of(v: i16) -> i32 {
    match v {
        // ACOUSTIC
        1 | 28 => 0,
        // NATURAL CLEAN, CLEAN, CLEAN TWIN
        0 | 8 | 9 => 1,
        // CLEAN VARIATION, COMBO CRUNCH, PRO CRUNCH, DELUXE CRUNCH, VO DRIVE
        29 | 2 | 10 | 12 | 13 => 2,
        // CRUNCH (+VAR), STACK CRUNCH, VO LEAD, MATCH DRIVE, BG DRIVE, MS1959 I / I+II, CUSTOM
        11 | 30 | 3 | 14 | 15 | 17 | 18 | 19 | 25 => 3,
        // LEAD (+VAR), HiGAIN STACK, POWER DRIVE, BG LEAD, T-AMP LEAD
        24 | 31 | 4 | 5 | 16 | 22 => 4,
        // BROWN, R-FIER VINTAGE
        23 | 20 => 5,
        // BROWN VARIATION, EXTREME LEAD, CORE METAL, R-FIER MODERN
        32 | 6 | 7 | 21 => 6,
        _ => 1,
    }
}

/// Tuner page settings (`tuner.conf`) and readout state.
struct TunerUi {
    /// index into `haze_dsp::tuner::TUNINGS`
    tuning: usize,
    /// A4 in Hz
    reference: i32,
    chromatic: bool,
    /// Neck page: key (pitch class, 0 = C) and index into `neck::SCALES`
    key: i32,
    scale: usize,
    /// MIDI note lit on the neck (to skip unchanged model writes)
    live: Option<i32>,
    /// strobe phase 0..1
    strobe: f32,
    /// per string: estimates in a row within ±2 cents, and "tuned" once held ~0.5 s
    hold: Vec<u32>,
    tuned: Vec<bool>,
    /// string shown as active in the strings row (to skip unchanged model writes)
    shown: Option<usize>,
    /// last needle value, for the strobe between estimates
    needle: Option<f32>,
    /// needle as drawn: glides toward `needle` every 30 Hz frame, between the 15 Hz estimates
    drawn: Option<f32>,
}

impl TunerUi {
    fn load(root: &std::path::Path) -> Self {
        let mut t = TunerUi {
            tuning: 0,
            reference: 440,
            chromatic: false,
            key: 9,
            scale: 0,
            live: None,
            strobe: 0.0,
            hold: vec![],
            tuned: vec![],
            shown: None,
            needle: None,
            drawn: None,
        };
        for l in std::fs::read_to_string(root.join("tuner.conf"))
            .unwrap_or_default()
            .lines()
        {
            match l.split_once('=') {
                Some(("tuning", v)) => {
                    t.tuning = v
                        .parse()
                        .ok()
                        .filter(|x| *x < haze_dsp::tuner::TUNINGS.len())
                        .unwrap_or(0)
                }
                Some(("ref", v)) => {
                    t.reference = v
                        .parse()
                        .ok()
                        .filter(|x| (430..=450).contains(x))
                        .unwrap_or(440)
                }
                Some(("chromatic", v)) => t.chromatic = v == "1",
                Some(("key", v)) => {
                    t.key = v.parse().ok().filter(|x| (0..12).contains(x)).unwrap_or(9)
                }
                Some(("scale", v)) => {
                    t.scale = v
                        .parse()
                        .ok()
                        .filter(|x| *x < crate::neck::SCALES.len())
                        .unwrap_or(0)
                }
                _ => {}
            }
        }
        t.reset_strings();
        t
    }

    fn save(&self, root: &std::path::Path) {
        let _ = std::fs::write(
            root.join("tuner.conf"),
            format!(
                "tuning={}\nref={}\nchromatic={}\nkey={}\nscale={}\n",
                self.tuning, self.reference, self.chromatic as i32, self.key, self.scale
            ),
        );
    }

    fn reset_strings(&mut self) {
        let n = haze_dsp::tuner::TUNINGS[self.tuning].strings.len();
        self.hold = vec![0; n];
        self.tuned = vec![false; n];
        self.shown = None;
    }

    fn strings_model(&self) -> ModelRc<crate::TunerString> {
        let t = &haze_dsp::tuner::TUNINGS[self.tuning];
        let rows: Vec<crate::TunerString> = t
            .strings
            .iter()
            .enumerate()
            .map(|(i, &m)| crate::TunerString {
                note: s(haze_dsp::tuner::note_name(m)),
                active: self.shown == Some(i),
                tuned: self.tuned[i],
            })
            .collect();
        ModelRc::new(VecModel::from(rows))
    }

    fn push_settings(&mut self, ui: &MainWindow) {
        ui.set_tuner_tuning_name(s(haze_dsp::tuner::TUNINGS[self.tuning].name));
        ui.set_tuner_reference(self.reference);
        ui.set_tuner_chromatic(self.chromatic);
        ui.set_tuner_strings(self.strings_model());
        self.push_neck(ui);
    }

    fn neck_dot(&self, p: &crate::neck::Pos) -> crate::NeckDot {
        crate::NeckDot {
            string: p.string as i32,
            fret: p.fret,
            degree: p.degree.map_or(-1, |d| d as i32),
            label: s(haze_dsp::tuner::note_name(p.midi)),
            deg: s(crate::neck::degree_name(p.midi, self.key)),
        }
    }

    /// Strings, key, scale dots; clears the played note (a fresh estimate puts it back).
    fn push_neck(&mut self, ui: &MainWindow) {
        use crate::neck::{scale_positions, SCALES};
        let t = &haze_dsp::tuner::TUNINGS[self.tuning];
        let names: Vec<SharedString> = t
            .strings
            .iter()
            .map(|&m| s(haze_dsp::tuner::note_name(m)))
            .collect();
        let dots: Vec<crate::NeckDot> = scale_positions(t.strings, self.key, &SCALES[self.scale])
            .iter()
            .map(|p| self.neck_dot(p))
            .collect();
        ui.set_neck_strings(ModelRc::new(VecModel::from(names)));
        ui.set_neck_dots(ModelRc::new(VecModel::from(dots)));
        ui.set_neck_key(self.key);
        let scales: Vec<SharedString> = SCALES.iter().map(|x| s(x.name)).collect();
        ui.set_neck_scales(ModelRc::new(VecModel::from(scales)));
        ui.set_neck_scale_index(self.scale as i32);
        let notes: Vec<crate::NeckNote> = crate::neck::scale_notes(self.key, &SCALES[self.scale])
            .iter()
            .map(|&(pc, deg)| crate::NeckNote {
                name: s(haze_dsp::tuner::note_name(pc)),
                deg: s(deg),
                pc,
            })
            .collect();
        ui.set_neck_notes(ModelRc::new(VecModel::from(notes)));
        self.live = None;
        ui.set_neck_live(ModelRc::default());
        ui.set_neck_live_pc(-1);
    }

    /// Light every position of `midi` on the neck (None: nothing). Writes only on a change.
    fn neck_live(&mut self, ui: &MainWindow, midi: Option<i32>) {
        if self.live == midi {
            return;
        }
        self.live = midi;
        ui.set_neck_live_pc(midi.map_or(-1, |m| m.rem_euclid(12)));
        let rows: Vec<crate::NeckDot> = match midi {
            Some(m) => crate::neck::note_positions(
                haze_dsp::tuner::TUNINGS[self.tuning].strings,
                self.key,
                &crate::neck::SCALES[self.scale],
                m,
            )
            .iter()
            .map(|p| self.neck_dot(p))
            .collect(),
            None => vec![],
        };
        ui.set_neck_live(ModelRc::new(VecModel::from(rows)));
    }
}

/// Push one tuner estimate to the UI. Footer properties always; the Tuner (4) and Neck (7)
/// pages' only while they show.
fn tuner_readout(tu: &mut TunerUi, ui: &MainWindow, p: Option<haze_dsp::Pitch>, page: i32) {
    use haze_dsp::tuner::{nearest_string, TUNINGS};
    let Some(p) = p else {
        if ui.get_tuner_active() {
            ui.set_tuner_active(false);
        }
        tu.needle = None;
        tu.hold.iter_mut().for_each(|h| *h = 0);
        if page == 7 {
            tu.neck_live(ui, None);
        }
        return;
    };
    ui.set_tuner_active(true);
    ui.set_tuner_note(s(p.note));
    ui.set_tuner_octave(p.octave);
    ui.set_tuner_cents(p.cents);
    if page == 7 {
        tu.neck_live(ui, Some(p.midi));
    }
    if page != 4 {
        tu.needle = None;
        return;
    }
    let t = &TUNINGS[tu.tuning];
    let i = nearest_string(t, p.midi_f);
    let target = t.strings[i];
    let needle = if tu.chromatic {
        p.cents
    } else {
        (p.midi_f - target as f32) * 100.0
    };
    tu.needle = Some(needle);
    // a new note (or a jump to another string) snaps; small moves glide in `meter_frame`
    if tu.drawn.is_none_or(|d| (d - needle).abs() > 30.0) {
        tu.drawn = Some(needle);
        ui.set_tuner_needle(needle);
    }
    ui.set_tuner_hz(p.hz);
    if !tu.chromatic {
        ui.set_tuner_target(s(format!(
            "{}{}",
            haze_dsp::tuner::note_name(target),
            target.div_euclid(12) - 1
        )));
        ui.set_tuner_target_hz(tu.reference as f32 * 2f32.powf((target as f32 - 69.0) / 12.0));
        for (k, h) in tu.hold.iter_mut().enumerate() {
            *h = if k == i && needle.abs() < 2.0 {
                *h + 1
            } else {
                0
            };
        }
        let newly = tu.hold[i] >= 8 && !tu.tuned[i];
        if newly {
            tu.tuned[i] = true;
        }
        if newly || tu.shown != Some(i) {
            tu.shown = Some(i);
            ui.set_tuner_strings(tu.strings_model());
        }
    }
}

/// Katana panel look: a block takes the colour its button lights on the amp (green / red /
/// yellow memory), blocks without one stay graphite.
fn katana_hue(mem: Option<usize>) -> slint::Color {
    match mem {
        Some(0) => slint::Color::from_rgb_u8(0x2f, 0x7d, 0x4a),
        Some(1) => slint::Color::from_rgb_u8(0xa5, 0x2a, 0x33),
        Some(_) => slint::Color::from_rgb_u8(0xb8, 0x90, 0x1f),
        None => slint::Color::from_rgb_u8(0x3a, 0x3c, 0x40),
    }
}

fn save_audio_cfg(root: &std::path::Path, c: &haze_dsp::Config) {
    let txt = format!(
        "in={}\nch={}\nout={}\nbuffer={}\nrate={}\n",
        c.input.as_deref().unwrap_or(""),
        c.channel.map_or(String::new(), |n| (n + 1).to_string()),
        c.output.as_deref().unwrap_or(""),
        c.buffer,
        c.rate
    );
    let _ = std::fs::write(root.join("audio.conf"), txt);
}

/// Header label of the guitar input: card plus the input number when one is fixed.
fn input_label(name: Option<&str>, ch: Option<usize>) -> String {
    let card = dev_label(name, "None (DI)");
    match (name, ch) {
        (Some(n), Some(c)) if n != "default" => format!("{card} · in {}", c + 1),
        _ => card,
    }
}

/// After the current callback returns: hiding inside close-requested would race its own answer.
fn hide_window() {
    Timer::single_shot(Duration::ZERO, || {
        with_app(|a| {
            let _ = a.ui().hide();
        })
    });
}

/// What waits behind the "unsaved changes" dialog.
enum Pending {
    /// open this tone (and send it to the amp when `audition` and connected)
    Tone { id: String, audition: bool },
    /// the window was asked to close
    Close,
    /// closing, and the recorder holds takes that are not on disk
    Takes,
}

/// What the Undo button of a toast does.
enum UndoOp {
    /// not an undo: the "Get" button of the new-version toast
    Update,
    Trash(katana_core::Trashed),
    Song {
        set: String,
        tone: String,
        pos: usize,
    },
    /// Unsaved edits the amp dropped when it switched channel: reopen them and send them back.
    Edits {
        id: String,
        edit: Box<Patch>,
    },
}

/// Short header label of a cpal device name.
fn dev_label(name: Option<&str>, none: &str) -> String {
    match name {
        None => none.to_string(),
        Some("default") => "System default".to_string(),
        Some(n) if haze_dsp::asio::is_asio(Some(n)) => {
            n.replacen(haze_dsp::asio::PREFIX, "ASIO: ", 1)
        }
        Some(n) => {
            let c = n.split_once("CARD=").map_or(n, |x| x.1);
            c.split(',').next().unwrap_or(c).to_string()
        }
    }
}

pub struct App {
    ui: slint::Weak<MainWindow>,
    lib: Library,
    dev: Device,
    /// Editor panel of the edited patch's model (MkII or Gen 3).
    panel: Panel,
    /// MkII panel: the starter rigs are built on it whatever amp is connected.
    mk2: Panel,
    /// Model of the connected amp.
    amp_model: Option<AmpModel>,

    nav_sel: String,
    query: String,
    visible: Vec<String>,
    rows: Rc<VecModel<ToneRow>>,

    sel: Option<String>,
    /// Recently selected tone ids, newest first (session only).
    recent: Vec<String>,
    edit: Patch,
    saved: Patch,
    /// undo/redo of `edit`; reset when another tone (or the other A/B snapshot) comes up
    hist: History<Patch>,
    rack: rack_ui::Editor,
    /// `edit` is the patch of a second copy of a block just now (`insp_edit`)
    in_twin: bool,
    /// gear on the stage of PC mode, and the rows of its signal strip
    stage: pc_chain::Stage,
    /// stamps for the two histories, so PC mode undoes their steps in the order they were made
    step: u64,
    /// stamp shared by everything one gesture changes
    joint: Option<u64>,
    /// the engine runs an order of the user's own (the last rack it took was built for one)
    rack_routed: bool,
    /// the order of that rack
    rack_route: Option<haze_dsp::Route>,
    /// faders of the desk behind cabinet A or B the engine has not got yet
    pub(crate) desk_edit: [bool; 2],
    /// the engine plays cabinet A through a desk
    pub(crate) desk_live: bool,
    /// EQ 2 was on since the preset was opened: it keeps its place on the strip when bypassed
    eq2_kept: bool,
    /// units of the strip while something is dragged over it
    drag_units: Option<f32>,
    /// what each row of `slots` shows
    placed: Vec<pc_chain::Item>,
    slots: Rc<VecModel<crate::ChainSlot>>,
    idle_slots: Rc<VecModel<crate::ChainSlot>>,
    /// undo/redo of the A/B snapshot that is not on screen (swapped in with it)
    hist_other: History<Patch>,
    /// a navigation or window close held back until the user decides about unsaved edits
    pending_nav: Option<Pending>,
    /// what the toast's Undo button does
    undo_op: Option<UndoOp>,
    /// earlier trash records still undoable (a second delete must not replace the first)
    undo_older: Vec<UndoOp>,
    live: Option<String>,

    connected: bool,
    slot_names: Vec<String>,
    cur_slot: u8,
    /// The amp switched channel: the next edit-buffer read opens that channel in the editor.
    follow_amp: bool,
    /// Knob turns from the amp applied but not drawn yet (one redraw per event-loop turn).
    remote_dirty: bool,
    /// audition of the gear browser, its favourites and search
    pub(crate) heard: pc_chain::Heard,
    heard_gen: u64,
    favs: std::collections::BTreeSet<String>,
    gear_query: String,
    gear_fav_only: bool,

    /// signal flow currently shown on the pedalboard
    layout: Vec<Node>,
    pedals: Rc<VecModel<Pedal>>,
    insp: Option<Node>,
    insp_section: usize,
    insp_rows: Vec<ParamRef>,
    popup: Option<Popup>,
    /// slot write waiting for its pre-write backup read
    pending_write: Option<(u8, Patch, String)>,
    toast_timer: Timer,
    /// HARDWARE (Katana USB-MIDI) vs STANDALONE (PC DSP engine). Edits reach the amp only in HARDWARE.
    hw: bool,
    /// library tone filter: "", a style ("clean", "crunch", "hi-gain", "ambient", "lead")
    /// or "#name" for a user tag
    tag: String,
    /// library order (All / Favorites): 0 name, 1 recently edited, 2 amp
    sort: i32,
    /// interface size in percent, on top of the system scale `os_scale`
    ui_scale: i32,
    /// Settings > Appearance (`ui.conf`)
    skin: i32,
    effect_names: bool,
    gear_pedals: bool,
    hints: bool,
    /// input and output level of the PC engine, dB from where it starts
    gains: [f32; 2],
    os_scale: f32,
    /// A/B compare: the snapshot not on screen, and which slot is on screen (0 = A, 1 = B)
    ab_other: Option<Patch>,
    ab_slot: i32,
    // ---- standalone PC DSP engine
    dsp: Arc<haze_dsp::Params>,
    engine: Option<haze_dsp::Engine>,
    audio_cfg: haze_dsp::Config,
    /// recorder and MIDI learn of PC mode (studio.rs)
    studio: studio::StudioUi,
    tuner: Option<haze_dsp::Tuner>,
    tu: TunerUi,
    /// PC FX page model, built on the first visit
    pcfx: Option<crate::pcfx::PcFxUi>,
    pr: PracticeCfg,
    /// Practice page models (mixer strips, drum grid, meters)
    prui: Option<crate::practice::PracticeUi>,
    /// practice.conf is written a moment after the last change (fader drags fire per move)
    pr_save: Timer,
    di_on: bool,
    meter_timer: Timer,
    meter_tick: u32,
    clip_hold: [u32; 2],
    // ---- practice suite
    /// looper memory handed to the current engine instance (frames), 0 = none yet
    loop_frames: usize,
    /// looper track the buttons act on (0 = the loop, 1 and 2 overdub on top) and which of
    /// tracks 2 / 3 already have memory in the engine
    loop_track: usize,
    track_mem: [bool; 2],
    /// a loop export was asked for and the audio thread has not handed the copy back yet
    loop_export_wait: bool,
    /// a Tone Match that is listening (tone_match.rs)
    listening: Option<tone_match::Listening>,
    /// Tone Match may choose the cabinet and its microphones too
    match_cab: bool,
    /// a user cabinet .wav sits in IR slot 3 and overrides the voicing's cab
    user_ir: bool,
    /// NAM and IR files in the engine now (what "Pin" records), and whether the open preset
    /// asked for them; `nam_gen` drops a capture that finishes loading too late
    pub(crate) current_asset: [Option<std::path::PathBuf>; 2],
    pub(crate) from_pin: [bool; 2],
    pub(crate) nam_gen: u64,
    /// samples of the user IR and of the preset's second one (levelled, engine rate),
    /// whether the engine holds their mix, and which one is soloed (0 = both)
    pub(crate) cab_a: Option<(String, Vec<f32>)>,
    pub(crate) cab_b: Option<(std::path::PathBuf, Vec<f32>)>,
    pub(crate) cab_blended: bool,
    /// the engine's built-in cabinet slots hold moved or second mics, not the stock response
    pub(crate) cab_shaped: bool,
    /// the built-in cabinet responses at the engine's rate, computed on first need
    pub(crate) cab_stock: Option<(f32, [Vec<f32>; haze_dsp::conv::CABS.len()])>,
    pub(crate) cab_solo: u8,
    /// second amp: listening state, load generation, and whether the engine holds a branch
    pub(crate) dual_mute: [bool; 2],
    pub(crate) dual_solo: u8,
    pub(crate) dual_gen: u64,
    pub(crate) dual_live: bool,
    /// second-amp commands and the cabinet IR still waiting for room in the engine's queue
    pub(crate) dual_next: Option<Option<Box<haze_dsp::dual::Branch>>>,
    pub(crate) dual_edit: bool,
    /// amp B's cabinet waits for a new response
    pub(crate) dual_cab: bool,
    pub(crate) cab_b_solo: u8,
    /// the second IR of amp B's cabinet: path, rate, samples
    pub(crate) cab_b_second: Option<(std::path::PathBuf, f32, Vec<f32>)>,
    pub(crate) cab_retry: bool,
    taps: Vec<std::time::Instant>,
    // ---- IR library window: packs as listed when it opened (rows point into this)
    ir_packs: Vec<crate::irlib::Pack>,
    ir_rows: Rc<VecModel<crate::IrRow>>,
    /// a NAM capture sits in the engine's AMP stage and plays (`P::NamOn`)
    nam_on: bool,
    /// what the TONE3000 button fetches this time
    t3k_kind: crate::t3k::Kind,
}

fn s(x: impl AsRef<str>) -> SharedString {
    SharedString::from(x.as_ref())
}

fn led_i(l: Led) -> i32 {
    match l {
        Led::Off => 0,
        Led::Green => 1,
        Led::Red => 2,
        Led::Yellow => 3,
    }
}

fn local_stamp() -> String {
    // "2026-11-17 17:02" in local time, without pulling a date crate
    #[cfg(windows)]
    {
        let t = unsafe {
            let mut t = std::mem::zeroed();
            windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
            t
        };
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute
        )
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("date")
            .arg("+%Y-%m-%d %H:%M")
            .output();
        out.ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    }
}

pub fn export_dir() -> PathBuf {
    katana_core::library::home_dir().join("Katana")
}

fn safe_file_name(n: &str) -> String {
    let s: String = n
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "katana".into()
    } else {
        s
    }
}

const BTS_PREF: &str = "Roland/BOSS TONE STUDIO for KATANA MkII/pref";

/// BOSS Tone Studio library of this Windows user (`%LOCALAPPDATA%\Roland\…\pref`).
#[cfg(windows)]
pub fn find_bts_dirs() -> Vec<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join(BTS_PREF))
        .filter(|p| p.join("ID_LIST").exists())
        .into_iter()
        .collect()
}

/// BOSS Tone Studio library dirs on mounted Windows partitions (and, on macOS, the Mac
/// Tone Studio's own library under ~/Library/Application Support).
#[cfg(not(windows))]
pub fn find_bts_dirs() -> Vec<PathBuf> {
    let mut found = vec![];
    #[cfg(target_os = "macos")]
    {
        let pref = katana_core::library::home_dir()
            .join("Library/Application Support")
            .join(BTS_PREF);
        if pref.join("ID_LIST").exists() {
            found.push(pref);
        }
    }
    let mut roots: Vec<PathBuf> = vec![];
    for base in ["/mnt", "/media", "/Volumes"] {
        if let Ok(rd) = std::fs::read_dir(base) {
            roots.extend(rd.flatten().map(|e| e.path()));
        }
        roots.push(PathBuf::from(base));
    }
    if let Some(user) = std::env::var_os("USER") {
        let p = std::path::Path::new("/run/media").join(user);
        if let Ok(rd) = std::fs::read_dir(&p) {
            roots.extend(rd.flatten().map(|e| e.path()));
        }
    }
    for r in roots {
        let Ok(users) = std::fs::read_dir(r.join("Users")) else {
            continue;
        };
        for u in users.flatten() {
            let pref = u.path().join("AppData/Local").join(BTS_PREF);
            if pref.join("ID_LIST").exists() {
                found.push(pref);
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

impl App {
    pub fn install(ui: &MainWindow, lib: Library) {
        let dev = Device::spawn(|e| {
            let _ = slint::invoke_from_event_loop(move || with_app(|a| a.on_device(e)));
        });
        if cfg!(target_os = "macos") {
            ui.set_mod_key(s("Cmd"));
            ui.set_alt_key(s("Option"));
        }
        let rows = Rc::new(VecModel::default());
        ui.set_tones(ModelRc::from(rows.clone()));
        let pedals = Rc::new(VecModel::default());
        ui.set_pedals(ModelRc::from(pedals.clone()));
        let slots = Rc::new(VecModel::default());
        ui.set_chain_slots(ModelRc::from(slots.clone()));
        let idle_slots = Rc::new(VecModel::default());
        ui.set_chain_idle(ModelRc::from(idle_slots.clone()));
        let audio_cfg = load_audio_cfg(lib.root());
        ui.set_audio_buffer(audio_cfg.buffer as i32);
        ui.set_audio_rate(audio_cfg.rate as i32);
        ui.set_audio_input(s(input_label(
            audio_cfg.input.as_deref(),
            audio_cfg.channel,
        )));
        ui.set_audio_device(s(dev_label(audio_cfg.output.as_deref(), "System default")));
        let mut tu = TunerUi::load(lib.root());
        tu.push_settings(ui);
        let app = App {
            ui: ui.as_weak(),
            lib,
            dev,
            panel: Panel::new(),
            mk2: Panel::new(),
            amp_model: None,
            nav_sel: "all".into(),
            query: String::new(),
            visible: vec![],
            rows,
            sel: None,
            recent: Vec::new(),
            edit: Patch::default(),
            saved: Patch::default(),
            hist: History::new(Patch::default()),
            rack: rack_ui::Editor::open(None),
            in_twin: false,
            stage: Default::default(),
            step: 0,
            joint: None,
            rack_routed: false,
            rack_route: None,
            desk_edit: [false; 2],
            desk_live: false,
            eq2_kept: false,
            drag_units: None,
            placed: Vec::new(),
            slots,
            idle_slots,
            hist_other: History::new(Patch::default()),
            pending_nav: None,
            undo_op: None,
            undo_older: Vec::new(),
            live: None,
            connected: false,
            slot_names: vec![String::new(); 9],
            cur_slot: 255,
            follow_amp: false,
            remote_dirty: false,
            heard: Default::default(),
            heard_gen: 0,
            favs: Default::default(),
            gear_query: String::new(),
            gear_fav_only: false,
            layout: vec![],
            pedals,
            // lower deck starts on the amp, so the inspector is never an empty hole
            insp: Some(Node::Amp),
            insp_section: 0,
            insp_rows: vec![],
            popup: None,
            pending_write: None,
            toast_timer: Timer::default(),
            hw: std::env::var_os("HAZE_PC_MODE").is_none(),
            tag: String::new(),
            sort: 0,
            ui_scale: 100,
            skin: 0,
            effect_names: true,
            gear_pedals: false,
            hints: true,
            gains: [0.0; 2],
            os_scale: 1.0,
            ab_other: None,
            ab_slot: 0,
            dsp: Arc::new(haze_dsp::Params::default()),
            engine: None,
            audio_cfg,
            studio: Default::default(),
            tuner: None,
            tu,
            pcfx: None,
            pr: PracticeCfg::default(),
            prui: None,
            pr_save: Timer::default(),
            // the DI riff plays only on request (DI ▶): starting it on its own put a loud demo
            // riff on the speakers the moment the PC engine came up
            di_on: false,
            meter_timer: Timer::default(),
            meter_tick: 0,
            clip_hold: [0; 2],
            loop_frames: 0,
            loop_track: 0,
            track_mem: [false; 2],
            loop_export_wait: false,
            listening: None,
            match_cab: true,
            user_ir: false,
            current_asset: Default::default(),
            from_pin: [false; 2],
            nam_gen: 0,
            cab_a: None,
            cab_b: None,
            cab_blended: false,
            cab_shaped: false,
            cab_stock: None,
            cab_solo: 0,
            dual_mute: [false; 2],
            dual_solo: 0,
            dual_gen: 0,
            dual_live: false,
            dual_next: None,
            dual_edit: false,
            dual_cab: false,
            cab_b_solo: 0,
            cab_b_second: None,
            cab_retry: false,
            taps: Vec::new(),
            ir_packs: Vec::new(),
            ir_rows: Rc::new(VecModel::default()),
            nam_on: false,
            t3k_kind: crate::t3k::Kind::Ir,
        };
        let app = Rc::new(RefCell::new(app));
        APP.with(|a| *a.borrow_mut() = Some(app.clone()));
        bind(ui);
        crate::photo::install(ui);
        let mut a = app.borrow_mut();
        a.pr = PracticeCfg::load(a.lib.root());
        a.pr.apply(&a.dsp, ui);
        let prui = crate::practice::PracticeUi::new(ui);
        prui.show(&a.pr);
        a.prui = Some(prui);
        crate::pcfx::load(a.lib.root(), &a.dsp);
        let mut cfg = load_ui_cfg(a.lib.root());
        // HAZE_SKIN=n: render a look offscreen (snapshot-check) without touching ui.conf
        if let Some(v) = std::env::var("HAZE_SKIN").ok().and_then(|v| v.parse().ok()) {
            cfg.skin = v;
        }
        (a.ui_scale, a.sort, a.skin, a.effect_names, a.hints) =
            (cfg.scale, cfg.sort, cfg.skin, cfg.effect_names, cfg.hints);
        a.gear_pedals = cfg.gear_pedals;
        a.favs = cfg.favs;
        a.gains = cfg.gains;
        a.dsp.set(haze_dsp::P::InputGainDb, a.gains[0]);
        a.dsp.set(haze_dsp::P::OutGainDb, OUT_ZERO + a.gains[1]);
        ui.set_in_gain(a.gains[0]);
        ui.set_out_gain(a.gains[1]);
        ui.set_gear_pedals(a.gear_pedals);
        ui.set_ui_scale(a.ui_scale);
        ui.set_sort(a.sort);
        ui.global::<T>().set_skin(a.skin);
        ui.global::<T>().set_effect_names(a.effect_names);
        ui.global::<T>().set_hints(a.hints);
        // Slint processes the native DPI event first. Reapply the user zoom on the
        // next event-loop turn after the backend has updated the native window.
        ui.window().on_winit_window_event(|_, event| {
            if let NativeWindowEvent::ScaleFactorChanged { scale_factor, .. } = event {
                if std::env::var_os("SLINT_SCALE_FACTOR").is_none() {
                    let scale = *scale_factor as f32;
                    Timer::single_shot(Duration::ZERO, move || {
                        with_app(|a| {
                            a.os_scale = scale;
                            a.apply_scale();
                        });
                    });
                }
            }
            EventResult::Propagate
        });
        // the native window exists once the loop runs: read the system scale, then apply ours
        Timer::single_shot(Duration::ZERO, || {
            with_app(|a| {
                a.os_scale = a.ui().window().scale_factor();
                if a.ui_scale != 100 {
                    a.apply_scale();
                }
            })
        });
        let hw = a.hw;
        a.set_mode(hw);
        a.refresh_nav();
        a.refresh_list();
        a.refresh_slots();
        a.refresh_import_hint();
        a.refresh_templates();
        if let Some(first) = a.visible.first().cloned() {
            a.select(&first);
        }
        if std::env::var_os("KATANA_NO_DEVICE").is_none() {
            a.dev.send(Cmd::Connect);
        }
        watch_library(a.lib.root());
    }

    /// Tones or setlists changed on disk (`haze derive`, another instance, a copied file):
    /// reread the library and refresh the preset lists. The open editor keeps its own copy of the
    /// patch, so unsaved edits stay.
    fn reload_library(&mut self) {
        let Ok(lib) = Library::open(self.lib.root()) else {
            return;
        };
        let same = lib.tones.len() == self.lib.tones.len()
            && lib.setlists.len() == self.lib.setlists.len()
            && lib.tones.iter().zip(&self.lib.tones).all(|(a, b)| {
                a.id == b.id
                    && a.modified == b.modified
                    && a.name == b.name
                    && a.favorite == b.favorite
            })
            && lib
                .setlists
                .iter()
                .zip(&self.lib.setlists)
                .all(|(a, b)| a.id == b.id && a.tones == b.tones && a.name == b.name);
        if same {
            return; // our own write echoing back
        }
        self.lib = lib;
        eprintln!("library reloaded: {} presets", self.lib.tones.len());
        self.refresh_nav();
        self.refresh_list();
        self.refresh_essentials();
    }

    fn ui(&self) -> MainWindow {
        self.ui.upgrade().expect("ui alive")
    }

    // ------------------------------------------------------------------ toasts

    fn toast(&mut self, msg: impl Into<String>, error: bool) {
        let ui = self.ui();
        ui.set_toast(s(msg.into()));
        ui.set_toast_error(error);
        ui.set_toast_action(SharedString::new());
        self.undo_op = None;
        self.undo_older.clear();
        let w = self.ui.clone();
        self.toast_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(if error { 6000 } else { 3200 }),
            move || {
                if let Some(u) = w.upgrade() {
                    u.set_toast(SharedString::new());
                }
            },
        );
    }

    /// A toast with an Undo button; `op` runs when it is pressed.
    fn toast_undo(&mut self, msg: impl Into<String>, op: UndoOp) {
        if let (Some(prev @ UndoOp::Trash(_)), UndoOp::Trash(_)) = (self.undo_op.take(), &op) {
            self.undo_older.push(prev);
        } else {
            self.undo_older.clear();
        }
        self.undo_op = Some(op);
        let ui = self.ui();
        ui.set_toast(s(msg.into()));
        ui.set_toast_error(false);
        ui.set_toast_action(s("Undo"));
        self.toast_timer
            .start(TimerMode::SingleShot, Duration::from_millis(8000), || {
                with_app(|a| a.clear_toast())
            });
    }

    fn clear_toast(&mut self) {
        self.undo_op = None;
        self.undo_older.clear();
        let ui = self.ui();
        ui.set_toast(SharedString::new());
        ui.set_toast_action(SharedString::new());
    }

    fn run_undo(&mut self) {
        let Some(op) = self.undo_op.take() else {
            return;
        };
        match op {
            UndoOp::Update => {
                self.clear_toast();
                self.install_update();
            }
            UndoOp::Trash(t) => {
                let id = t.tone.id.clone();
                if let Err(e) = self.lib.restore_tone(t) {
                    self.toast(e.to_string(), true);
                    return;
                }
                self.refresh_nav();
                self.refresh_list();
                // unsaved edits of the open preset stay on screen: the restored one just rejoins the list
                if !self.has_unsaved() {
                    self.select(&id);
                }
                let older = std::mem::take(&mut self.undo_older);
                self.clear_toast();
                self.toast("Preset restored", false);
                // more deletions in a row: the next record is undoable straight away
                let mut older = older;
                if let Some(prev) = older.pop() {
                    let name = match &prev {
                        UndoOp::Trash(t) => t.tone.name.clone(),
                        _ => String::new(),
                    };
                    self.toast_undo(
                        format!("Preset restored · “{name}” can be undone too"),
                        prev,
                    );
                    self.undo_older = older;
                }
            }
            UndoOp::Song { set, tone, pos } => {
                let r = self.lib.update_setlist(&set, |x| {
                    let at = pos.min(x.tones.len());
                    x.tones.insert(at, tone.clone());
                });
                if let Err(e) = r {
                    self.toast(e.to_string(), true);
                    return;
                }
                self.refresh_nav();
                self.refresh_list();
                self.clear_toast();
                self.toast("Song put back", false);
            }
            UndoOp::Edits { id, edit } => {
                self.clear_toast();
                if self.lib.tone(&id).is_none() {
                    return;
                }
                self.select(&id);
                self.edit = *edit;
                self.refresh_editor();
                self.after_edit();
                if self.connected {
                    audition(self);
                }
            }
        }
    }

    fn busy(&self, text: &str, progress: f32) {
        let ui = self.ui();
        ui.set_busy_text(s(text));
        ui.set_busy_progress(progress);
    }

    // ------------------------------------------------------------------ nav + list

    fn refresh_nav(&self) {
        let fav = self.lib.tones.iter().filter(|t| t.favorite).count() as i32;
        let mut v = vec![
            NavItem {
                id: s("h-lib"),
                name: s("LIBRARY"),
                count: 0,
                kind: 4,
            },
            NavItem {
                id: s("all"),
                name: s("All presets"),
                count: self.lib.tones.len() as i32,
                kind: 0,
            },
            NavItem {
                id: s("fav"),
                name: s("Favorites"),
                count: fav,
                kind: 1,
            },
        ];
        let sets: Vec<_> = self
            .lib
            .setlists
            .iter()
            .filter(|x| x.kind == SetlistKind::Setlist)
            .collect();
        if !sets.is_empty() {
            v.push(NavItem {
                id: s("h-sets"),
                name: s("SETLISTS"),
                count: 0,
                kind: 4,
            });
            v.extend(sets.iter().map(|x| NavItem {
                id: s(&x.id),
                name: s(&x.name),
                count: x.tones.len() as i32,
                kind: 2,
            }));
        }
        let backs: Vec<_> = self
            .lib
            .setlists
            .iter()
            .filter(|x| x.kind == SetlistKind::Backup)
            .collect();
        if !backs.is_empty() {
            v.push(NavItem {
                id: s("h-back"),
                name: s("AMP BACKUPS"),
                count: 0,
                kind: 4,
            });
            v.extend(backs.iter().rev().map(|x| NavItem {
                id: s(&x.id),
                name: s(&x.name),
                count: x.tones.len() as i32,
                kind: 3,
            }));
        }
        self.refresh_essentials();
        let ui = self.ui();
        ui.set_set_count(v.iter().filter(|n| n.kind == 2).count() as i32);
        ui.set_nav(ModelRc::new(VecModel::from(v)));
        ui.set_nav_selected(s(&self.nav_sel));
    }

    fn row(&self, id: &str) -> Option<ToneRow> {
        let t = self.lib.tone(id)?;
        let patch = if self.sel.as_deref() == Some(id) {
            &self.edit
        } else {
            &t.patch
        };
        let sm = patch.summary();
        let fx: Vec<String> = sm
            .fx_names
            .iter()
            .zip(sm.leds.iter())
            .filter(|(_, l)| **l != Led::Off)
            .map(|(n, _)| nice(n))
            .collect();
        Some(ToneRow {
            id: s(id),
            index: self
                .lib
                .tones
                .iter()
                .position(|x| x.id == id)
                .map_or(0, |i| i as i32 + 1),
            name: s(&sm.name),
            amp: s(nice(&sm.amp)),
            fx: s(fx.join(" · ")),
            fav: t.favorite,
            live: self.live.as_deref() == Some(id),
            leds: ModelRc::new(VecModel::from(
                sm.leds.iter().map(|l| led_i(*l)).collect::<Vec<_>>(),
            )),
            drive: drive_level(&sm.amp),
            tags: s(t.tags.join(", ")),
            edited: s(ymd(t.modified)),
        })
    }

    fn refresh_list(&mut self) {
        let words: Vec<String> = self
            .query
            .to_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect();
        let base: Vec<String> = match self.nav_sel.as_str() {
            "all" => self.lib.tones.iter().map(|t| t.id.clone()).collect(),
            "fav" => self
                .lib
                .tones
                .iter()
                .filter(|t| t.favorite)
                .map(|t| t.id.clone())
                .collect(),
            id => self
                .lib
                .setlists
                .iter()
                .find(|x| x.id == id)
                .map(|x| x.tones.clone())
                .unwrap_or_default(),
        };
        self.visible = base
            .into_iter()
            .filter(|id| {
                let Some(t) = self.lib.tone(id) else {
                    return false;
                };
                match self.tag.strip_prefix('#') {
                    _ if self.tag.is_empty() => true,
                    Some(u) => t.tags.iter().any(|x| x == u),
                    None => tone_tags(&t.patch).contains(&self.tag.as_str()),
                }
            })
            .filter(|id| {
                if words.is_empty() {
                    return true;
                }
                let Some(t) = self.lib.tone(id) else {
                    return false;
                };
                let sm = t.patch.summary();
                let hay = format!(
                    "{} {} {} {} {}",
                    sm.name,
                    sm.amp,
                    sm.fx_names.join(" "),
                    t.origin,
                    t.tags.join(" ")
                )
                .to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect();
        // setlists keep their running order; the library follows the chosen sort
        if matches!(self.nav_sel.as_str(), "all" | "fav") {
            let key = |id: &String| {
                self.lib.tone(id).map(|t| {
                    (
                        t.name.to_lowercase(),
                        t.modified,
                        t.patch.amp_type(),
                        t.patch.amp_family(),
                    )
                })
            };
            let mut keyed: Vec<_> = self.visible.drain(..).map(|id| (key(&id), id)).collect();
            match self.sort {
                1 => {
                    keyed.sort_by(|a, b| b.0.as_ref().map(|k| k.1).cmp(&a.0.as_ref().map(|k| k.1)))
                }
                2 => keyed.sort_by(|a, b| {
                    let f = |k: &Option<(String, u64, i16, Option<(usize, bool)>)>| {
                        k.as_ref()
                            .map(|k| (k.3.map_or(9, |x| x.0), k.2, k.0.clone()))
                    };
                    f(&a.0).cmp(&f(&b.0))
                }),
                _ => keyed
                    .sort_by(|a, b| a.0.as_ref().map(|k| &k.0).cmp(&b.0.as_ref().map(|k| &k.0))),
            }
            self.visible = keyed.into_iter().map(|(_, id)| id).collect();
        }
        let rows: Vec<ToneRow> = self.visible.iter().filter_map(|id| self.row(id)).collect();
        self.rows.set_vec(rows);
        let title = match self.nav_sel.as_str() {
            "all" => "All presets".to_string(),
            "fav" => "Favorites".to_string(),
            id => self
                .lib
                .setlists
                .iter()
                .find(|x| x.id == id)
                .map(|x| x.name.clone())
                .unwrap_or_default(),
        };
        self.ui().set_nav_title(s(title));
        self.refresh_user_tags();
        self.sync_selected_index();
    }

    /// Chips of the user's own tags (every tag used in the library, sorted).
    fn refresh_user_tags(&self) {
        let mut v: Vec<&str> = self
            .lib
            .tones
            .iter()
            .flat_map(|t| t.tags.iter().map(String::as_str))
            .collect();
        v.sort_unstable_by_key(|x| x.to_lowercase());
        v.dedup();
        self.ui().set_user_tags(ModelRc::new(VecModel::from(
            v.into_iter().map(s).collect::<Vec<_>>(),
        )));
    }

    fn apply_scale(&self) {
        let ui = self.ui();
        let window = ui.window();
        let physical_size = window.size();
        let scale_factor = self.os_scale * self.ui_scale as f32 / 100.0;
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        // A scale event changes pixel density only. Reflow the layout and keep
        // the renderer and pointer coordinates aligned with the actual surface.
        if physical_size.width > 0 && physical_size.height > 0 {
            window.dispatch_event(WindowEvent::Resized {
                size: physical_size.to_logical(scale_factor),
            });
        }
        window.request_redraw();
    }

    fn sync_selected_index(&self) {
        let idx = self
            .sel
            .as_ref()
            .and_then(|id| self.visible.iter().position(|v| v == id))
            .map(|i| i as i32)
            .unwrap_or(-1);
        self.ui().set_selected_index(idx);
    }

    /// Quick-access chips of the preset picker: favourites, then recent tones, max 8.
    fn refresh_essentials(&self) {
        // favourites first, then recently used, max 8 tiles
        let favs = self.lib.tones.iter().filter(|t| t.favorite);
        let recent = self
            .recent
            .iter()
            .filter_map(|id| self.lib.tone(id))
            .filter(|t| !t.favorite);
        let v: Vec<Essential> = favs
            .chain(recent)
            .take(8)
            .map(|t| {
                let fam = t.patch.amp_family().map(|x| x.0);
                let c = match fam {
                    Some(0) => 0xa8843f,
                    Some(1) => 0x3a78c9,
                    Some(2) => 0xd07a2c,
                    Some(3) => 0xc2412f,
                    Some(4) => 0x7d4f2a,
                    _ => 0x55504a,
                };
                Essential {
                    id: s(&t.id),
                    name: s(&t.name),
                    abbr: s(abbr(&t.name)),
                    color: slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8),
                    live: self.live.as_deref() == Some(t.id.as_str()),
                    selected: self.sel.as_deref() == Some(t.id.as_str()),
                }
            })
            .collect();
        self.ui().set_essentials(ModelRc::new(VecModel::from(v)));
    }

    /// Starter rig cards: name, style, chain artwork (block colours in signal order, lit when on).
    fn refresh_templates(&self) {
        let mk2 = &self.mk2;
        let rb = mk2.routing_block.expect("MkII routing");
        let rows: Vec<TemplateRow> = crate::templates::TEMPLATES
            .iter()
            .map(|t| {
                let p = t.build(mk2);
                let rt = Routing::from_bytes(p.block(rb));
                let blocks: Vec<BlockChip> = rt
                    .layout()
                    .iter()
                    .map(|n| {
                        let d = mk2.node(*n);
                        BlockChip {
                            hue: d.hue,
                            on: d.sw.map_or(true, |r| p.get(r) != 0),
                            is_amp: *n == Node::Amp,
                        }
                    })
                    .collect();
                let row = TemplateRow {
                    name: s(t.name),
                    style: s(t.style),
                    blurb: s(t.blurb),
                    hue: slint::Color::from_rgb_u8(
                        (t.hue >> 16) as u8,
                        (t.hue >> 8) as u8,
                        t.hue as u8,
                    ),
                    amp: s(nice(&amp_name(p.get(mk2.amp_type)))),
                    chain: s(nice(PATTERN_NAMES[rt.pattern as usize])),
                    fx: s(p
                        .summary()
                        .fx_names
                        .iter()
                        .zip(p.summary().leds.iter())
                        .filter(|(_, l)| **l != Led::Off)
                        .map(|(n, _)| nice(n))
                        .collect::<Vec<_>>()
                        .join(" · ")),
                    blocks: ModelRc::new(VecModel::from(blocks)),
                };
                self.pc_card(t, row)
            })
            .collect();
        self.ui().set_templates(ModelRc::new(VecModel::from(rows)));
    }

    fn refresh_row(&self, id: &str) {
        self.refresh_essentials();
        if let (Some(i), Some(r)) = (self.visible.iter().position(|v| v == id), self.row(id)) {
            self.rows.set_row_data(i, r);
        }
    }

    // ------------------------------------------------------------------ editor

    fn select(&mut self, id: &str) {
        let Some(t) = self.lib.tone(id) else { return };
        self.sel = Some(id.to_string());
        self.recent.retain(|r| r != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(8);
        self.edit = t.patch.clone();
        self.saved = t.patch.clone();
        let studio = t.studio.clone();
        self.sync_panel();
        self.open_rack(studio.as_ref());
        self.hist.reset(self.edit.clone());
        self.hist_other.reset(self.edit.clone());
        self.refresh_history();
        self.ab_other = None;
        self.ab_slot = 0;
        self.refresh_ab();
        self.ui().set_has_selection(true);
        self.sync_selected_index();
        self.refresh_essentials();
        self.refresh_editor();
    }

    /// Edits on screen (or in the A/B snapshot that is not) that are not in the library yet.
    fn has_unsaved(&self) -> bool {
        self.sel.is_some()
            && (self.edit != self.saved
                || self.rack.dirty()
                || self.ab_other.as_ref().is_some_and(|o| *o != self.saved))
    }

    /// The one way the UI opens another preset: asks first when that would throw edits away.
    /// Move a preset to the trash (undoable). Works for any library row, selected or not;
    /// when it was the open one the editor moves on to the first remaining preset.
    fn trash_tone(&mut self, id: &str) {
        let name = self
            .lib
            .tone(id)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        match self.lib.trash_tone_undoable(id) {
            Ok(t) => {
                let was_open = self.sel.as_deref() == Some(id);
                if was_open {
                    self.sel = None;
                    self.open_rack(None);
                }
                self.refresh_nav();
                self.refresh_list();
                if was_open {
                    if let Some(first) = self.visible.first().cloned() {
                        self.select(&first);
                    } else {
                        self.refresh_editor();
                    }
                }
                self.toast_undo(format!("“{name}” moved to trash"), UndoOp::Trash(t));
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    fn go_to(&mut self, id: &str, audition_it: bool) {
        if self.sel.as_deref() == Some(id) {
            return;
        }
        if self.has_unsaved() {
            self.pending_nav = Some(Pending::Tone {
                id: id.to_string(),
                audition: audition_it,
            });
            self.ui().set_unsaved_takes(false);
            self.ui().set_show_unsaved(true);
            return;
        }
        self.select(id);
        if audition_it && self.connected {
            audition(self);
        }
    }

    /// Save / Discard / Cancel on the unsaved-changes dialog.
    fn unsaved_choice(&mut self, choice: i32) {
        self.ui().set_show_unsaved(false);
        let Some(pending) = self.pending_nav.take() else {
            return;
        };
        if choice == 2 {
            return;
        }
        if matches!(pending, Pending::Takes) {
            // export keeps the window open: it runs on its own thread and says where it wrote
            return match choice {
                0 => self.export_takes(),
                _ => hide_window(),
            };
        }
        if choice == 0 {
            self.save_current();
            if self.has_unsaved() {
                return; // saving failed (toast says why): stay
            }
        }
        match pending {
            Pending::Tone { id, audition: a } => {
                self.select(&id);
                if a && self.connected {
                    audition(self);
                }
            }
            Pending::Close => self.close_window(),
            Pending::Takes => {}
        }
    }

    /// Close, unless that would lose recorded takes: then ask.
    fn close_window(&mut self) {
        let takes = self.takes_at_risk();
        self.ui().set_unsaved_takes(takes);
        if takes {
            self.pending_nav = Some(Pending::Takes);
            self.ui().set_show_unsaved(true);
        } else {
            hide_window();
        }
    }

    /// Write the edited patch into the library. When the B snapshot is on screen, B is what gets saved.
    fn save_current(&mut self) {
        let Some(id) = self.sel.clone() else { return };
        let p = self.edit.clone();
        let studio = self.rack.document();
        match self.lib.update_tone(&id, |t| {
            t.studio = studio;
            t.name = p.name();
            t.patch = p.clone();
        }) {
            Ok(()) => {
                self.saved = self.edit.clone();
                self.rack.mark_saved();
                self.hist.end_gesture();
                self.refresh_editor();
                self.refresh_row(&id);
                self.toast(
                    if self.ab_slot == 1 {
                        "Saved B to library"
                    } else {
                        "Saved to library"
                    },
                    false,
                );
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    /// The editor panel follows the model of the edited patch.
    fn sync_panel(&mut self) {
        if self.panel.model != self.edit.model() {
            self.panel = Panel::for_model(self.edit.model());
            self.insp_section = 0;
            self.ui().set_ed_gen3(self.edit.model() == AmpModel::Gen3);
        }
    }

    fn refresh_editor(&mut self) {
        self.sync_panel();
        let ui = self.ui();
        let Some(id) = self.sel.clone() else {
            ui.set_has_selection(false);
            return;
        };
        let Some(t) = self.lib.tone(&id) else { return };
        let e = &self.edit;
        let sm = e.summary();
        ui.set_ed_name(s(&sm.name));
        ui.set_ed_origin(s(format!(
            "{}{}",
            t.origin,
            if t.memo.is_empty() {
                String::new()
            } else {
                format!(" · {}", t.memo)
            }
        )));
        ui.set_ed_fav(t.favorite);
        ui.set_ed_tags(s(t.tags.join(", ")));
        ui.set_ed_dirty(self.edit != self.saved || self.rack.dirty());
        ui.set_ed_live(self.live.as_deref() == Some(id.as_str()) && self.connected);
        ui.set_ed_amp_name(s(nice(&sm.amp)));
        match e.amp_family() {
            Some((f, var)) => {
                ui.set_ed_amp_family(f as i32);
                ui.set_ed_amp_var(var);
            }
            None => {
                ui.set_ed_amp_family(-1);
                ui.set_ed_amp_var(false);
            }
        }
        self.refresh_rig();
        self.sync_dsp();
    }

    // ------------------------------------------------------------------ pedalboard

    fn routing(&self) -> Routing {
        match self.panel.routing_block {
            Some(rb) => Routing::from_bytes(self.edit.block(rb)),
            // Gen 3: the MkII chain pattern number in OTHER, the three positions in their blocks
            // (BTS's MkII → Gen 3 converter copies them one to one)
            None => {
                let e = &self.edit;
                let v = |b: &str, prm: &str| e.value(b, prm);
                Routing {
                    pattern: v("OTHER", "PRMID_PATCH_OTHER_CHAIN").clamp(0, 6) as u8,
                    sr_post_rev: v("SENDRETURN", "PRMID_PATCH_SENDRETURN_POSITION") == 1,
                    eq_post: v("EQ_EACH(1)", "PRMID_PATCH_EQ_EACH_POSITION") != 0,
                    pfx_post: v("PEDALFX_COM", "PRMID_PATCH_PEDALFX_COM_POSITION") != 0,
                }
            }
        }
    }

    /// Store a chain order in the edited patch (streamed live).
    fn set_routing(&mut self, r: Routing) {
        self.hist.end_gesture();
        match self.panel.routing_block {
            Some(rb) => self.set_raw(rb, 0, &r.to_bytes()),
            None => {
                let m = self.edit.model();
                let set = |a: &mut App, b: &str, prm: &'static str, v: i16| {
                    if let Some(r) = ParamRef::find_in(m, b, katana_core::map::Key::Prm(prm)) {
                        a.set_param(r, v);
                    }
                };
                set(self, "OTHER", "PRMID_PATCH_OTHER_CHAIN", r.pattern as i16);
                // SEND/RETURN 0 POST AMP, 1 POST REVERB (2 PRE FV stays as it was unless moved)
                let sr = self
                    .edit
                    .value("SENDRETURN", "PRMID_PATCH_SENDRETURN_POSITION");
                if (sr == 1) != r.sr_post_rev {
                    set(
                        self,
                        "SENDRETURN",
                        "PRMID_PATCH_SENDRETURN_POSITION",
                        r.sr_post_rev as i16,
                    );
                }
                set(
                    self,
                    "EQ_EACH(1)",
                    "PRMID_PATCH_EQ_EACH_POSITION",
                    r.eq_post as i16,
                );
                set(
                    self,
                    "PEDALFX_COM",
                    "PRMID_PATCH_PEDALFX_COM_POSITION",
                    r.pfx_post as i16,
                );
            }
        }
        self.refresh_rig();
        self.after_edit();
        self.hist.end_gesture();
    }

    /// Patch_2 byte (variant assignments / selected colour). MkII only.
    fn p2(&self, off: usize) -> u8 {
        self.panel
            .routing_block
            .map_or(0, |rb| self.edit.block(rb)[off])
    }

    fn save_ui(&self) {
        let c = UiCfg {
            scale: self.ui_scale,
            sort: self.sort,
            skin: self.skin,
            effect_names: self.effect_names,
            gear_pedals: self.gear_pedals,
            hints: self.hints,
            gains: self.gains,
            favs: self.favs.clone(),
        };
        save_ui_cfg(self.lib.root(), &c);
    }

    /// The faders of the engine's input (0) and output (1).
    fn set_gain(&mut self, i: usize, db: f32) {
        // the middle is easy to hit again
        let db = if db.abs() < 0.5 { 0.0 } else { db };
        self.gains[i] = db.clamp(GAINS[i].0, GAINS[i].1);
        self.dsp.set(haze_dsp::P::InputGainDb, self.gains[0]);
        self.dsp
            .set(haze_dsp::P::OutGainDb, OUT_ZERO + self.gains[1]);
        self.ui().set_in_gain(self.gains[0]);
        self.ui().set_out_gain(self.gains[1]);
    }

    /// The click of the metronome: over a groove it takes the groove's place.
    fn toggle_click(&mut self) {
        let on = !self.dsp.on(haze_dsp::P::DrumOn);
        if on && self.pr.pattern != 0 {
            self.practice(|c| c.pattern = 0);
        }
        self.dsp.set(haze_dsp::P::DrumOn, on as i32 as f32);
        self.ui().set_drum_on(on);
    }

    /// Meters of the mixer on the stage.
    fn desk_meters(&mut self, m: &haze_dsp::Meters) {
        use pc_chain::Stage;
        let which = match self.stage {
            Stage::CabA => 0,
            Stage::CabB => 1,
            _ => return,
        };
        let ui = self.ui();
        if self.hw || ui.get_page() != 0 {
            return;
        }
        let mut p = ui.get_desk_peaks();
        let peaks = [
            &mut p.mic1,
            &mut p.mic2,
            &mut p.room_l,
            &mut p.room_r,
            &mut p.bus_l,
            &mut p.bus_r,
            &mut p.di,
        ];
        for (shown, new) in peaks.into_iter().zip(&m.desk[which]) {
            let new = haze_dsp::Meters::take_peak(new).max(1e-4);
            // like the fader: -60 dB at the bottom
            let new = (1.0 + new.log10() * 20.0 / 60.0).clamp(0.0, 1.0);
            // in steps of the bar's pixels, so a steady tone repaints nothing
            let fall = (*shown - 0.03).max(0.0);
            *shown = (new.max(fall) * 200.0).round() / 200.0;
        }
        ui.set_desk_peaks(p);
    }

    fn pedal_finish(&self, d: &NodeDef) -> PedalFinish {
        if !self.gear_pedals {
            return PedalFinish::Standard;
        }
        match (d.node, self.type_name(d).as_str()) {
            (Node::Booster, "T-SCREAM") => PedalFinish::Screamer,
            (Node::Booster, "MUFF FUZZ") => PedalFinish::Fuzz,
            (Node::Mod | Node::Fx, "CHORUS") => PedalFinish::Chorus,
            (Node::Delay | Node::Delay2, "TAPE ECHO") => PedalFinish::TapeEcho,
            _ => PedalFinish::Standard,
        }
    }

    /// Enclosure colour of a block in the current look.
    fn block_hue(&self, d: &NodeDef, finish: PedalFinish) -> slint::Color {
        let rgb = slint::Color::from_rgb_u8;
        match finish {
            PedalFinish::Screamer => return rgb(0x75, 0xb4, 0x52),
            PedalFinish::Fuzz => return rgb(0xa5, 0x3d, 0x33),
            PedalFinish::Chorus => return rgb(0x7d, 0xba, 0xd9),
            PedalFinish::TapeEcho => return rgb(0xee, 0xd5, 0x9d),
            PedalFinish::Standard => {}
        }
        if self.skin == 1 && d.node != Node::Amp {
            katana_hue(self.variant_sel(d))
        } else {
            d.hue
        }
    }

    /// Graphic behind the pane of a pedal of AMP mode.
    fn pedal_art(&self, d: &NodeDef) -> i32 {
        match (self.block_face(d).art, d.node) {
            (0, Node::Eq) => gear_look::CURVE,
            (0, Node::SendReturn) => gear_look::CHEVRON,
            (art, _) => art,
        }
    }

    fn variant_sel(&self, d: &NodeDef) -> Option<usize> {
        self.panel
            .colour(d, &self.edit)
            .or_else(|| d.variant.map(|v| (self.p2(v.sel) as usize).min(2)))
    }

    fn node_on(&self, d: &NodeDef) -> bool {
        d.sw.map_or(true, |r| self.edit.get(r) != 0)
    }

    fn type_name(&self, d: &NodeDef) -> String {
        if d.node == Node::Amp {
            return self.edit.summary().amp;
        }
        match self.panel.ty(d, &self.edit) {
            Some(r) => {
                let v = self.edit.get(r);
                r.param
                    .label(v)
                    .map(String::from)
                    .unwrap_or_else(|| format!("TYPE {v}"))
            }
            None => d.title.to_string(),
        }
    }

    fn pedal_row(&self, n: Node) -> Pedal {
        let d = self.panel.node(n);
        let knobs: Vec<PedalKnob> = self
            .panel
            .pedal_knobs(d, &self.edit)
            .iter()
            .map(|r| {
                let v = self.edit.get(*r);
                let span = (r.param.max - r.param.min).max(1) as f32;
                PedalKnob {
                    label: s(
                        if matches!(r.param.prm, "PRM_PREAMP_A_LEVEL" | "PRMID_PATCH_AMP_VOLUME") {
                            "Vol".to_string()
                        } else {
                            crate::panel::short(r.param.name)
                        },
                    ),
                    norm: ((v - r.param.min) as f32 / span).clamp(0.0, 1.0),
                    text: s(param_text(r.param, v)),
                }
            })
            .collect();
        let finish = self.pedal_finish(d);
        let hue = self.block_hue(d, finish);
        let p = Pedal {
            title: s(nice(d.title)),
            // blocks without a type (gate) show no subtype instead of repeating their name
            type_name: s(if d.ty.is_none() && n != Node::Amp {
                String::new()
            } else {
                nice(&self.type_name(d))
            }),
            on: self.node_on(d),
            has_sw: d.sw.is_some(),
            led: self.variant_sel(d).map_or(1, |c| c as i32 + 1),
            finish,
            hue,
            art: self.pedal_art(d),
            movable: chain::movable(n),
            is_amp: n == Node::Amp,
            type_first: matches!(n, Node::Booster | Node::Mod | Node::Fx | Node::PedalFx),
            knobs: ModelRc::new(VecModel::from(knobs)),
            kind: self
                .panel
                .nodes
                .iter()
                .position(|x| x.node == n)
                .unwrap_or(0) as i32,
        };
        p
    }

    fn refresh_rig(&mut self) {
        if self.in_twin {
            return;
        }
        let rt = self.routing();
        self.layout = rt.layout();
        let rows: Vec<Pedal> = self.layout.iter().map(|n| self.pedal_row(*n)).collect();
        self.pedals.set_vec(rows);
        self.refresh_order();
        self.refresh_fx_count();
        self.refresh_inspector();
    }

    /// Name of the chain order and the menu of ready-made ones.
    fn refresh_order(&self) {
        let ui = self.ui();
        let rt = self.routing();
        // in PC mode the preset may have an order that no KATANA chain has
        let own = !self.hw && self.rack.rig.order.is_some();
        let cur = (chain::CHAIN_PRESETS.iter())
            .position(|p| p.routing == rt)
            .filter(|_| !own);
        let pat = nice(PATTERN_NAMES[rt.pattern as usize]);
        // readable order name; the Katana's pattern number ("Chain 2-2") is jargon, so it only
        // shows when the order matches none of the named presets
        ui.set_eq_post(if own { self.eq_behind() } else { rt.eq_post });
        ui.set_ed_chain_name(s(match cur {
            Some(i) => chain::CHAIN_PRESETS[i].name.to_string(),
            None if own => "Custom order".into(),
            None => pat,
        }));
        let opts: Vec<crate::ChainOpt> = chain::CHAIN_PRESETS
            .iter()
            .enumerate()
            .map(|(i, p)| crate::ChainOpt {
                name: s(p.name),
                blurb: s(p.blurb),
                // the gate always opens the chain: leave it out so the part that differs fits
                flow: s(p
                    .routing
                    .layout()
                    .iter()
                    .skip(1)
                    .map(|n| nice(self.panel.node(*n).title))
                    .collect::<Vec<_>>()
                    .join(" → ")),
                current: cur == Some(i),
            })
            .collect();
        ui.set_chain_presets(ModelRc::new(VecModel::from(opts)));
    }

    /// "4 / 9" active-effects chip in the tone header.
    fn refresh_fx_count(&self) {
        let fx = self.pedals.iter().filter(|p| !p.is_amp);
        let (on, all) = fx.fold((0, 0), |(o, a), p| (o + p.on as i32, a + 1));
        let ui = self.ui();
        ui.set_ed_fx_on(on);
        ui.set_ed_fx_all(all);
    }

    /// Re-render one pedal in place (no model reset, no repeater rebuild).
    /// Knob on a pedal face: absolute position from a drag (`norm`), or `step` detents from the wheel.
    fn pedal_knob(&mut self, pedal: usize, k: usize, norm: Option<f32>, step: i32) {
        let Some(n) = self.layout.get(pedal).copied() else {
            return;
        };
        let d = self.panel.node(n);
        let Some(r) = self.panel.pedal_knobs(d, &self.edit).get(k).copied() else {
            return;
        };
        let (min, max) = (r.param.min, r.param.max);
        let cur = self.edit.get(r);
        let v = match norm {
            Some(x) => min + ((max - min) as f32 * x.clamp(0.0, 1.0)).round() as i16,
            None => cur + step as i16 * ((max - min) / 100).max(1),
        }
        .clamp(min, max);
        if v == cur {
            return;
        }
        self.set_param(r, v);
        self.refresh_pedal(n);
        if self.insp == Some(n) {
            let same = |x: &ParamRef| x.block == r.block && std::ptr::eq(x.param, r.param);
            if let Some(i) = self.insp_rows.iter().position(same) {
                let m = self.ui().get_insp_params();
                if let Some(mut row) = m.row_data(i) {
                    row.value = v as i32;
                    row.display = s(param_text(r.param, v));
                    m.set_row_data(i, row);
                }
            }
        }
        self.after_edit();
    }

    fn refresh_pedal(&mut self, n: Node) {
        // the board and the strip show the preset's own block
        if self.in_twin {
            return;
        }
        if let Some(i) = self.layout.iter().position(|x| *x == n) {
            let row = self.pedal_row(n);
            self.pedals.set_row_data(i, row);
        }
        self.refresh_fx_count();
        self.refresh_chain();
    }

    /// A param of node `n` by its PRM name (MkII or Gen 3 id), among those its current type uses.
    fn node_param(&self, n: Node, prm: &str) -> Option<ParamRef> {
        let d = self.panel.node(n);
        let gen3 = crate::panel::gen3_prm(prm);
        self.panel
            .sections(d, &self.edit)
            .iter()
            .flat_map(|x| self.panel.section_params(x, &self.edit))
            .find(|r| r.param.prm == prm || Some(r.param.prm) == gen3)
    }

    /// Inspector band above the knobs: EQ response curve, delay tempo sync.
    fn refresh_extras(&self) {
        let ui = self.ui();
        let extra = match self.insp {
            Some(Node::Eq) if self.insp_section == 0 => {
                use crate::eqcurve::*;
                let g = |prm: &str| {
                    self.node_param(Node::Eq, prm)
                        .map_or(0, |r| self.edit.get(r))
                };
                let geq = self
                    .panel
                    .ty(self.panel.node(Node::Eq), &self.edit)
                    .is_some_and(|r| self.edit.get(r) == 1);
                let (c, fill) = if geq {
                    let mut b = [0f32; 10];
                    for (i, x) in b.iter_mut().enumerate() {
                        *x = g(&format!("PRM_EQ_GEQ_BAND{}", i + 1)) as f32;
                    }
                    let lv = g("PRM_EQ_GEQ_LEVEL") as f32;
                    paths(|f| geq_db(&b, lv, f))
                } else {
                    let p = Para {
                        low_cut: low_cut_index(g("PRM_EQ_LOW_CUT")),
                        low_gain: g("PRM_EQ_LOW_GAIN") as f32,
                        low_mid: (
                            freq_index(g("PRM_EQ_LOWMID_FREQ")),
                            q_index(g("PRM_EQ_LOWMID_Q")),
                            g("PRM_EQ_LOWMID_GAIN") as f32,
                        ),
                        high_mid: (
                            freq_index(g("PRM_EQ_HIGHMID_FREQ")),
                            q_index(g("PRM_EQ_HIGHMID_Q")),
                            g("PRM_EQ_HIGHMID_GAIN") as f32,
                        ),
                        high_gain: g("PRM_EQ_HIGH_GAIN") as f32,
                        high_cut: high_cut_index(g("PRM_EQ_HIGH_CUT")),
                        level: g("PRM_EQ_LEVEL") as f32,
                    };
                    paths(|f| para_db(&p, f))
                };
                ui.set_insp_eq_curve(s(c));
                ui.set_insp_eq_fill(s(fill));
                1
            }
            Some(n @ (Node::Delay | Node::Delay2)) if self.insp_section == 0 => {
                ui.set_insp_delay_ms(
                    self.node_param(n, "PRM_DLY_COMMON_DLY_TIME")
                        .map_or(0, |r| self.edit.get(r)) as i32,
                );
                2
            }
            _ => 0,
        };
        ui.set_insp_extra(extra);
    }

    fn delay_sync(&mut self, ms: i32) {
        let Some(n @ (Node::Delay | Node::Delay2)) = self.insp else {
            return;
        };
        let Some(r) = self.node_param(n, "PRM_DLY_COMMON_DLY_TIME") else {
            return;
        };
        let v = (ms as i16).clamp(r.param.min, r.param.max);
        if v as i32 != ms {
            self.toast(
                format!("Delay max is {} ms: set to {v} ms", r.param.max),
                false,
            );
        }
        self.set_param(r, v);
        self.refresh_pedal(n);
        self.refresh_inspector();
        self.after_edit();
    }

    fn refresh_inspector(&mut self) {
        // inside `insp_edit` the copy's patch is already in place
        if self.in_twin {
            return self.fill_inspector();
        }
        if let Some(t) = self.staged_twin() {
            let patch = rack_ui::twin_patch(&t, &self.edit);
            let own = std::mem::replace(&mut self.edit, patch);
            self.fill_inspector();
            self.edit = own;
            let ui = self.ui();
            ui.set_insp_title(s(format!("{} 2", ui.get_insp_title())));
        } else {
            self.fill_inspector();
        }
        self.refresh_chain();
    }

    fn fill_inspector(&mut self) {
        let ui = self.ui();
        let Some(n) = self.insp else {
            ui.set_insp_open(false);
            ui.set_pedal_selected(-1);
            return;
        };
        let d = self.panel.node(n);
        ui.set_insp_open(true);
        ui.set_insp_is_amp(n == Node::Amp);
        ui.set_insp_kind(
            self.panel
                .nodes
                .iter()
                .position(|x| x.node == n)
                .unwrap_or(0) as i32,
        );
        ui.set_pedal_selected(
            self.layout
                .iter()
                .position(|x| *x == n)
                .map_or(-1, |i| i as i32),
        );
        ui.set_insp_title(s(nice(d.title)));
        ui.set_insp_subtitle(s(nice(&self.type_name(d))));
        // the amp is the one neutral block: an ivory control panel in both engine modes, so the
        // mode accent stays reserved for selection and the main action (the inspector
        // brightens this hue for arcs and tabs)
        let hue = if n == Node::Amp {
            slint::Color::from_rgb_u8(0xa8, 0x9e, 0x88)
        } else {
            self.block_hue(d, self.pedal_finish(d))
        };
        ui.set_insp_hue(hue);
        ui.set_insp_ink(ink_for(hue));
        ui.set_insp_art(self.pedal_art(d));
        ui.set_insp_has_sw(d.sw.is_some());
        ui.set_insp_on(self.node_on(d));
        ui.set_insp_variant(self.variant_sel(d).map_or(-1, |c| c as i32));
        let (types, cur): (Vec<Opt>, i32) = if n == Node::Amp && self.panel.model == AmpModel::Mk2 {
            (
                (0..=32)
                    .map(|v| Opt {
                        value: v,
                        label: s(amp_name(v as i16)),
                    })
                    .collect(),
                self.edit.get(self.panel.amp_type) as i32,
            )
        } else if let Some(r) = if n == Node::Amp {
            Some(self.panel.amp_type)
        } else {
            self.panel.ty(d, &self.edit)
        } {
            (
                r.param
                    .labels
                    .iter()
                    .map(|(v, l)| Opt {
                        value: *v as i32,
                        label: s(l),
                    })
                    .collect(),
                self.edit.get(r) as i32,
            )
        } else {
            (vec![], -1)
        };
        ui.set_insp_types(ModelRc::new(VecModel::from(types)));
        ui.set_insp_type(cur);
        let sections = self.panel.sections(d, &self.edit);
        self.insp_section = self.insp_section.min(sections.len() - 1);
        ui.set_insp_sections(ModelRc::new(VecModel::from(
            sections.iter().map(|x| s(nice(x.name))).collect::<Vec<_>>(),
        )));
        ui.set_insp_section(self.insp_section as i32);
        // switch and type live in the drawer header; amp TYPE in the grid
        let skip = |r: &ParamRef| {
            [
                d.sw,
                self.panel.ty(d, &self.edit),
                Some(self.panel.amp_type),
            ]
            .iter()
            .flatten()
            .any(|x| x.block == r.block && std::ptr::eq(x.param, r.param))
        };
        self.insp_rows = self
            .panel
            .section_params(&sections[self.insp_section], &self.edit)
            .into_iter()
            .filter(|r| !skip(r))
            .collect();
        // Amp tab: one centred row of grouped controls (gain | tone | output | solo), half a
        // column between groups. Must match the 92px cell × `k` of ui/inspector.slint.
        // The parametric EQ gets the same treatment: one centred row, one caption per band.
        let eq_bands: Vec<(&'static str, String)> = if n == Node::Eq {
            self.insp_rows
                .iter()
                .filter_map(|r| eq_band(&param_name(r.param)))
                .collect()
        } else {
            Vec::new()
        };
        let eq_row =
            n == Node::Eq && !eq_bands.is_empty() && eq_bands.len() == self.insp_rows.len();
        if (n == Node::Amp && self.insp_section == 0) || eq_row {
            const GAP: f32 = 0.75;
            let mut rows = Vec::with_capacity(self.insp_rows.len());
            let mut col = 0f32;
            let mut last = "";
            for (ri, r) in self.insp_rows.iter().enumerate() {
                let g = if eq_row {
                    eq_bands[ri].0
                } else {
                    amp_head_group(r.param.prm)
                };
                if g != last && !last.is_empty() {
                    col += GAP;
                }
                let first = g != last;
                last = g;
                let v = self.edit.get(*r);
                rows.push(ParamRow {
                    group: s(g),
                    show_group: first,
                    // the caption already says "Solo": "Boost", "Level" underneath
                    name: if eq_row {
                        s(&eq_bands[ri].1)
                    } else {
                        s(param_name(r.param)
                            .strip_prefix("Solo ")
                            .unwrap_or(&param_name(r.param)))
                    },
                    value: v as i32,
                    saved: self.saved.get(*r) as i32,
                    init: r.param.init as i32,
                    min: r.param.min as i32,
                    max: r.param.max as i32,
                    display: s(param_text(r.param, v)),
                    is_enum: !r.param.labels.is_empty(),
                    is_switch: is_switch(r.param),
                    col,
                    span: 1,
                    py: 40.0,
                    gw: 0.0,
                    goff: 0.0,
                });
                col += 1.0;
            }
            // caption width: from a group's first cell to its last
            for i in 0..rows.len() {
                if rows[i].show_group {
                    let end = rows[i..]
                        .iter()
                        .skip(1)
                        .position(|x| x.show_group)
                        .map_or(rows.len(), |j| i + 1 + j);
                    rows[i].gw = end as f32 - i as f32;
                }
            }
            ui.set_insp_cols(col);
            ui.set_insp_head_row(true);
            ui.set_insp_params(ModelRc::new(VecModel::from(rows)));
            ui.set_insp_params_h(40.0 + 92.0);
            self.refresh_extras();
            return;
        }
        ui.set_insp_head_row(false);
        // Grid layout, computed here so the UI only places cells. Parameters are grouped (a group
        // change adds a caption): by the word(s) their names share when the names say so ("Solo EQ
        // ...", "Low ...", "High ..."), else by the id prefix. Inside a group the controls (switches,
        // lists) get their own rows unless the group fits on one line. Each set is split into
        // rows of about equal width and centred on the widest one. Knobs and switches take one
        // cell, lists two. Cells keep the order of `insp_rows` (the UI addresses them by index).
        // must match the 92px cell of ui/inspector.slint
        const MAX_COLS: i32 = 8;
        const CELL_H: f32 = 108.0;
        const SWITCH_H: f32 = 64.0;
        const CAPTION_H: f32 = 40.0;
        let n = self.insp_rows.len();
        let spans: Vec<i32> = self
            .insp_rows
            .iter()
            .map(|r| {
                if !r.param.labels.is_empty() && !is_switch(r.param) {
                    2
                } else {
                    1
                }
            })
            .collect();
        let full: Vec<String> = self.insp_rows.iter().map(|r| param_name(r.param)).collect();
        let (groups, names): (Vec<String>, Vec<String>) = match name_groups(&full) {
            Some(v) => v.into_iter().unzip(),
            None => (
                self.insp_rows
                    .iter()
                    .map(|r| nice(&group_of(r.param)))
                    .collect(),
                full,
            ),
        };
        // a group is every parameter with its caption, wherever they sit in the list
        let mut runs: Vec<Vec<usize>> = Vec::new();
        for i in 0..n {
            match runs
                .iter_mut()
                .find(|r| !groups[i].is_empty() && groups[r[0]] == groups[i])
            {
                Some(r) => r.push(i),
                None => runs.push(vec![i]),
            }
        }
        // lines of cells: indices, width in columns, height, run they belong to
        struct Line {
            idx: Vec<usize>,
            w: i32,
            h: f32,
            run: usize,
        }
        let mut lines: Vec<Line> = Vec::new();
        for (ri, members) in runs.iter().enumerate() {
            // Keep compact effects together, e.g. Solo Boost beside the Booster knobs.
            let sets = if members.iter().map(|&i| spans[i]).sum::<i32>() <= MAX_COLS {
                vec![members.clone()]
            } else {
                let (controls, knobs): (Vec<_>, Vec<_>) = members.iter().copied().partition(|&i| {
                    let param = self.insp_rows[i].param;
                    !param.labels.is_empty() || is_switch(param)
                });
                vec![controls, knobs]
            };
            for set in sets.into_iter().filter(|set| !set.is_empty()) {
                let total: i32 = set.iter().map(|&i| spans[i]).sum();
                let n_rows = ((total + MAX_COLS - 1) / MAX_COLS).max(1);
                let w = ((total + n_rows - 1) / n_rows)
                    .max(set.iter().map(|&i| spans[i]).max().unwrap_or(1));
                let first = lines.len();
                lines.push(Line {
                    idx: vec![],
                    w: 0,
                    h: 0.0,
                    run: ri,
                });
                for &i in &set {
                    if lines.last().unwrap().w + spans[i] > w && lines.last().unwrap().w > 0 {
                        lines.push(Line {
                            idx: vec![],
                            w: 0,
                            h: 0.0,
                            run: ri,
                        });
                    }
                    let l = lines.last_mut().unwrap();
                    l.idx.push(i);
                    l.w += spans[i];
                }
                for l in &mut lines[first..] {
                    let list = l.idx.iter().any(|&i| {
                        !self.insp_rows[i].param.labels.is_empty()
                            && !is_switch(self.insp_rows[i].param)
                    });
                    let sw_only = l.idx.iter().all(|&i| is_switch(self.insp_rows[i].param));
                    l.h = if list || !sw_only { CELL_H } else { SWITCH_H };
                }
            }
        }
        // each group is a block (its lines); small blocks share a band side by side, a gap between
        const GAP: i32 = 1;
        let run_w: Vec<i32> = (0..runs.len())
            .map(|ri| {
                lines
                    .iter()
                    .filter(|l| l.run == ri)
                    .map(|l| l.w)
                    .max()
                    .unwrap_or(1)
            })
            .collect();
        let run_h: Vec<f32> = (0..runs.len())
            .map(|ri| lines.iter().filter(|l| l.run == ri).map(|l| l.h).sum())
            .collect();
        let mut bands: Vec<Vec<usize>> = Vec::new();
        let mut band_w = 0;
        for ri in 0..runs.len() {
            match bands.last_mut() {
                Some(b) if band_w + GAP + run_w[ri] <= MAX_COLS => {
                    b.push(ri);
                    band_w += GAP + run_w[ri];
                }
                _ => {
                    bands.push(vec![ri]);
                    band_w = run_w[ri];
                }
            }
        }
        let width_of = |b: &Vec<usize>| {
            b.iter().map(|&ri| run_w[ri]).sum::<i32>() + GAP * (b.len() as i32 - 1)
        };
        let cols = bands.iter().map(width_of).max().unwrap_or(1).max(1);
        ui.set_insp_cols(cols as f32);
        let mut placed: Vec<Option<(f32, f32)>> = vec![None; n];
        // left edge (columns) and width of each group's block, for its caption
        let mut block: Vec<(f32, i32)> = vec![(0.0, 0); runs.len()];
        let mut y = 0f32;
        for (bi, b) in bands.iter().enumerate() {
            if bi > 0 {
                y += CAPTION_H;
            }
            let mut x = (cols - width_of(b)) as f32 / 2.0;
            for &ri in b {
                block[ri] = (x, run_w[ri]);
                let mut ly = y;
                for l in lines.iter().filter(|l| l.run == ri) {
                    let mut c = x + (run_w[ri] - l.w) as f32 / 2.0;
                    for &i in &l.idx {
                        placed[i] = Some((c, ly));
                        c += spans[i] as f32;
                    }
                    ly += l.h;
                }
                x += (run_w[ri] + GAP) as f32;
            }
            y += b.iter().map(|&ri| run_h[ri]).fold(0.0, f32::max);
        }
        let mut rows = Vec::with_capacity(n);
        let many = runs.len() > 1;
        for i in 0..n {
            let r = &self.insp_rows[i];
            let v = self.edit.get(*r);
            let (c, py) = placed[i].unwrap_or((0.0, 0.0));
            let ri = runs.iter().position(|m| m.contains(&i)).unwrap_or(0);
            // the group caption hangs on the topmost, leftmost cell of its group
            let top = runs[ri].iter().copied().min_by(|&x, &z| {
                let (px, pz) = (placed[x].unwrap_or_default(), placed[z].unwrap_or_default());
                (px.1, px.0)
                    .partial_cmp(&(pz.1, pz.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }) == Some(i);
            let cap = top && many && !groups[i].is_empty();
            rows.push(ParamRow {
                gw: if cap { block[ri].1 as f32 } else { 0.0 },
                goff: if cap { block[ri].0 - c } else { 0.0 },
                group: s(&groups[i]),
                show_group: cap,
                name: s(&names[i]),
                value: v as i32,
                saved: self.saved.get(*r) as i32,
                init: r.param.init as i32,
                min: r.param.min as i32,
                max: r.param.max as i32,
                display: s(param_text(r.param, v)),
                is_enum: !r.param.labels.is_empty(),
                is_switch: is_switch(r.param),
                col: c,
                span: spans[i],
                py,
            });
        }
        ui.set_insp_params(ModelRc::new(VecModel::from(rows)));
        ui.set_insp_params_h(y);
        self.refresh_extras();
    }

    /// Raw byte write inside a block (Patch_2 routing / colour memory), streamed live like a param.
    fn set_raw(&mut self, block: usize, off: usize, bytes: &[u8]) {
        let mut b = self.edit.block(block).to_vec();
        b[off..off + bytes.len()].copy_from_slice(bytes);
        self.edit.set_block(block, &b);
        let status = self.edit.model() == AmpModel::Mk2 && block == STATUS;
        if self.is_live() && !status {
            self.dev.send(Cmd::Param {
                rel: self.edit.defs()[block].addr + off as u32,
                data: bytes.to_vec(),
            });
        }
    }

    fn set_node_on(&mut self, n: Node, on: bool) {
        let d = self.panel.node(n);
        let (sw, var) = (d.sw, d.variant);
        let Some(sw) = sw else { return };
        self.set_param(sw, on as i16);
        if let Some(v) = var {
            let c = self.p2(v.sel).min(2);
            self.set_status_byte(v.led, if on { c + 1 } else { 0 });
        }
        self.refresh_pedal(n);
        if self.insp == Some(n) {
            self.ui().set_insp_on(on);
        }
        self.after_edit();
    }

    fn set_node_type(&mut self, n: Node, v: i16) {
        if n == Node::Amp {
            let at = self.panel.amp_type;
            self.set_param(at, v);
            if let (AmpModel::Mk2, Some((f, var))) = (self.edit.model(), self.edit.amp_family()) {
                self.set_status_byte(0, f as u8);
                self.set_status_byte(12, var as u8);
            }
            self.refresh_editor();
            self.after_edit();
            return;
        }
        let d = self.panel.node(n);
        let (ty, var, rb) = (
            self.panel.ty(d, &self.edit),
            d.variant,
            self.panel.routing_block,
        );
        let Some(ty) = ty else { return };
        self.set_param(ty, v);
        if let (Some(va), Some(rb)) = (var, rb) {
            let c = self.p2(va.sel).min(2) as usize;
            self.set_raw(rb, va.asgn + c, &[v as u8]);
        }
        self.refresh_pedal(n);
        self.refresh_inspector();
        self.after_edit();
    }

    fn set_node_variant(&mut self, n: Node, c: usize) {
        let d = self.panel.node(n);
        // Gen 3: every colour is a block of its own, the amp switches to it
        if let Some(col) = d.colour.as_ref().map(|x| x.sel) {
            let (sw, on) = (d.sw, self.node_on(d));
            self.set_param(col, c.min(2) as i16);
            // issue #19: the amp can drop the block's switch when its colour changes; a block
            // that was on stays on
            if let (Some(sw), true) = (sw, on) {
                self.set_param(sw, 1);
            }
            self.refresh_rig();
            self.after_edit();
            return;
        }
        let (ty, var, on) = (d.ty, d.variant, self.node_on(d));
        let (Some(ty), Some(va), Some(rb)) = (ty, var, self.panel.routing_block) else {
            return;
        };
        self.set_raw(rb, va.sel, &[c as u8]);
        let t = self.p2(va.asgn + c) as i16;
        self.set_param(ty, t);
        if on {
            self.set_status_byte(va.led, c as u8 + 1);
        }
        // DELAY and DELAY 2 share one colour selector
        self.refresh_rig();
        self.after_edit();
    }

    /// Apply a ready-made chain order; block settings and on/off stay as they are.
    fn apply_chain_preset(&mut self, i: usize) {
        let Some(p) = chain::CHAIN_PRESETS.get(i) else {
            return;
        };
        let own = !self.hw && self.rack.rig.order.is_some();
        if p.routing == self.routing() && !own {
            return;
        }
        self.jointly(|a| {
            if p.routing != a.routing() {
                a.set_routing(p.routing);
            }
            if own {
                let rig = rack_ui::Rig {
                    order: None,
                    ..a.rack.rig.clone()
                };
                a.put_rig(rig, false);
            }
        });
        self.toast(format!("Chain: {}", p.name), false);
    }

    fn drop_pedal(&mut self, from: usize, gap: usize) {
        let rt = self.routing();
        match rt.moved(from, gap) {
            Some(r2) if r2 != rt => {
                self.set_routing(r2);
                self.toast(
                    format!("Chain: {}", PATTERN_NAMES[r2.pattern as usize]),
                    false,
                );
            }
            Some(_) => {}
            None => {
                if gap != from && gap != from + 1 {
                    self.toast("The Katana can't run blocks in this order", true);
                }
            }
        }
    }

    /// Change one parameter of the edited patch; streams it to the amp if this tone is live.
    fn set_param(&mut self, r: ParamRef, v: i16) {
        let (rel, data) = self.edit.set(r, v);
        // a second copy of a block is the PC engine's alone
        if self.is_live() && !self.in_twin {
            self.dev.send(Cmd::Param { rel, data });
        }
    }

    /// MkII Status block (panel LEDs); the Gen 3 has none.
    fn set_status_byte(&mut self, off: usize, v: u8) {
        if self.edit.model() != AmpModel::Mk2 {
            return;
        }
        let mut b = self.edit.block(STATUS).to_vec();
        b[off] = v;
        self.edit.set_block(STATUS, &b);
    }

    fn is_live(&self) -> bool {
        self.hw && self.connected && self.sel.is_some() && self.live == self.sel
    }

    // ------------------------------------------------------------------ engine mode, A/B

    fn set_mode(&mut self, hw: bool) {
        self.audition_end();
        self.hw = hw;
        let ui = self.ui();
        ui.global::<T>().set_hw(hw);
        ui.set_hw_mode(hw);
        if hw {
            self.stop_engine();
        } else if std::env::var_os("KATANA_NO_DEVICE").is_none() {
            self.start_engine();
        }
        self.midi_ports();
        // back on the amp: it may have drifted while edits stayed local
        if self.is_live() {
            self.dev.send(Cmd::Audition(Box::new(self.edit.clone())));
        }
        ui.set_ed_live(self.is_live());
        self.refresh_history();
        self.refresh_order();
        if self.sel.is_some() {
            self.refresh_inspector();
        }
    }

    // ------------------------------------------------------------------ PC DSP engine

    fn start_engine(&mut self) {
        self.stop_engine();
        self.sync_dsp();
        self.dsp.set(haze_dsp::P::Source, self.di_on as i32 as f32);
        let mut res = haze_dsp::Engine::start(self.dsp.clone(), &self.audio_cfg);
        let failed = self.audio_cfg.input.clone().or_else(|| {
            // an ASIO driver picked for the output alone
            let out = self.audio_cfg.output.clone();
            out.filter(|o| haze_dsp::asio::is_asio(Some(o)))
        });
        if let (Err(err), Some(want)) = (&res, failed) {
            // input gone (unplugged / busy): keep the app usable on the DI player
            self.toast(format!("Audio {want}: {err} — playing DI"), true);
            // an ASIO driver that will not open would take the output down with it
            let mut cfg = haze_dsp::asio::without(&self.audio_cfg);
            cfg.input = None;
            res = haze_dsp::Engine::start(self.dsp.clone(), &cfg);
        }
        match res {
            Ok(e) => {
                let ui = self.ui();
                ui.set_audio_host(s(&e.info.host));
                ui.set_audio_device(s(dev_label(
                    self.audio_cfg.output.as_deref(),
                    "System default",
                )));
                ui.set_audio_input(s(input_label(
                    e.info.input.as_deref(),
                    self.audio_cfg.channel,
                )));
                ui.set_audio_latency(e.info.latency_ms);
                ui.set_audio_running(true);
                let mut t = haze_dsp::Tuner::new(e.fs());
                t.set_reference(self.tu.reference as f32);
                self.tuner = Some(t);
                self.engine = Some(e);
                self.rack_routed = false;
                self.desk_edit = [false; 2];
                self.desk_live = false;
                self.send_rack();
                self.studio_attach();
                // a fresh chain: looper memory and the user IR went with the old one
                self.loop_frames = 0;
                self.track_mem = [false; 2];
                self.loop_export_wait = false;
                self.loop_track = 0;
                ui.set_loop_track(0);
                self.user_ir = false;
                self.nam_on = false;
                self.current_asset = Default::default();
                self.from_pin = [false; 2];
                self.nam_gen += 1;
                self.cab_a = None;
                self.cab_b = None;
                self.cab_blended = false;
                self.cab_shaped = false;
                self.dual_live = false;
                self.dual_next = None;
                self.dual_edit = false;
                self.dual_cab = false;
                self.cab_retry = false;
                self.dual_gen += 1;
                self.sync_dsp();
                ui.set_ir_name(s("built-in (per amp)"));
                ui.set_di_name(s("built-in riff"));
                if ui.get_page() == 6 {
                    self.ensure_loop_buffer();
                }
                // the library IR picked last time (FFT of ≤ 8192 samples, once per engine start)
                let last = crate::irlib::dir(self.lib.root()).join(&self.pr.ir);
                if !self.pr.ir.is_empty() && haze_dsp::stock::available(&last) {
                    self.load_wav(&last.to_string_lossy(), true);
                }
                // and the NAM capture that was playing (built on a worker thread)
                let amp = crate::irlib::nam_dir(self.lib.root()).join(&self.pr.nam);
                if !self.pr.nam.is_empty() && amp.is_file() {
                    self.load_nam(&amp, true);
                }
                self.apply_assets();
                self.meter_timer
                    .start(TimerMode::Repeated, Duration::from_millis(33), || {
                        with_app(|a| a.meter_frame())
                    });
            }
            Err(e) => self.toast(format!("Audio engine: {e}"), true),
        }
    }

    fn stop_engine(&mut self) {
        self.audition_end();
        self.meter_timer.stop();
        self.engine = None;
        self.studio_detach();
        self.listening = None;
        self.refresh_tone_match();
        self.loop_export_wait = false;
        self.tuner = None;
        let ui = self.ui();
        ui.set_audio_running(false);
        ui.set_in_level(0.0);
        ui.set_out_level(0.0);
        ui.set_desk_peaks(Default::default());
        ui.set_tuner_active(false);
        ui.set_tuner_note(s("—"));
    }

    /// 30 Hz while the engine runs: meters, clip LEDs, tuner. Nothing runs in HARDWARE mode.
    fn meter_frame(&mut self) {
        if self.rack.retry {
            self.send_rack();
        }
        self.flush_dual();
        if self.cab_retry {
            self.send_cab();
        }
        self.flush_desk();
        self.tone_match_frame();
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        e.collect_trash();
        let m = e.meters.clone();
        while let Ok(x) = e.tuner.pop() {
            if let Some(t) = self.tuner.as_mut() {
                t.push(x);
            }
        }
        // Pitch drives the harmonizer and intelligent ring mod even with the
        // window minimized. Keep the tuner's 15 Hz cadence independent of painting.
        self.meter_tick = self.meter_tick.wrapping_add(1);
        let update_pitch = self.meter_tick % 2 == 0;
        let mut pitch = None;
        if update_pitch {
            pitch = self.tuner.as_mut().and_then(haze_dsp::Tuner::estimate);
            self.dsp
                .set(haze_dsp::P::PitchMidi, pitch.map_or(-1.0, |p| p.midi_f));
        }
        let ui = self.ui();
        if ui.window().is_minimized() {
            let _ = haze_dsp::Meters::take_peak(&m.in_peak);
            let _ = haze_dsp::Meters::take_peak(&m.out_peak);
            return;
        }
        // meter ballistics: instant rise, ~300 ms fall; snaps to 0 so a silent meter stops
        // changing (an endless geometric decay would repaint the bar every frame)
        let fall = |cur: f32, new: f32| {
            if new > cur {
                new
            } else if cur < 0.002 {
                0.0
            } else {
                cur * 0.82
            }
        };
        let (ip, op) = (
            haze_dsp::Meters::take_peak(&m.in_peak),
            haze_dsp::Meters::take_peak(&m.out_peak),
        );
        if self.dual_live {
            ui.set_a_level(haze_dsp::Meters::take_peak(&m.a_peak));
            ui.set_b_level(haze_dsp::Meters::take_peak(&m.b_peak));
        }
        audio_debug(&m, &self.dsp, ip, op);
        self.desk_meters(&m);
        ui.set_in_level(fall(ui.get_in_level(), ip));
        ui.set_out_level(fall(ui.get_out_level(), op));
        for (i, flag) in [&m.in_clip, &m.out_clip].into_iter().enumerate() {
            if flag.swap(0, std::sync::atomic::Ordering::Relaxed) != 0 {
                self.clip_hold[i] = 45;
            }
            self.clip_hold[i] = self.clip_hold[i].saturating_sub(1);
        }
        ui.set_in_clip(self.clip_hold[0] > 0);
        ui.set_out_clip(self.clip_hold[1] > 0);
        {
            use std::sync::atomic::Ordering::Relaxed;
            // the status bar shows the looper on every page; progress, steps and meters only
            // change while the Practice page shows them
            let on_page = ui.get_page() == 6;
            let st = m.loop_state.load(Relaxed) as i32;
            let (pos, len) = (
                m.loop_pos.load(Relaxed) as f32,
                m.loop_len.load(Relaxed) as f32,
            );
            let fs = self.engine.as_ref().map_or(48000.0, |e| e.fs());
            ui.set_loop_state(st);
            // the master loop is gone (cleared, or replaced): there is no track 2 / 3 to point at
            if st == 0 && self.loop_track != 0 {
                self.loop_track = 0;
                ui.set_loop_track(0);
            }
            let packed = m.loop_tracks.load(Relaxed);
            let tr = [st, ((packed >> 4) & 15) as i32, ((packed >> 8) & 15) as i32];
            use slint::Model;
            let same = ui.get_loop_tracks().iter().eq(tr.iter().copied());
            if !same {
                ui.set_loop_tracks(ModelRc::new(VecModel::from(tr.to_vec())));
            }
            ui.set_loop_wait(m.loop_wait.load(Relaxed) as i32);
            // recording fills the memory, playback sweeps the loop
            let (prog, secs) = if st == 1 {
                (len / self.loop_frames.max(1) as f32, len / fs)
            } else if len > 0.0 {
                (pos / len, len / fs)
            } else {
                (0.0, 0.0)
            };
            let t = s(format!("{secs:.1} s"));
            if ui.get_loop_time() != t {
                ui.set_loop_time(t);
            }
            if on_page {
                ui.set_loop_progress(prog);
                ui.set_drum_step(m.drum_step.load(Relaxed) as i32);
            }
            if let Some(p) = self.prui.as_mut() {
                p.meters(
                    &m,
                    on_page && crate::practice::TABS_METERS.contains(&ui.get_practice_tab()),
                );
            }
        }
        if self.loop_export_wait {
            if let Some((buf, n)) = self.engine.as_mut().and_then(|e| e.take_loop_export()) {
                self.loop_export_wait = false;
                self.loop_export_done(&buf, n);
            }
        }
        self.studio_tick();
        // the speed trainer moves the tempo from the audio thread
        let bpm = self.dsp.get(haze_dsp::P::Bpm).round() as i32;
        if bpm != self.pr.bpm {
            self.pr.bpm = bpm;
            ui.set_bpm(bpm);
        }
        if self.tuner.is_some() {
            let shown = ui.get_page();
            let page = shown == 4;
            if update_pitch {
                tuner_readout(&mut self.tu, &ui, pitch, shown);
            }
            // the strobe moves every frame between estimates, only while the page shows it
            if page {
                if self.tu.needle.is_none() {
                    self.tu.drawn = None;
                }
                if let (Some(n), Some(d)) = (self.tu.needle, self.tu.drawn) {
                    // halfway per frame: settles in ~4 frames (130 ms), no stair steps at 15 Hz
                    let nd = d + (n - d) * 0.5;
                    if (nd - d).abs() > 0.02 {
                        ui.set_tuner_needle(nd);
                    }
                    self.tu.drawn = Some(nd);
                }
                if let Some(n) = self.tu.needle {
                    self.tu.strobe =
                        (self.tu.strobe + n.clamp(-50.0, 50.0) * 0.004).rem_euclid(1.0);
                    ui.set_tuner_strobe(self.tu.strobe);
                }
            }
        }
    }

    /// Bring the PC FX page up to date (built on the first visit).
    fn show_pcfx(&mut self) {
        let ui = self.ui();
        match &self.pcfx {
            Some(m) => m.refresh(&self.dsp),
            None => {
                let m = crate::pcfx::PcFxUi::new(&self.dsp);
                ui.set_pcfx_cards(m.model());
                self.pcfx = Some(m);
            }
        }
        ui.set_pcfx_bpm(self.dsp.get(haze_dsp::P::Bpm).round() as i32);
    }

    fn set_tuner_mute(&mut self, on: bool) {
        self.dsp.set(haze_dsp::P::Mute, on as i32 as f32);
        self.ui().set_tuner_mute(on);
    }

    fn set_di(&mut self, on: bool) {
        self.di_on = on;
        self.dsp.set(haze_dsp::P::Source, on as i32 as f32);
        if on {
            if let Some(e) = self.engine.as_mut() {
                e.send(haze_dsp::Cmd::RewindDi);
            }
        }
        self.ui().set_di_on(on);
    }

    // ------------------------------------------------------------------ practice suite

    /// Looper memory: 60 s stereo + one overdub layer. Zeroed pages come from calloc, so RSS
    /// grows only with what actually gets recorded. Allocated on first use, never per frame.
    fn ensure_loop_buffer(&mut self) {
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        if self.loop_frames > 0 {
            return;
        }
        let frames = (e.fs() * 60.0) as usize;
        let buf = vec![0f32; frames * 4].into_boxed_slice();
        if e.send(haze_dsp::Cmd::SetLoopBuffer(buf)) {
            self.loop_frames = frames;
        }
    }

    /// Save the loop on the audio thread as a stereo 32-bit float .wav in the export folder.
    fn loop_export(&mut self) {
        if self.loop_export_wait {
            return;
        }
        let state = self.ui().get_loop_state();
        if state == 0 || state == 1 || self.loop_frames == 0 {
            self.toast("Record a loop first", true);
            return;
        }
        let dst = vec![0f32; self.loop_frames * 2].into_boxed_slice();
        if let Some(e) = self.engine.as_mut() {
            if e.send(haze_dsp::Cmd::ExportLoop(dst)) {
                self.loop_export_wait = true;
            }
        }
    }

    fn loop_export_done(&mut self, buf: &[f32], frames: usize) {
        if frames == 0 {
            self.toast("Nothing to export (the loop was empty or replaced)", true);
            return;
        }
        let fs = self.engine.as_ref().map_or(48000, |e| e.fs() as u32);
        let dir = export_dir();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        // two exports within one second must not overwrite each other
        let path = (0..)
            .map(|n| {
                dir.join(if n == 0 {
                    format!("loop-{stamp}.wav")
                } else {
                    format!("loop-{stamp}-{n}.wav")
                })
            })
            .find(|p| !p.exists())
            .unwrap_or_else(|| dir.join(format!("loop-{stamp}.wav")));
        let r = std::fs::create_dir_all(&dir)
            .map_err(|e| e.to_string())
            .and_then(|_| haze_dsp::write_wav(&path, fs, &buf[..frames * 2]));
        match r {
            Ok(()) => self.toast(format!("Saved {}", path.display()), false),
            Err(e) => self.toast(format!("Export failed: {e}"), true),
        }
    }

    /// Load a .wav (any rate, mono or stereo, up to the 60 s of looper memory) as the loop and play it.
    fn loop_import(&mut self, path: &str) {
        self.ensure_loop_buffer();
        let (Some(e), cap) = (self.engine.as_mut(), self.loop_frames) else {
            self.toast("Start the audio engine first (PC mode)", true);
            return;
        };
        let p = std::path::PathBuf::from(path.trim().trim_matches('"'));
        let fs = e.fs();
        match haze_dsp::practice::loop_from_wav(&p, fs, cap) {
            Ok((buf, n)) => {
                if e.send(haze_dsp::Cmd::LoadLoop(buf, n)) {
                    self.track_mem = [false; 2];
                    self.toast(format!("Loop loaded: {:.1} s", n as f32 / fs), false);
                }
            }
            Err(err) => self.toast(format!("Import failed: {err}"), true),
        }
    }

    fn loop_action(&mut self, a: i32) {
        use haze_dsp::LoopAction::*;
        if a == 5 {
            self.loop_export();
            return;
        }
        self.ensure_loop_buffer();
        let act = match a {
            0 => Cycle,
            1 => Stop,
            2 => Play,
            3 => Undo,
            _ => Clear,
        };
        // STOP and PLAY move every track; the rest act on the selected one
        let track = if matches!(act, Stop | Play) {
            0
        } else {
            self.loop_track
        };
        if track > 0 && !self.track_mem[track - 1] && self.loop_frames > 0 {
            let buf = vec![0f32; self.loop_frames * 4].into_boxed_slice();
            if let Some(e) = self.engine.as_mut() {
                self.track_mem[track - 1] = e.send(haze_dsp::Cmd::SetTrackBuffer(track, buf));
            }
        }
        if let Some(e) = self.engine.as_mut() {
            e.send(if track == 0 {
                haze_dsp::Cmd::Loop(act)
            } else {
                haze_dsp::Cmd::LoopTrack(track, act)
            });
        }
        // a cleared track keeps its old samples in memory: the next use gets a fresh, zeroed buffer
        if act == Clear {
            if track == 0 {
                self.track_mem = [false; 2];
            } else {
                self.track_mem[track - 1] = false;
            }
        }
    }

    fn set_bpm(&mut self, bpm: i32) {
        let bpm = bpm.clamp(40, 240);
        self.dsp.set(haze_dsp::P::Bpm, bpm as f32);
        self.ui().set_bpm(bpm);
        self.pr.bpm = bpm;
        self.save_practice_soon();
    }

    /// Change practice settings: apply to the DSP + UI and remember them.
    fn practice(&mut self, f: impl FnOnce(&mut PracticeCfg)) {
        f(&mut self.pr);
        self.pr.apply(&self.dsp, &self.ui());
        if let Some(p) = &self.prui {
            p.show(&self.pr);
        }
        self.save_practice_soon();
    }

    fn save_practice_soon(&self) {
        self.pr_save
            .start(TimerMode::SingleShot, Duration::from_millis(600), || {
                with_app(|a| a.pr.save(a.lib.root()))
            });
    }

    /// Tap tempo: average of the last taps (reset after 2 s). Sets the drum BPM and the delay
    /// to a quarter note; the delay TIME is written into the patch, so the Katana follows when live.
    fn tap(&mut self) {
        let now = std::time::Instant::now();
        if self
            .taps
            .last()
            .is_some_and(|t| now.duration_since(*t).as_secs_f32() > 2.0)
        {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > 5 {
            self.taps.remove(0);
        }
        if self.taps.len() < 2 {
            return;
        }
        let span = now.duration_since(self.taps[0]).as_secs_f32() / (self.taps.len() - 1) as f32;
        let bpm = (60.0 / span).round() as i32;
        self.set_bpm(bpm);
        let ms = 60000.0 / bpm.clamp(40, 240) as f32;
        if let Some(e) = self.engine.as_mut() {
            e.send(haze_dsp::Cmd::DrumsRestart);
        }
        let node = self.panel.node(Node::Delay);
        let r = self
            .panel
            .section_params(&self.panel.sections(node, &self.edit)[0], &self.edit)
            .into_iter()
            .find(|r| r.param.name.contains("TIME"));
        match r {
            Some(r) if self.sel.is_some() => {
                let (lo, hi) = (r.param.min as f32, r.param.max as f32);
                let v = if r.param.max >= 1000 {
                    ms
                } else {
                    lo + (ms - 20.0) / 1980.0 * (hi - lo)
                };
                self.set_param(r, v.round().clamp(lo, hi) as i16);
                self.after_edit();
                if self.insp == Some(Node::Delay) {
                    self.refresh_inspector();
                }
            }
            _ => self.dsp.set(haze_dsp::P::DelayMs, ms),
        }
        self.toast(format!("TAP {bpm} BPM · delay {ms:.0} ms"), false);
    }

    /// LOAD IR: a .wav plays as is; a folder (an unzipped Tone3000 pack) is copied into the IR
    /// library first and its first IR plays; an empty field steps to the next library IR.
    fn load_ir(&mut self, path: &str) {
        let path = path.trim().trim_matches(|c| c == '\'' || c == '"');
        if path.is_empty() {
            return self.ir_step(1);
        }
        let p = std::path::Path::new(path);
        if p.is_dir() {
            match crate::irlib::import(self.lib.root(), p) {
                Ok(v) => {
                    self.toast(
                        format!("{} IRs in the library · ‹ › to browse", v.len()),
                        false,
                    );
                    self.load_wav(&v[0].to_string_lossy(), true);
                }
                Err(e) => self.toast(format!("IR import: {e}"), true),
            }
            return;
        }
        self.load_wav(path, true);
    }

    fn open_release_page(&mut self) {
        if !crate::t3k::open_browser(crate::update::PAGE) {
            self.toast(crate::update::PAGE, true);
        }
    }

    fn install_update(&mut self) {
        let ui = self.ui();
        let version = ui.get_new_version().to_string();
        if version.is_empty() || ui.get_update_busy() || ui.get_update_installed() {
            return;
        }

        ui.set_update_busy(true);
        ui.set_update_status(s("Downloading and installing…"));
        std::thread::spawn(move || {
            let result = crate::update::install(&version).map_err(|error| error.to_string());
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|a| {
                    let ui = a.ui();
                    ui.set_update_busy(false);
                    match result {
                        Ok(()) => {
                            ui.set_update_installed(true);
                            ui.set_update_status(s("Reopen Haze to finish the update."));
                            a.toast(
                                format!("Haze {version} installed. Reopen Haze to use it."),
                                false,
                            );
                        }
                        Err(error) => {
                            ui.set_update_status(s(
                                "Installation failed. Try again or open the release page.",
                            ));
                            a.toast(format!("Update: {error}"), true);
                        }
                    }
                });
            });
        });
    }

    fn on_new_version(&mut self, v: String) {
        let ui = self.ui();
        ui.set_new_version(s(v.clone()));
        self.toast_undo(format!("Haze {v} is out"), UndoOp::Update);
        ui.set_toast_action(s("Install"));
    }

    fn set_telemetry(&mut self, on: bool) {
        crate::telemetry::set(self.lib.root(), on);
        self.ui().set_telemetry(on);
        crate::telemetry::ping(self.lib.root(), None);
    }

    /// TONE3000 button: the intro once, then the picker.
    fn t3k_pick(&mut self) {
        if self.engine.is_none() {
            return self.toast("Switch to the PC engine first", true);
        }
        // from the window's Amps tab: an amp capture; anywhere else: a cabinet IR pack
        let ui = self.ui();
        self.t3k_kind = if ui.get_show_ir_lib() && ui.get_ir_lib_tab() == 1 {
            crate::t3k::Kind::Nam
        } else {
            crate::t3k::Kind::Ir
        };
        // no key yet: ask for it, the pick goes on once it is saved
        if crate::t3k::client_id(self.lib.root()).is_none() {
            return self.t3k_key_request();
        }
        if !self.pr.t3k_seen {
            ui.set_show_t3k(true);
            return;
        }
        self.t3k_continue();
    }

    /// The key dialog, filled with the stored key (if any).
    fn t3k_key_request(&mut self) {
        let ui = self.ui();
        ui.set_t3k_key(s(crate::t3k::client_id(self.lib.root()).unwrap_or_default()));
        ui.set_t3k_key_error(SharedString::new());
        ui.set_show_t3k_key(true);
    }

    /// Key typed into the dialog: stored in the library, then the pick that asked for it goes on.
    fn t3k_key_saved(&mut self, key: &str) {
        let ui = self.ui();
        match crate::t3k::save_key(self.lib.root(), key) {
            Ok(_) => {
                ui.set_show_t3k_key(false);
                self.toast("TONE3000 key saved", false);
                if self.engine.is_some() {
                    self.t3k_pick();
                }
            }
            Err(e) => ui.set_t3k_key_error(s(e)),
        }
    }

    /// Runs the whole pick on its own thread (browser, loopback wait, downloads); the UI hears
    /// back through the event loop. Nothing runs before the click or after the download.
    fn t3k_continue(&mut self) {
        if !self.pr.t3k_seen {
            self.pr.t3k_seen = true;
            self.save_practice_soon();
        }
        let Some(id) = crate::t3k::client_id(self.lib.root()) else {
            return;
        };
        let kind = self.t3k_kind;
        let dir = match kind {
            crate::t3k::Kind::Ir => crate::irlib::dir(self.lib.root()),
            crate::t3k::Kind::Nam => crate::irlib::nam_dir(self.lib.root()),
        };
        let _ = std::thread::Builder::new()
            .name("haze-tone3000".into())
            .spawn(move || {
                let say = |m: String| {
                    let _ = slint::invoke_from_event_loop(move || with_app(|a| a.toast(m, false)));
                };
                let r = crate::t3k::pick(&dir, &id, kind, &say);
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(|a| match r {
                        Ok(p) if kind == crate::t3k::Kind::Nam => {
                            a.load_nam(&p.files[0], true);
                            if a.ui().get_show_ir_lib() {
                                a.ir_lib_refresh();
                            }
                        }
                        Ok(p) => {
                            let n = p.files.len();
                            a.load_wav(&p.files[0].to_string_lossy(), true);
                            if a.ui().get_show_ir_lib() {
                                a.ir_lib_refresh();
                            }
                            if n > 1 {
                                a.toast(
                                    format!("{} · {n} IRs, ‹ › to browse", p.credit.line()),
                                    false,
                                );
                            }
                        }
                        Err(e) => a.toast(e, true),
                    })
                });
            });
    }

    // ------------------------------------------------------------------ IR library window

    /// (folder, file extension, trash sub-folder) of the window's tab
    fn ir_lib_kind(&self) -> (std::path::PathBuf, &'static str, &'static str) {
        if self.ui().get_ir_lib_tab() == 1 {
            (crate::irlib::nam_dir(self.lib.root()), "nam", "nam")
        } else {
            (crate::irlib::dir(self.lib.root()), "wav", "irs")
        }
    }

    fn ir_lib_tab(&mut self, t: i32) {
        self.ui().set_ir_lib_tab(t.clamp(0, 1));
        self.ir_lib_refresh();
    }

    /// Ctrl+I / the Practice page's button: list the library once and show the window.
    fn ir_library(&mut self) {
        let ui = self.ui();
        ui.set_ir_lib_rows(ModelRc::from(self.ir_rows.clone()));
        ui.set_ir_lib_amps(true);
        self.ir_lib_refresh();
        ui.set_show_ir_lib(true);
    }

    /// Re-read the tab's folder (a directory listing plus the small credit notes) into rows.
    /// Runs when the window opens and after a star, a trash or a download: never per frame.
    fn ir_lib_refresh(&mut self) {
        use crate::irlib::{self, Pack};
        let root = self.lib.root().to_path_buf();
        let (dir, ext, _) = self.ir_lib_kind();
        let favs = irlib::favourites(&root);
        let mut packs = irlib::packs(&dir, ext);
        let starred: Vec<(std::path::PathBuf, String)> = packs
            .iter()
            .flat_map(|p| {
                p.items
                    .iter()
                    .filter(|(f, _)| irlib::is_fav(&favs, &root, f))
                    .map(move |(f, l)| {
                        (
                            f.clone(),
                            if p.title == irlib::LOOSE {
                                l.clone()
                            } else {
                                format!("{} · {l}", p.title)
                            },
                        )
                    })
            })
            .collect();
        let fav_first = !starred.is_empty();
        if fav_first {
            packs.insert(
                0,
                Pack {
                    title: "★ Favourites".into(),
                    credit: None,
                    items: starred,
                },
            );
        }
        let n_files: usize = packs
            .iter()
            .skip(fav_first as usize)
            .map(|p| p.items.len())
            .sum();
        let mut rows = vec![];
        for (pi, p) in packs.iter().enumerate() {
            let n = p.items.len();
            let count = format!("{n} {}", if n == 1 { "file" } else { "files" });
            let sub = match &p.credit {
                Some(c) => format!(
                    "by {} · {} · {count}",
                    c.creator,
                    crate::t3k::license_label(&c.license)
                ),
                None if pi == 0 && fav_first => "Starred files from every pack".into(),
                None => count,
            };
            rows.push(crate::IrRow {
                header: true,
                title: s(&p.title),
                sub: s(sub),
                t3k: p.credit.is_some(),
                has_url: p.credit.as_ref().is_some_and(|c| !c.url.is_empty()),
                can_trash: !(pi == 0 && fav_first),
                fav: false,
                current: false,
                pack: pi as i32,
                item: -1,
            });
            for (ii, (f, label)) in p.items.iter().enumerate() {
                rows.push(crate::IrRow {
                    header: false,
                    title: s(label),
                    sub: SharedString::new(),
                    t3k: false,
                    has_url: false,
                    can_trash: false,
                    fav: irlib::is_fav(&favs, &root, f),
                    current: self.ir_lib_playing(f),
                    pack: pi as i32,
                    item: ii as i32,
                });
            }
        }
        let n_packs = packs.len() - fav_first as usize;
        let ui = self.ui();
        ui.set_ir_lib_summary(s(format!("{n_packs} packs · {n_files} files")));
        ui.set_ir_lib_empty(s(if ext == "nam" {
            "No amp captures yet. Get one from TONE3000 (button above), or copy .nam files (NAM A2, A1 WaveNet or LSTM) into the folder below."
        } else {
            "No IRs yet. Get a pack from TONE3000 (button above), or paste a folder of .wav IRs into the IR field of the Practice page."
        }));
        ui.set_ir_lib_folder(s(dir.display().to_string()));
        ui.set_ir_lib_nam_on(self.nam_on);
        self.ir_rows.set_vec(rows);
        self.ir_packs = packs;
    }

    fn ir_lib_playing(&self, f: &std::path::Path) -> bool {
        let name = f
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if f.extension().is_some_and(|e| e == "nam") {
            self.nam_on && name == self.pr.nam
        } else {
            self.user_ir && name == self.pr.ir
        }
    }

    fn ir_lib_file(&self, pack: i32, item: i32) -> Option<std::path::PathBuf> {
        self.ir_packs
            .get(pack as usize)?
            .items
            .get(item as usize)
            .map(|(f, _)| f.clone())
    }

    fn ir_lib_play(&mut self, pack: i32, item: i32) {
        if pack < 0 {
            // "Modelled amp": the capture stays loaded, the AMP stage switches back
            self.set_nam(false);
            return self.ir_lib_marks();
        }
        let Some(f) = self.ir_lib_file(pack, item) else {
            return;
        };
        if f.extension().is_some_and(|e| e == "nam") {
            // built on a worker thread; the marks follow when it is in
            return self.load_nam(&f, true);
        }
        self.load_wav(&f.to_string_lossy(), true);
        self.ir_lib_marks();
    }

    /// PLAYING marks after a change of what plays: rows updated in place (the list keeps its scroll).
    fn ir_lib_marks(&mut self) {
        if !self.ui().get_show_ir_lib() {
            return;
        }
        self.ui().set_ir_lib_nam_on(self.nam_on);
        // only the PLAYING marks change: rows updated in place, the list keeps its scroll
        for i in 0..self.ir_rows.row_count() {
            let Some(mut r) = self.ir_rows.row_data(i) else {
                continue;
            };
            let cur = !r.header
                && self
                    .ir_lib_file(r.pack, r.item)
                    .is_some_and(|p| self.ir_lib_playing(&p));
            if r.current != cur {
                r.current = cur;
                self.ir_rows.set_row_data(i, r);
            }
        }
    }

    fn ir_lib_fav(&mut self, pack: i32, item: i32) {
        let Some(f) = self.ir_lib_file(pack, item) else {
            return;
        };
        match crate::irlib::toggle_fav(self.lib.root(), &f) {
            Ok(_) => self.ir_lib_refresh(),
            Err(e) => self.toast(format!("Favourites: {e}"), true),
        }
    }

    fn ir_lib_trash(&mut self, pack: i32) {
        let Some(p) = self.ir_packs.get(pack as usize).cloned() else {
            return;
        };
        let (_, _, kind) = self.ir_lib_kind();
        match crate::irlib::trash(self.lib.root(), kind, &p) {
            Ok(n) => {
                let to = self.lib.root().join("trash").join(kind);
                self.toast(
                    format!("“{}”: {n} files moved to {}", p.title, to.display()),
                    false,
                );
                self.ir_lib_refresh();
            }
            Err(e) => self.toast(format!("Trash: {e}"), true),
        }
    }

    // ------------------------------------------------------------------ NAM amp captures

    /// Parse, prewarm and level a capture on a worker thread (a standard WaveNet takes a few
    /// hundred ms), then hand it to the engine; the audio thread only swaps a pointer.
    pub(crate) fn load_nam(&mut self, path: &std::path::Path, remember: bool) {
        let Some(e) = self.engine.as_ref() else {
            return self.toast("Switch to the PC engine first", true);
        };
        let fs = e.fs();
        self.nam_gen += 1;
        let gen = self.nam_gen;
        let path = path.to_path_buf();
        let credit = crate::t3k::credit(&path);
        let label = match &credit {
            Some(c) => format!("{} · {}", crate::irlib::label(&path), c.line()),
            None => crate::irlib::label(&path),
        };
        self.toast(format!("Loading amp capture {label}…"), false);
        let rig = credit.as_ref().map(|c| c.has_cab());
        let _ = std::thread::Builder::new()
            .name("haze-nam".into())
            .spawn(move || {
                let r = haze_dsp::nam::NamAmp::load_with(&path, fs, rig);
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(|a| match r {
                        _ if a.nam_gen != gen => {}
                        Ok(amp) => {
                            let Some(e) = a.engine.as_mut().filter(|e| e.fs() == fs) else {
                                return;
                            };
                            let info = format!(
                                "{} · {} MAC/sample{}",
                                amp.model.architecture,
                                amp.model.macs,
                                if amp.full_rig() {
                                    " · cab included"
                                } else {
                                    ""
                                }
                            );
                            if !e.send(haze_dsp::Cmd::SetNam(Some(Box::new(amp)))) {
                                return a.toast("Engine busy, try again", true);
                            }
                            // remembered only when it lives in the library
                            let in_lib = path.parent()
                                == Some(crate::irlib::nam_dir(a.lib.root()).as_path());
                            let keep = if in_lib {
                                path.file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            } else {
                                String::new()
                            };
                            if remember && a.pr.nam != keep {
                                a.pr.nam = keep;
                                a.save_practice_soon();
                            }
                            a.current_asset[0] = Some(path.clone());
                            a.set_nam(true);
                            a.refresh_assets();
                            a.toast(format!("Amp: {label} ({info})"), false);
                            a.ir_lib_marks();
                        }
                        Err(err) => a.toast(format!("{label}: {err}"), true),
                    })
                });
            });
    }

    /// AMP stage: the loaded capture or the modelled amp.
    fn set_nam(&mut self, on: bool) {
        self.nam_on = on;
        if !on {
            // the user's own pick beats a capture still loading
            self.nam_gen += 1;
            self.current_asset[0] = None;
            if !self.pr.nam.is_empty() {
                self.pr.nam.clear();
                self.save_practice_soon();
            }
            self.refresh_assets();
        }
        self.sync_dsp();
        if !on {
            self.toast("Amp: modelled (Katana amp types)", false);
        }
    }

    fn ir_lib_open(&mut self, pack: i32) {
        let Some(url) = self
            .ir_packs
            .get(pack as usize)
            .and_then(|p| p.credit.as_ref())
            .map(|c| c.url.clone())
        else {
            return;
        };
        if !url.starts_with("https://") || !crate::t3k::open_browser(&url) {
            self.toast(format!("Open in a browser: {url}"), false);
        }
    }

    /// ‹ / ›: previous / next IR of the library, wrapping; from the built-in cab, the first one.
    fn ir_step(&mut self, d: i32) {
        let all = crate::irlib::cabs(self.lib.root());
        let cur = all.iter().position(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy() == self.pr.ir)
        });
        let i = match cur {
            Some(i) => (i as i32 + d).rem_euclid(all.len() as i32) as usize,
            None if d < 0 => all.len() - 1,
            None => 0,
        };
        self.load_wav(&all[i].to_string_lossy(), true);
    }

    fn load_wav(&mut self, path: &str, ir: bool) {
        self.load_file(path, ir, true);
    }

    /// `remember`: keep an IR as the global choice (not for one a preset pins).
    pub(crate) fn load_file(&mut self, path: &str, ir: bool, remember: bool) {
        let path = path.trim().trim_matches(|c| c == '\'' || c == '"');
        let path = std::path::Path::new(path);
        let Some(e) = self.engine.as_mut() else {
            self.toast("Switch to the PC engine first", true);
            return;
        };
        let fs = e.fs();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let res = if ir {
            haze_dsp::conv::load_wav(path, fs, Some(8192))
                .map(|mut x| {
                    // downloaded IRs come at any level: match the built-in cabs
                    haze_dsp::conv::level_by_band(&mut x, fs);
                    x
                })
                .map(|x| {
                    self.cab_a = Some((name.clone(), x));
                    // a full queue is retried from the meter timer
                    self.send_cab();
                    true
                })
        } else {
            haze_dsp::conv::load_wav(path, fs, Some(fs as usize * 300))
                .map(|x| e.send(haze_dsp::Cmd::SetDi(Box::new(x))))
        };
        match res {
            Ok(true) if ir => {
                self.user_ir = true;
                self.sync_dsp();
                // a TONE3000 IR shows its credit wherever its name shows (the terms ask for it)
                let label = match crate::t3k::credit(path) {
                    Some(c) => format!("{} · {}", crate::irlib::label(path), c.line()),
                    None => crate::irlib::label(path),
                };
                self.ui().set_ir_name(s(&label));
                self.toast(format!("Cab IR: {label}"), false);
                // remembered only when it lives in the library (a pasted path may go away)
                let in_lib = path.parent() == Some(crate::irlib::dir(self.lib.root()).as_path());
                let keep = if in_lib { name } else { String::new() };
                self.current_asset[1] = Some(path.to_path_buf());
                self.refresh_assets();
                if remember && self.pr.ir != keep {
                    self.pr.ir = keep;
                    self.save_practice_soon();
                }
            }
            Ok(true) => {
                self.ui().set_di_name(s(&name));
                self.set_di(true);
                self.toast(format!("DI: {name}"), false);
            }
            Ok(false) => self.toast("Engine busy, try again", true),
            Err(err) => self.toast(format!("{name}: {err}"), true),
        }
    }

    /// Mirror the edited Katana patch into the PC engine's parameters (cheap: atomics only).
    pub(crate) fn sync_dsp(&mut self) {
        use haze_dsp::P;
        let d = self.dsp.clone();
        let e = &self.edit;
        let norm = |r: ParamRef| {
            let v = e.get(r) as f32;
            ((v - r.param.min as f32) / ((r.param.max - r.param.min) as f32).max(1.0))
                .clamp(0.0, 1.0)
        };
        // amp panel knobs
        for k in &self.panel.knobs {
            let v = norm(k.r);
            match k.label.to_uppercase().as_str() {
                "GAIN" => d.set(P::AmpGain, v),
                "BASS" => d.set(P::AmpBass, v),
                "MIDDLE" => d.set(P::AmpMid, v),
                "TREBLE" => d.set(P::AmpTreble, v),
                "PRESENCE" => d.set(P::AmpPresence, v),
                "VOLUME" => d.set(P::AmpMaster, v),
                _ => {}
            }
        }
        let voicing = (self.rack.rig.voicing).unwrap_or_else(|| voicing_of_patch(e));
        d.set(P::AmpVoicing, voicing as f32);
        d.set(
            P::CabIr,
            if self.user_ir {
                3.0
            } else {
                haze_dsp::conv::CAB_SLOTS[haze_dsp::conv::cab_of(voicing)] as f32
            },
        );
        d.set(P::AmpSag, haze_dsp::blocks::sag_of(voicing));
        d.set(P::NamOn, if self.nam_on { 1.0 } else { 0.0 });

        // pedals: on/off, type, and the knobs found by name in the first section
        let node = |n: Node| self.panel.node(n);
        let find = |n: Node, keys: &[&str]| -> Option<ParamRef> {
            let nd = node(n);
            self.panel
                .section_params(&self.panel.sections(nd, e)[0], e)
                .into_iter()
                .find(|r| keys.iter().any(|k| r.param.name.contains(k)))
        };
        let knob = |n: Node, keys: &[&str], def: f32| find(n, keys).map_or(def, norm);
        let ty = |n: Node| self.type_name(node(n)).to_uppercase();

        d.set(P::GateOn, self.node_on(node(Node::Ns)) as i32 as f32);
        d.set(
            P::GateThreshDb,
            -80.0 + 50.0 * knob(Node::Ns, &["THRESHOLD"], 0.3),
        );

        let bt = ty(Node::Booster);
        d.set(P::DriveOn, self.node_on(node(Node::Booster)) as i32 as f32);
        // the Katana's 24 booster types on the 9 drive models (`blocks::DRIVE_MODELS`); the
        // boosts stay clean: a MID BOOST ahead of a high-gain amp tightens, it never fuzzes
        let model = match bt.as_str() {
            "CLEAN BOOST" => 6,
            "MID BOOST" => 7,
            "TREBLE BOOST" => 8,
            "CENTA OD" => 1,
            "BLUES DRIVE" | "CRUNCH OD" | "NATURAL OD" => 2,
            "FAT DS" | "LEAD DS" | "DISTORTION" | "RAT" | "GUV DS" | "DST+" => 3,
            "OCT FUZZ" | "'60S FUZZ" | "MUFF FUZZ" => 4,
            "METAL DS" | "METAL ZONE" | "HM-2" | "METAL CORE" => 5,
            _ => 0,
        };
        d.set(P::DriveModel, model as f32);
        d.set(P::DriveAmt, knob(Node::Booster, &["DRIVE"], 0.5));
        d.set(P::DriveTone, knob(Node::Booster, &["TONE"], 0.5));
        d.set(P::DriveLevel, knob(Node::Booster, &["LEVEL"], 0.5));

        // a param by block and PRM name, raw value (0 when the patch has no such param)
        let raw = |block: &str, prm: &str| e.value(block, prm) as f32;
        // a param of node `n` by its MkII PRM name, resolved for MkII or active Gen 3 colour slot
        let raw_node = |n: Node, prm: &str| self.node_param(n, prm).map_or(0, |r| e.get(r)) as f32;
        // pre-amp placement follows the chain pattern the patch uses
        let layout = self.routing().layout();
        let at = |n: Node| layout.iter().position(|x| *x == n).unwrap_or(usize::MAX);
        let pre_amp = |n: Node| at(n) < at(Node::Amp);

        // MOD block, or FX when MOD is off
        let mod_kind = |t: &str| {
            if t.contains("CHORUS") {
                Some(0)
            } else if t.contains("FLANGER") {
                Some(1)
            } else if t.contains("PHASER") {
                Some(2)
            } else if t.contains("TREMOLO") {
                Some(3)
            } else if t.contains("ROTARY") || t.contains("UNI-V") || t.contains("VIBE") {
                Some(4)
            } else if t.contains("FLNGR") {
                Some(1)
            } else if t == "DC-30" {
                Some(0)
            } else {
                None
            }
        };
        let pick = [Node::Mod, Node::Fx].into_iter().find_map(|n| {
            if self.node_on(node(n)) {
                mod_kind(&ty(n)).map(|k| (n, k))
            } else {
                None
            }
        });
        d.set(P::ModOn, pick.is_some() as i32 as f32);
        if let Some((n, k)) = pick {
            d.set(P::ModSlot, (n == Node::Fx) as i32 as f32);
            d.set(P::ModType, k as f32);
            d.set(P::ModPre, pre_amp(n) as i32 as f32);
            d.set(P::ModRate, 0.1 + 7.9 * knob(n, &["RATE"], 0.3).powi(2));
            d.set(P::ModDepth, knob(n, &["DEPTH"], 0.5));
            d.set(P::ModMix, if k == 3 { 1.0 } else { 0.5 });
        }

        // the other MOD / FX types: one effect unit per slot (`haze_dsp::fxunit::FX_KINDS`)
        for (slot, n) in [Node::Mod, Node::Fx].into_iter().enumerate() {
            use haze_dsp::{EqKey, Params};
            let v = |prm: &str| raw_node(n, &format!("PRM_FX1_{prm}"));
            let pct = |prm: &str| v(prm) / 100.0;
            // BOSS effect LEVELs that start at 50 have unity there (100 = +6 dB)
            let lvl = |prm: &str| v(prm) / 50.0;
            let t = ty(n);
            let (kind, vals): (i32, [f32; 10]) = match t.as_str() {
                _ if !self.node_on(node(n)) => (0, [0.0; 10]),
                // POLARITY 0 = DOWN, 1 = UP (the unit's V5 is 1 = down)
                "T.WAH" => (
                    1,
                    [
                        0.0,
                        pct("TWAH_FREQ"),
                        pct("TWAH_PEAK"),
                        pct("TWAH_SENS"),
                        1.0,
                        1.0 - v("TWAH_POLARITY"),
                        lvl("TWAH_LEVEL"),
                        pct("TWAH_D_LEVEL"),
                        0.0,
                        1.0,
                    ],
                ),
                "AUTO WAH" => (
                    1,
                    [
                        1.0,
                        pct("AWAH_FREQ"),
                        pct("AWAH_PEAK"),
                        0.1 + 0.1 * v("AWAH_RATE"),
                        pct("AWAH_DEPTH"),
                        0.0,
                        lvl("AWAH_LEVEL"),
                        pct("AWAH_D_LEVEL"),
                        0.0,
                        1.0,
                    ],
                ),
                "PEDAL WAH" => (
                    1,
                    [
                        2.0,
                        pct("SUBWAH_PDLPOS"),
                        0.45,
                        0.0,
                        0.0,
                        0.0,
                        pct("SUBWAH_E_LEVEL"),
                        pct("SUBWAH_D_LEVEL"),
                        pct("SUBWAH_MIN"),
                        pct("SUBWAH_MAX"),
                    ],
                ),
                "WAH 95E" => (
                    1,
                    [
                        2.0,
                        pct("EVH_WAH_PEDAL_POS"),
                        0.5,
                        0.0,
                        0.0,
                        0.0,
                        pct("EVH_WAH_EFFECT_LEVEL"),
                        pct("EVH_WAH_DIRECT_MIX"),
                        pct("EVH_WAH_PEDAL_MIN"),
                        pct("EVH_WAH_PEDAL_MAX"),
                    ],
                ),
                "OCTAVE" => (
                    2,
                    [
                        -12.0,
                        pct("OCTAVE_LEVEL"),
                        0.0,
                        0.0,
                        pct("OCTAVE_D_LEVEL"),
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ),
                "HEAVY OCTAVE" | "HEAVY OCT" => (
                    2,
                    [
                        -12.0,
                        pct("HEAVY_OCTAVE_1OCT_LEVEL"),
                        -24.0,
                        pct("HEAVY_OCTAVE_2OCT_LEVEL"),
                        pct("HEAVY_OCTAVE_DIRECT_LEVEL"),
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ),
                "PITCH SHIFTER" | "PITCH SHIFT" => {
                    let two = v("PITCHSHIFT_VOICE") >= 1.0;
                    (
                        2,
                        [
                            v("PITCHSHIFT_PITCH1") + 0.01 * v("PITCHSHIFT_FINE1"),
                            pct("PITCHSHIFT_LEVEL1"),
                            v("PITCHSHIFT_PITCH2") + 0.01 * v("PITCHSHIFT_FINE2"),
                            if two { pct("PITCHSHIFT_LEVEL2") } else { 0.0 },
                            pct("PITCHSHIFT_D_LEVEL"),
                            pct("PITCHSHIFT_FEEDBACK"),
                            v("PITCHSHIFT_PREDELAY1"),
                            0.0,
                            0.0,
                            0.0,
                        ],
                    )
                }
                // HARMONY 0..28 = −2 oct .. +2 oct in scale steps, 14 = the played note
                "HARMONIST" => {
                    let two = v("HARMONIST_VOICE") >= 1.0;
                    let steps = |prm: &str| (v(prm) as i32).min(28) as f32 - 14.0;
                    (
                        2,
                        [
                            steps("HARMONIST_HARMONY1"),
                            pct("HARMONIST_LEVEL1"),
                            steps("HARMONIST_HARMONY2"),
                            if two { pct("HARMONIST_LEVEL2") } else { 0.0 },
                            pct("HARMONIST_D_LEVEL"),
                            pct("HARMONIST_FEEDBACK"),
                            v("HARMONIST_PREDELAY1"),
                            1.0,
                            0.0,
                            0.0,
                        ],
                    )
                }
                "PEDAL BEND" => (
                    2,
                    [
                        v("PEDAL_BEND_PITCH_MAX") * pct("PEDAL_BEND_PEDAL_POSITION"),
                        pct("PEDAL_BEND_EFFECT_LEVEL"),
                        0.0,
                        0.0,
                        pct("PEDAL_BEND_DIRECT_MIX"),
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ),
                "SLOW GEAR" => (
                    3,
                    [
                        pct("SLOWGEAR_SENS"),
                        0.05 + 0.025 * v("SLOWGEAR_RISETIME"),
                        1.5 * pct("SLOWGEAR_LEVEL"),
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ),
                "VIBRATO" => (
                    4,
                    [
                        0.2 + 0.1 * v("VIBRATO_RATE"),
                        pct("VIBRATO_DEPTH"),
                        lvl("VIBRATO_LEVEL"),
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ),
                "RING MOD" => {
                    let smart = v("RINGMOD_MODE") >= 1.0;
                    let f = pct("RINGMOD_FREQ");
                    (
                        5,
                        [
                            if smart {
                                0.25 + 3.75 * f
                            } else {
                                20.0 * 100f32.powf(f)
                            },
                            smart as i32 as f32,
                            pct("RINGMOD_E_LEVEL"),
                            pct("RINGMOD_D_LEVEL"),
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                        ],
                    )
                }
                "HUMANIZER" => (
                    6,
                    [
                        v("HUMANIZER_VOWEL1"),
                        v("HUMANIZER_VOWEL2"),
                        0.1 + 0.1 * v("HUMANIZER_RATE"),
                        pct("HUMANIZER_DEPTH"),
                        v("HUMANIZER_MODE"),
                        pct("HUMANIZER_SENS"),
                        pct("HUMANIZER_MANUAL"),
                        1.4 * pct("HUMANIZER_LEVEL"),
                        0.0,
                        0.0,
                    ],
                ),
                "SLICER" => (
                    7,
                    [
                        v("SLICER_PATTERN"),
                        2.0 + 0.22 * v("SLICER_RATE"),
                        lvl("SLICER_EFFECT_LEVEL"),
                        pct("SLICER_DIRECT_LEVEL"),
                        0.6,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ),
                "AC.GUITAR SIM" | "AC.GTR SIM" => (
                    8,
                    [
                        0.24 * v("ACSIM_LOW") - 2.0,
                        8.0 * pct("ACSIM_BODY"),
                        0.24 * v("ACSIM_TOP") + 4.0,
                        lvl("ACSIM_LEVEL"),
                        -6.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ),
                "AC.PROCESSOR" | "AC.PROCESS" => {
                    let body = [3.0, 5.0, 2.0, 6.0][(v("ACPROCESS_TYPE") as usize).min(3)];
                    (
                        8,
                        [
                            0.24 * v("ACPROCESS_BASS"),
                            body,
                            0.24 * v("ACPROCESS_TREBLE") + 2.0,
                            lvl("ACPROCESS_LEVEL"),
                            0.24 * v("ACPROCESS_MID"),
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                        ],
                    )
                }
                "GUITAR SIM" => {
                    // (low, body, top, mid) of each pickup / body change
                    let (lo, bo, tp, md) = [
                        (3.0, 3.0, -4.0, 2.0),
                        (-3.0, -1.0, 5.0, -3.0),
                        (-2.0, 1.0, 3.0, 0.0),
                        (1.0, 6.0, 0.0, -2.0),
                        (0.0, 6.0, 1.0, -2.0),
                        (-2.0, 6.0, 5.0, -6.0),
                        (-3.0, 6.0, 6.0, -7.0),
                        (-4.0, 5.0, 4.0, -6.0),
                    ][(v("GTRSIM_TYPE") as usize).min(7)];
                    (
                        8,
                        [
                            lo + 0.24 * v("GTRSIM_LOW"),
                            bo * (0.5 + pct("GTRSIM_BODY")),
                            tp + 0.24 * v("GTRSIM_HIGH"),
                            lvl("GTRSIM_LEVEL"),
                            md,
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                        ],
                    )
                }
                _ => (0, [0.0; 10]),
            };
            d.set_i(Params::fx(slot, EqKey::On), (kind > 0) as i32 as f32);
            if kind > 0 {
                d.set_i(Params::fx(slot, EqKey::Kind), kind as f32);
                d.set_i(Params::fx(slot, EqKey::Pre), pre_amp(n) as i32 as f32);
                for (k, x) in vals.into_iter().enumerate() {
                    d.set_i(Params::fx(slot, EqKey::V(k)), x);
                }
            }
        }

        // COMP / LIMITER in the MOD or FX slot
        let comp = [Node::Mod, Node::Fx].into_iter().find(|n| {
            let t = ty(*n);
            self.node_on(node(*n)) && (t == "COMP" || t == "LIMITER")
        });
        d.set(P::CompOn, comp.is_some() as i32 as f32);
        if let Some(n) = comp {
            let v = |prm: &str| raw_node(n, prm);
            d.set(P::CompSlot, (n == Node::Fx) as i32 as f32);
            d.set(P::CompPre, pre_amp(n) as i32 as f32);
            let (thresh, ratio, att, rel, level, tone) = if ty(n) == "COMP" {
                // BOSS COMP family: SUSTAIN lowers the threshold and raises the ratio together
                let s = v("PRM_FX1_ADCOMP_SUSTAIN");
                let soft = matches!(v("PRM_FX1_ADCOMP_TYPE") as i32, 2 | 6);
                let colour = match v("PRM_FX1_ADCOMP_TYPE") as i32 {
                    1 => 3.0,
                    5 => -3.0,
                    _ => 0.0,
                };
                let ratio: f32 = (2.0 + 0.08 * s) * if soft { 0.6 } else { 1.0 };
                (
                    -10.0 - 0.35 * s,
                    ratio.max(1.2),
                    2.0 + 0.5 * v("PRM_FX1_ADCOMP_ATTACK"),
                    180.0,
                    v("PRM_FX1_ADCOMP_LEVEL"),
                    0.2 * v("PRM_FX1_ADCOMP_TONE") + colour,
                )
            } else {
                const RATIOS: [f32; 18] = [
                    1.0, 1.2, 1.4, 1.6, 1.8, 2.0, 2.3, 2.6, 3.0, 3.5, 4.0, 5.0, 6.0, 8.0, 10.0,
                    20.0, 40.0, 100.0,
                ];
                (
                    -0.4 * v("PRM_FX1_LIMITER_THRESHOLD"),
                    RATIOS[(v("PRM_FX1_LIMITER_RATIO") as usize).min(17)],
                    0.1 + 0.3 * v("PRM_FX1_LIMITER_ATTACK"),
                    20.0 + 9.8 * v("PRM_FX1_LIMITER_RELEASE"),
                    v("PRM_FX1_LIMITER_LEVEL"),
                    0.0,
                )
            };
            // auto make-up for a guitar playing around −18 dBFS, LEVEL 50 = unity on top
            let auto = (-18.0 - thresh).max(0.0) * (1.0 - 1.0 / ratio);
            d.set(P::CompThreshDb, thresh);
            d.set(P::CompRatio, ratio);
            d.set(P::CompAttackMs, att);
            d.set(P::CompReleaseMs, rel);
            d.set(P::CompMakeupDb, auto + 0.3 * (level - 50.0));
            d.set(P::CompToneDb, tone);
        }

        // EQ slots: EQ, EQ 2 and a PARAMETRIC / GRAPHIC EQ in the MOD or FX slot
        {
            use crate::eqcurve::{freq_index, high_cut_index, low_cut_index, q_index};
            use haze_dsp::{EqKey, Params};
            let gen3 = e.model() == katana_core::Model::Gen3;
            let set_eq =
                |slot: usize, on: bool, pre: bool, geq: bool, get: &dyn Fn(&str) -> f32| {
                    d.set_i(Params::eq(slot, EqKey::On), on as i32 as f32);
                    if !on {
                        return;
                    }
                    let mut vals = [0f32; 11];
                    if geq {
                        const BANDS: [&str; 10] = [
                            "31Hz", "62Hz", "125Hz", "250Hz", "500Hz", "1kHz", "2kHz", "4kHz",
                            "8kHz", "16kHz",
                        ];
                        for (i, x) in vals.iter_mut().take(10).enumerate() {
                            *x = get(BANDS[i]);
                        }
                        vals[10] = get("LEVEL");
                    } else {
                        let i = |name: &str| get(name) as i16;
                        vals = [
                            low_cut_index(i("LOW_CUT")).unwrap_or(0.0),
                            get("LOW_GAIN"),
                            freq_index(i("LOWMID_FREQ")),
                            q_index(i("LOWMID_Q")),
                            get("LOWMID_GAIN"),
                            freq_index(i("HIGHMID_FREQ")),
                            q_index(i("HIGHMID_Q")),
                            get("HIGHMID_GAIN"),
                            get("HIGH_GAIN"),
                            high_cut_index(i("HIGH_CUT")).unwrap_or(0.0),
                            get("LEVEL"),
                        ];
                    }
                    d.set_i(Params::eq(slot, EqKey::Pre), pre as i32 as f32);
                    d.set_i(Params::eq(slot, EqKey::Kind), geq as i32 as f32);
                    for (k, x) in vals.iter().enumerate() {
                        d.set_i(Params::eq(slot, EqKey::V(k)), *x);
                    }
                };
            let rt = self.routing();
            if gen3 {
                for (slot, each, peq, geq_b) in [
                    (0, "EQ_EACH(1)", "EQ_PEQ(1)", "EQ_GE10(1)"),
                    (1, "EQ_EACH(2)", "EQ_PEQ(2)", "EQ_GE10(2)"),
                ] {
                    let on = raw(each, "PRMID_PATCH_EQ_EACH_SW") != 0.0;
                    let pre = raw(each, "PRMID_PATCH_EQ_EACH_POSITION") == 0.0;
                    let geq = raw(each, "PRMID_PATCH_EQ_EACH_TYPE") == 1.0;
                    set_eq(slot, on, pre, geq, &|name| {
                        let (block, prm) = match (geq, name) {
                            (true, "31Hz") => (geq_b, "PRMID_PATCH_EQ_GE10_31Hz"),
                            (true, "62Hz") => (geq_b, "PRMID_PATCH_EQ_GE10_62Hz"),
                            (true, "125Hz") => (geq_b, "PRMID_PATCH_EQ_GE10_125Hz"),
                            (true, "250Hz") => (geq_b, "PRMID_PATCH_EQ_GE10_250Hz"),
                            (true, "500Hz") => (geq_b, "PRMID_PATCH_EQ_GE10_500Hz"),
                            (true, "1kHz") => (geq_b, "PRMID_PATCH_EQ_GE10_1kHz"),
                            (true, "2kHz") => (geq_b, "PRMID_PATCH_EQ_GE10_2kHz"),
                            (true, "4kHz") => (geq_b, "PRMID_PATCH_EQ_GE10_4kHz"),
                            (true, "8kHz") => (geq_b, "PRMID_PATCH_EQ_GE10_8kHz"),
                            (true, "16kHz") => (geq_b, "PRMID_PATCH_EQ_GE10_16kHz"),
                            (true, _) => (geq_b, "PRMID_PATCH_EQ_GE10_LEVEL"),
                            (false, "LOW_CUT") => (peq, "PRMID_PATCH_EQ_PEQ_LOW_CUT"),
                            (false, "LOW_GAIN") => (peq, "PRMID_PATCH_EQ_PEQ_LOW_GAIN"),
                            (false, "LOWMID_FREQ") => (peq, "PRMID_PATCH_EQ_PEQ_LOWMID_FREQ"),
                            (false, "LOWMID_Q") => (peq, "PRMID_PATCH_EQ_PEQ_LOWMID_Q"),
                            (false, "LOWMID_GAIN") => (peq, "PRMID_PATCH_EQ_PEQ_LOWMID_GAIN"),
                            (false, "HIGHMID_FREQ") => (peq, "PRMID_PATCH_EQ_PEQ_HIGHMID_FREQ"),
                            (false, "HIGHMID_Q") => (peq, "PRMID_PATCH_EQ_PEQ_HIGHMID_Q"),
                            (false, "HIGHMID_GAIN") => (peq, "PRMID_PATCH_EQ_PEQ_HIGHMID_GAIN"),
                            (false, "HIGH_GAIN") => (peq, "PRMID_PATCH_EQ_PEQ_HIGH_GAIN"),
                            (false, "HIGH_CUT") => (peq, "PRMID_PATCH_EQ_PEQ_HIGH_CUT"),
                            (false, _) => (peq, "PRMID_PATCH_EQ_PEQ_LEVEL"),
                        };
                        raw(block, prm)
                    });
                }
            } else {
                for (slot, on, pre, block) in [
                    (0, self.node_on(node(Node::Eq)), !rt.eq_post, "Patch_0"),
                    (
                        1,
                        raw("Eq(2)", "PRM_EQ_SW") != 0.0,
                        raw("Patch_1", "PRM_POSITION_EQ2") == 0.0,
                        "Eq(2)",
                    ),
                ] {
                    let geq = raw(block, "PRM_EQ_TYPE") == 1.0;
                    set_eq(slot, on, pre, geq, &|name| {
                        let prm = if geq {
                            match name {
                                "31Hz" => "PRM_EQ_GEQ_BAND1",
                                "62Hz" => "PRM_EQ_GEQ_BAND2",
                                "125Hz" => "PRM_EQ_GEQ_BAND3",
                                "250Hz" => "PRM_EQ_GEQ_BAND4",
                                "500Hz" => "PRM_EQ_GEQ_BAND5",
                                "1kHz" => "PRM_EQ_GEQ_BAND6",
                                "2kHz" => "PRM_EQ_GEQ_BAND7",
                                "4kHz" => "PRM_EQ_GEQ_BAND8",
                                "8kHz" => "PRM_EQ_GEQ_BAND9",
                                "16kHz" => "PRM_EQ_GEQ_BAND10",
                                _ => "PRM_EQ_GEQ_LEVEL",
                            }
                        } else {
                            match name {
                                "LOW_CUT" => "PRM_EQ_LOW_CUT",
                                "LOW_GAIN" => "PRM_EQ_LOW_GAIN",
                                "LOWMID_FREQ" => "PRM_EQ_LOWMID_FREQ",
                                "LOWMID_Q" => "PRM_EQ_LOWMID_Q",
                                "LOWMID_GAIN" => "PRM_EQ_LOWMID_GAIN",
                                "HIGHMID_FREQ" => "PRM_EQ_HIGHMID_FREQ",
                                "HIGHMID_Q" => "PRM_EQ_HIGHMID_Q",
                                "HIGHMID_GAIN" => "PRM_EQ_HIGHMID_GAIN",
                                "HIGH_GAIN" => "PRM_EQ_HIGH_GAIN",
                                "HIGH_CUT" => "PRM_EQ_HIGH_CUT",
                                _ => "PRM_EQ_LEVEL",
                            }
                        };
                        raw(block, prm)
                    });
                }
            }
            let fx_eq = [Node::Mod, Node::Fx].into_iter().find(|n| {
                let t = ty(*n);
                self.node_on(node(*n)) && (t.contains(" EQ") || t == "GEQ" || t == "PEQ")
            });
            match fx_eq {
                Some(n) => {
                    let geq = matches!(ty(n).as_str(), "GRAPHIC EQ" | "GEQ");
                    let pfx = if geq { "PRM_FX1_GEQ_" } else { "PRM_FX1_PEQ_" };
                    d.set(P::FxEqSlot, (n == Node::Fx) as i32 as f32);
                    set_eq(2, true, pre_amp(n), geq, &|name| {
                        let key = if geq {
                            match name {
                                "31Hz" => "BAND1",
                                "62Hz" => "BAND2",
                                "125Hz" => "BAND3",
                                "250Hz" => "BAND4",
                                "500Hz" => "BAND5",
                                "1kHz" => "BAND6",
                                "2kHz" => "BAND7",
                                "4kHz" => "BAND8",
                                "8kHz" => "BAND9",
                                "16kHz" => "BAND10",
                                _ => "LEVEL",
                            }
                        } else {
                            name
                        };
                        raw_node(n, &format!("{pfx}{key}"))
                    });
                }
                None => set_eq(2, false, false, false, &|_| 0.0),
            }
        }

        // DELAY and DELAY 2 in series, the Katana's types and levels (100 = unity)
        for (n, ps) in [
            (
                Node::Delay,
                [
                    P::DelayOn,
                    P::DelayType,
                    P::DelayMs,
                    P::DelayFeedback,
                    P::DelayMix,
                    P::DelayDirect,
                    P::DelayHiCut,
                    P::DelayModRate,
                    P::DelayModDepth,
                ],
            ),
            (
                Node::Delay2,
                [
                    P::Delay2On,
                    P::Delay2Type,
                    P::Delay2Ms,
                    P::Delay2Feedback,
                    P::Delay2Mix,
                    P::Delay2Direct,
                    P::Delay2HiCut,
                    P::Delay2ModRate,
                    P::Delay2ModDepth,
                ],
            ),
        ] {
            let v = |prm: &str| raw_node(n, prm);
            let dly_ty = match ty(n).as_str() {
                "PAN" => 1.0,
                "STEREO" => 2.0,
                "REVERSE" => 6.0,
                "ANALOG" => 7.0,
                "TAPE ECHO" => 8.0,
                "MODULATE" => 9.0,
                "SDE-3000" => 10.0,
                _ => 0.0,
            };
            d.set(ps[0], self.node_on(node(n)) as i32 as f32);
            d.set(ps[1], dly_ty);
            d.set(ps[2], v("PRM_DLY_COMMON_DLY_TIME").max(1.0));
            d.set(ps[3], v("PRM_DLY_COMMON_FEEDBACK") / 100.0);
            d.set(ps[4], v("PRM_DLY_COMMON_EFFECT_LEVEL") / 100.0);
            d.set(ps[5], v("PRM_DLY_COMMON_DIRECT_LEVEL") / 100.0);
            d.set(
                ps[6],
                crate::eqcurve::high_cut_index(v("PRM_DLY_COMMON_HICUT") as i16).unwrap_or(0.0),
            );
            d.set(ps[7], 0.05 + 0.04 * v("PRM_DLY_MOD_RATE"));
            d.set(ps[8], v("PRM_DLY_MOD_DEPTH") / 100.0);
        }

        // REVERB: TIME 1..100 is 0.1..10 s
        {
            use crate::eqcurve::{high_cut_index, low_cut_index};
            let v = |prm: &str| raw_node(Node::Reverb, prm);
            let rev_ty = match ty(Node::Reverb).as_str() {
                "ROOM" => 1.0,
                "HALL" => 3.0,
                "PLATE" => 4.0,
                "SPRING" => 5.0,
                "MODULATE" => 6.0,
                // REVERB_TYPES only defines 1, 3, 4, 5, 6; fall back to Plate (the engine default)
                _ => 4.0,
            };
            d.set(P::ReverbOn, self.node_on(node(Node::Reverb)) as i32 as f32);
            d.set(P::ReverbType, rev_ty);
            d.set(P::ReverbTime, 0.1 * v("PRM_REVERB_TIME").max(1.0));
            d.set(P::ReverbPreMs, v("PRM_REVERB_PREDELAY"));
            d.set(
                P::ReverbLowCut,
                low_cut_index(v("PRM_REVERB_LOWCUT") as i16).unwrap_or(0.0),
            );
            d.set(
                P::ReverbHighCut,
                high_cut_index(v("PRM_REVERB_HICUT") as i16).unwrap_or(0.0),
            );
            d.set(P::ReverbDensity, v("PRM_REVERB_DENSITY") / 10.0);
            d.set(P::ReverbMix, v("PRM_REVERB_EFFECT_LEVEL") / 100.0);
            d.set(P::ReverbDirect, v("PRM_REVERB_DIRECT_LEVEL") / 100.0);
        }
        self.ui()
            .set_dsp_voicing(self.rack.rig.voicing.unwrap_or(-1));
    }

    fn refresh_ab(&self) {
        let ui = self.ui();
        ui.set_ab_slot(self.ab_slot);
        ui.set_ab_has_b(self.ab_other.is_some() || self.ab_slot == 1);
    }

    /// Show snapshot `slot`. First visit to B makes it a copy of A; after that the two swap.
    fn ab_pick(&mut self, slot: i32) {
        if slot == self.ab_slot || self.sel.is_none() {
            return;
        }
        match self.ab_other.as_mut() {
            None => {
                self.ab_other = Some(self.edit.clone());
                // A keeps its undo steps; B starts its own
                let fresh = History::new(self.edit.clone());
                self.hist_other = std::mem::replace(&mut self.hist, fresh);
                self.toast("B is a copy of A. Edit B, then flip A / B to compare. Save stores the one on screen", false);
            }
            Some(other) => {
                std::mem::swap(&mut self.edit, other);
                std::mem::swap(&mut self.hist, &mut self.hist_other);
                if self.is_live() {
                    self.dev.send(Cmd::Audition(Box::new(self.edit.clone())));
                }
            }
        }
        self.ab_slot = slot;
        self.refresh_ab();
        self.refresh_editor();
        self.after_edit();
    }

    fn after_edit(&mut self) {
        if self.in_twin {
            return;
        }
        self.audition_end();
        if matches!(self.insp, Some(Node::Eq | Node::Delay | Node::Delay2))
            && self.staged_twin().is_none()
        {
            self.refresh_extras();
        }
        let stamp = self.stamp();
        if (self.hist).commit(&self.edit, std::time::Instant::now(), stamp) {
            self.rack.history.drop_redo();
            self.rack.history.end_gesture();
        }
        self.refresh_history();
        self.sync_dsp();
        let ui = self.ui();
        ui.set_ed_dirty(self.edit != self.saved || self.rack.dirty());
        if let Some(id) = self.sel.clone() {
            self.refresh_row(&id);
        }
    }

    /// Append a tone to a setlist; an empty `set` id makes a new setlist holding just this tone.
    fn add_to_setlist(&mut self, tid: &str, set: &str) {
        if set.is_empty() {
            let n = self
                .lib
                .setlists
                .iter()
                .filter(|x| x.kind == SetlistKind::Setlist)
                .count()
                + 1;
            let name = format!("Setlist {n}");
            match self
                .lib
                .add_setlist(&name, SetlistKind::Setlist, vec![tid.to_string()])
            {
                Ok(_) => {
                    self.refresh_nav();
                    self.toast(format!("Added to new setlist “{name}”"), false);
                }
                Err(e) => self.toast(e.to_string(), true),
            }
            return;
        }
        let Some(sl) = self.lib.setlists.iter().find(|x| x.id == set) else {
            return;
        };
        if sl.tones.iter().any(|t| t == tid) {
            self.toast(format!("Already in “{}”", sl.name), false);
            return;
        }
        let name = sl.name.clone();
        if let Err(e) = self
            .lib
            .update_setlist(set, |x| x.tones.push(tid.to_string()))
        {
            self.toast(e.to_string(), true);
            return;
        }
        self.refresh_nav();
        if self.nav_sel == set {
            self.refresh_list();
        }
        self.toast(format!("Added to “{name}”"), false);
    }

    fn refresh_history(&self) {
        let ui = self.ui();
        // AMP mode shows the patch only
        let rig = |can: bool| !self.hw && can;
        ui.set_can_undo(self.hist.can_undo() || rig(self.rack.history.can_undo()));
        ui.set_can_redo(self.hist.can_redo() || rig(self.rack.history.can_redo()));
    }

    /// Stamp for a step that is recorded now.
    fn stamp(&mut self) -> u64 {
        if let Some(j) = self.joint {
            return j;
        }
        self.step += 1;
        self.step
    }

    /// Everything `f` changes, in the patch and in the PC rig, is one undo step.
    fn jointly(&mut self, f: impl FnOnce(&mut App)) {
        if self.joint.is_some() {
            return f(self);
        }
        self.hist.end_gesture();
        self.rack.history.end_gesture();
        self.step += 1;
        self.joint = Some(self.step);
        f(self);
        self.joint = None;
        self.hist.end_gesture();
        self.rack.history.end_gesture();
    }

    /// One of the panel's amp types.
    fn pick_family(&mut self, f: i32) {
        self.put_voicing(None);
        let var = self.ui().get_ed_amp_var();
        let at = self.panel.amp_type;
        if self.edit.model() == AmpModel::Gen3 {
            // Gen 3: six types, VARIATION is a switch of its own
            let Some(&t) = GEN3_AMP_FAMILY.get(f as usize) else {
                return;
            };
            self.set_param(at, t);
            self.refresh_editor();
            self.after_edit();
            return;
        }
        let Some(&(_, n, vv)) = AMP_PANEL.get(f as usize) else {
            return;
        };
        self.set_param(at, if var { vv } else { n });
        self.set_status_byte(0, f as u8);
        self.set_status_byte(12, var as u8);
        self.refresh_editor();
        self.after_edit();
    }

    /// Undo (`redo == false`) or redo one edit step: the whole patch comes back, the amp gets it in one go.
    /// In PC mode the step may be one of the PC rig, or both when one gesture changed both.
    fn history_step(&mut self, redo: bool) {
        self.audition_end();
        if self.sel.is_none() {
            return;
        }
        let patch = self.hist.next_stamp(redo);
        let rig = (!self.hw)
            .then(|| self.rack.history.next_stamp(redo))
            .flatten();
        let next = match (patch, rig) {
            (Some(a), Some(b)) => Some(if redo { a.min(b) } else { a.max(b) }),
            (a, b) => a.or(b),
        };
        if next.is_none() {
            return;
        }
        if patch == next {
            let got = if redo {
                self.hist.redo(&self.edit)
            } else {
                self.hist.undo(&self.edit)
            };
            let Some(p) = got else { return };
            self.edit = p;
            if self.is_live() {
                self.dev.send(Cmd::Audition(Box::new(self.edit.clone())));
            }
            self.refresh_editor();
            self.after_edit();
        }
        if rig == next {
            self.rig_step(redo);
        }
        if self.insp.is_some() {
            self.refresh_inspector();
        }
    }

    // ------------------------------------------------------------------ amp strip

    fn refresh_slots(&self) {
        let v: Vec<Slot> = (0..9)
            .map(|i| Slot {
                label: s(SLOT_LABELS[i]),
                name: s(&self.slot_names[i]),
                current: self.connected && self.cur_slot as usize == i,
            })
            .collect();
        self.ui().set_slots(ModelRc::new(VecModel::from(v)));
    }

    fn refresh_import_hint(&self) {
        let dirs = find_bts_dirs();
        let hint = if dirs.is_empty() && cfg!(windows) {
            "No BOSS Tone Studio library found in %LOCALAPPDATA%\\Roland. Enter a .haze or .tsl file / folder below.".to_string()
        } else if dirs.is_empty() && cfg!(target_os = "macos") {
            "No BOSS Tone Studio library found in ~/Library/Application Support/Roland or on a mounted Windows volume. Enter a .haze or .tsl file / folder below.".to_string()
        } else if dirs.is_empty() {
            "No mounted Windows partition with BOSS Tone Studio found. Mount it (e.g. udisksctl mount -b /dev/nvme0n1p3) or enter a .haze or .tsl file / folder below.".to_string()
        } else {
            format!(
                "Found a BOSS Tone Studio library:\n{}\nImport is idempotent: duplicates are merged, importing again never doubles anything.",
                dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join("\n")
            )
        };
        self.ui().set_import_hint(s(hint));
    }

    /// The amp's edit buffer, read after connecting or after a channel change. Marks the tone
    /// it holds as live. After a channel change the editor follows the amp: the matching
    /// library tone opens, or the channel is added to the library first. Unsaved edits the
    /// amp had (live) are dropped like the amp dropped them, with Undo; edits the amp never
    /// had stay on screen (the amp then plays something else, so nothing streams).
    fn on_temp_patch(&mut self, p: &Patch) {
        let follow = std::mem::take(&mut self.follow_amp);
        let prev = self.live.take();
        let mut live = self.lib.find_by_content(p).map(|t| t.id.clone());
        if live.is_none() && self.sel.is_some() && self.edit.same_sound(p) {
            live = self.sel.clone();
        }
        // live before the switch: the amp held these edits and has just dropped them, so the
        // editor follows it (Undo brings them back); edits the amp never had stay on screen
        let was_live = prev.is_some() && prev == self.sel;
        let dropped = (follow && self.hw && was_live && !self.rack.dirty() && self.has_unsaved())
            .then(|| (self.sel.clone().unwrap_or_default(), self.edit.clone()));
        // rack, cab and second amp edits have no Undo to come back from, so they hold the editor
        if follow && self.hw && ((was_live && !self.rack.dirty()) || !self.has_unsaved()) {
            if live.is_none() {
                let label = SLOT_LABELS
                    .get(self.cur_slot as usize)
                    .copied()
                    .unwrap_or("?");
                match self.lib.add_patch(p.clone(), &format!("AMP · {label}"), "") {
                    Ok((id, _)) => {
                        live = Some(id);
                        self.refresh_nav();
                        self.refresh_list();
                    }
                    Err(e) => self.toast(e.to_string(), true),
                }
            }
            // the same tone reopens too when its edits were dropped: the amp plays it as stored
            if let Some(id) = live
                .clone()
                .filter(|id| self.sel.as_ref() != Some(id) || dropped.is_some())
            {
                self.select(&id);
            }
        } else if follow && self.hw && live != self.sel {
            self.toast("The amp switched channel. Your unsaved edits stay on screen; save them, then pick the channel again", false);
        }
        self.live = live;
        for id in [prev, self.live.clone()].into_iter().flatten() {
            self.refresh_row(&id);
        }
        self.ui().set_ed_live(self.is_live());
        if let Some((id, edit)) = dropped.filter(|(_, e)| *e != self.edit) {
            let name = edit.name();
            self.toast_undo(
                format!("The amp switched channel and dropped your edits to “{name}”"),
                UndoOp::Edits {
                    id,
                    edit: Box::new(edit),
                },
            );
        }
    }

    fn on_device(&mut self, e: Event) {
        match e {
            Event::PortsChanged => self.midi_ports(),
            Event::Connected {
                port,
                identity,
                model,
            } => {
                // one line on stderr: what a bug report needs to tell the models and firmwares apart
                eprintln!("katana: {port} · {} · {}", identity.hex(), model.label());
                self.connected = true;
                self.amp_model = Some(model);
                crate::telemetry::ping(
                    self.lib.root(),
                    Some(format!(
                        "{:02x}{:02x}",
                        identity.family[0], identity.family[1]
                    )),
                );
                let ui = self.ui();
                ui.set_connected(true);
                ui.set_conn_text(s("Online"));
                ui.set_amp_label(s(model.label()));
                self.toast(format!("Connected to {}", model.label()), false);
            }
            Event::Disconnected(why) => {
                self.connected = false;
                self.cur_slot = 255;
                let ui = self.ui();
                ui.set_connected(false);
                ui.set_conn_text(s("Offline"));
                self.busy("", -1.0);
                self.refresh_slots();
                self.toast(why, true);
            }
            Event::SlotNames(n) => {
                self.slot_names = n;
                self.refresh_slots();
            }
            Event::CurrentSlot(c) => {
                // the first report after connecting is not a switch
                self.follow_amp = self.cur_slot != 255;
                self.cur_slot = c;
                self.refresh_slots();
            }
            Event::TempPatch(p) => self.on_temp_patch(&p),
            Event::TempEdited { rel, data } => {
                // knob turned on the amp: follow it in the editor when this tone is live
                if self.is_live() {
                    // a knob sweep arrives as dozens of messages: apply each, draw once
                    if self.edit.apply_rel(rel, &data)
                        && !std::mem::replace(&mut self.remote_dirty, true)
                    {
                        slint::Timer::single_shot(std::time::Duration::from_millis(30), || {
                            with_app(|a| {
                                a.remote_dirty = false;
                                a.refresh_editor();
                                a.after_edit();
                            })
                        });
                    }
                } else if let Some(id) = self.live.take() {
                    self.refresh_row(&id);
                }
            }
            Event::Progress { label, done, total } => {
                self.busy(&label, done as f32 / total.max(1) as f32)
            }
            Event::SlotPatch(slot, p) => {
                self.busy("", -1.0);
                let label = SLOT_LABELS[slot as usize];
                if let Some((wslot, wp, wname)) = self.pending_write.take() {
                    if wslot == slot {
                        let stamp = local_stamp();
                        match self.lib.add_patch(
                            *p,
                            &format!("AMP · {label} (przed nadpisaniem {stamp})"),
                            "",
                        ) {
                            Ok((id, _)) => {
                                let _ = self.lib.add_setlist(
                                    &format!("{label} przed zapisem · {stamp}"),
                                    SetlistKind::Backup,
                                    vec![id],
                                );
                                self.refresh_nav();
                            }
                            Err(err) => {
                                self.toast(
                                    format!("Backup of {label} failed: {err} — write aborted"),
                                    true,
                                );
                                return;
                            }
                        }
                        self.toast(format!("{label} backed up. Writing “{wname}”…"), false);
                        self.dev.send(Cmd::WriteSlot {
                            slot,
                            patch: Box::new(wp),
                        });
                        return;
                    }
                    self.pending_write = Some((wslot, wp, wname));
                }
                match self.lib.add_patch(*p, &format!("AMP · {label}"), "") {
                    Ok((id, new)) => {
                        self.toast(
                            if new {
                                format!("Channel {label} added to the library")
                            } else {
                                format!("Channel {label} is already in the library")
                            },
                            false,
                        );
                        self.nav_sel = "all".into();
                        self.refresh_nav();
                        self.refresh_list();
                        self.select(&id);
                    }
                    Err(err) => self.toast(err.to_string(), true),
                }
            }
            Event::AllSlots(all) => {
                self.busy("", -1.0);
                let stamp = local_stamp();
                let mut ids = vec![];
                let mut new = 0;
                for (i, p) in all.into_iter().enumerate() {
                    if let Ok((id, n)) =
                        self.lib
                            .add_patch(p, &format!("AMP · {} · {stamp}", SLOT_LABELS[i]), "")
                    {
                        ids.push(id);
                        new += n as usize;
                    }
                }
                match self.lib.add_setlist(
                    &format!("Amp backup · {stamp}"),
                    SetlistKind::Backup,
                    ids,
                ) {
                    Ok(id) => {
                        self.nav_sel = id;
                        self.ui().set_page(2);
                        self.refresh_nav();
                        self.refresh_list();
                        self.toast(
                            format!("All 9 channels backed up ({new} new presets)"),
                            false,
                        );
                    }
                    Err(err) => self.toast(err.to_string(), true),
                }
            }
            Event::Written { slot, verified } => {
                self.busy("", -1.0);
                let label = SLOT_LABELS[slot as usize];
                if verified {
                    self.toast(
                        format!("Written to {label}, verified by read-back ✓"),
                        false,
                    );
                } else {
                    self.toast(format!("Write to {label}: read-back differs!"), true);
                }
            }
            Event::Error(err) => {
                self.busy("", -1.0);
                self.pending_write = None;
                self.toast(err, true);
            }
        }
    }

    // ------------------------------------------------------------------ imports / exports

    fn import_path(&mut self, path: &str) {
        let path = path.trim();
        let p = PathBuf::from(shellexpand(path));
        // files the imported PC presets play
        let mut assets = vec![];
        let res = if p.is_dir() && p.join("ID_LIST").exists() {
            self.lib.import_bts_pref_dir(&p)
        } else if p.is_dir() {
            let mut total = katana_core::library::ImportReport::default();
            let mut files: Vec<_> = std::fs::read_dir(&p)
                .map(|r| r.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
            files.sort();
            for f in files {
                let r = if is_haze(&f) {
                    self.lib.import_haze_file(&f).map(|(r, a)| {
                        assets.extend(a);
                        r
                    })
                } else if f.extension().is_some_and(|x| x.eq_ignore_ascii_case("tsl")) {
                    self.lib.import_tsl_file(&f)
                } else {
                    continue;
                };
                if let Ok(r) = r {
                    total.setlists += r.setlists;
                    total.patches += r.patches;
                    total.new_tones += r.new_tones;
                    total.duplicates += r.duplicates;
                }
            }
            Ok(total)
        } else if is_haze(&p) {
            self.lib.import_haze_file(&p).map(|(r, a)| {
                assets = a;
                r
            })
        } else {
            self.lib.import_tsl_file(&p)
        };
        match res {
            Ok(r) => {
                let missing = missing_assets(self.lib.root(), &assets);
                let mut text = format!(
                    "Import: {} setlists, {} patches, {} new presets, {} duplicates merged",
                    r.setlists, r.patches, r.new_tones, r.duplicates
                );
                if let Some(first) = missing.first() {
                    text += &format!(". Missing here: {first}");
                    if missing.len() > 1 {
                        text += &format!(" and {} more", missing.len() - 1);
                    }
                }
                self.toast(text, !missing.is_empty());
                self.refresh_nav();
                self.refresh_list();
            }
            Err(e) => self.toast(format!("Import failed: {e}"), true),
        }
    }

    /// Exports the open preset to `path`; the number of presets in the library.
    #[cfg(test)]
    pub(crate) fn export_for_test(&mut self, path: &std::path::Path) -> usize {
        let id = self.sel.clone().expect("an open preset");
        self.lib.export_haze("Test", &[id], path).unwrap();
        self.lib.tones.len()
    }

    /// Writes `ids` into the export folder, once per extension.
    fn export(&mut self, name: &str, ids: Vec<String>, formats: &[&str]) {
        let dir = export_dir();
        let mut saved = vec![];
        for ext in formats {
            let path = dir.join(format!("{}.{ext}", safe_file_name(name)));
            let r = std::fs::create_dir_all(&dir).and_then(|_| {
                if is_haze(&path) {
                    self.lib.export_haze(name, &ids, &path)
                } else {
                    self.lib.export_tsl(name, &ids, &path)
                }
            });
            match r {
                Ok(()) => saved.push(path.display().to_string()),
                Err(e) => {
                    let done = saved.iter().map(|p| format!(". Saved {p}"));
                    let done: String = done.collect();
                    return self.toast(format!("Export to .{ext} failed: {e}{done}"), true);
                }
            }
        }
        self.toast(format!("Saved {}", saved.join(" and ")), false);
    }
}

fn is_haze(p: &std::path::Path) -> bool {
    p.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case(katana_core::preset::EXTENSION))
}

/// The files of imported presets that this library does not have.
pub(crate) fn missing_assets(
    root: &std::path::Path,
    assets: &[katana_core::preset::Asset],
) -> Vec<String> {
    assets
        .iter()
        .filter(|(kind, name)| {
            let dir = if kind == "nam" {
                crate::irlib::nam_dir(root)
            } else {
                crate::irlib::dir(root)
            };
            !haze_dsp::stock::available(&dir.join(name))
        })
        .map(|(_, name)| name.clone())
        .collect()
}

/// Two-letter tile label: initials of the first two words, else the first two characters.
fn abbr(name: &str) -> String {
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|w| w.chars().any(|c| c.is_alphanumeric()))
        .collect();
    let first = |w: &str| w.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    let s: String = match words.as_slice() {
        [a, b, ..] => [first(a), first(b)].iter().collect(),
        [a] => a.chars().filter(|c| c.is_alphanumeric()).take(2).collect(),
        [] => "?".into(),
    };
    s.to_uppercase()
}

/// "EFFECT LEVEL" -> "Effect Level"; short tokens (SW, EQ, 2x2) stay as they are.
/// Silkscreen colour: dark on bright enclosures, cream on dark ones.
/// Library tags derived from the patch: amp family plus an "ambient" flag for clean tones
/// with both delay and reverb on.
fn tone_tags(p: &Patch) -> Vec<&'static str> {
    let mut v = vec![];
    let fam = p.amp_family().map(|(f, _)| f);
    match fam {
        Some(0 | 1) => v.push("clean"),
        Some(2 | 5) => v.push("crunch"),
        Some(3) => v.push("lead"),
        Some(4) => v.push("hi-gain"),
        _ => {}
    }
    let sm = p.summary();
    if matches!(fam, Some(0 | 1)) && sm.leds[3] != Led::Off && sm.leds[4] != Led::Off {
        v.push("ambient");
    }
    v
}

fn ink_for(hue: slint::Color) -> slint::Color {
    if 0.299 * hue.red() as f32 + 0.587 * hue.green() as f32 + 0.114 * hue.blue() as f32 > 140.0 {
        slint::Color::from_argb_u8(235, 18, 14, 10)
    } else {
        slint::Color::from_argb_u8(240, 244, 236, 220)
    }
}

/// How much gain an amp model implies, 0 acoustic .. 5 high gain, for the amp badge.
fn drive_level(amp: &str) -> i32 {
    let a = amp.to_uppercase();
    let has = |k: &[&str]| k.iter().any(|w| a.contains(w));
    if has(&["BROWN", "HIGAIN", "EXTREME", "METAL", "MODERN"]) {
        5
    } else if has(&["LEAD", "POWER DRIVE", "VINTAGE", "CUSTOM"]) {
        4
    } else if has(&["CRUNCH", "MS1959"]) {
        3
    } else if has(&["DRIVE", "PUSHED"]) {
        2
    } else if has(&["CLEAN"]) {
        1
    } else if has(&["ACOUSTIC"]) {
        0
    } else {
        3
    }
}

/// Unix seconds as `YYYY-MM-DD` (UTC): a stable date, so the library table never changes by itself.
fn ymd(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}")
}

fn nice(name: &str) -> String {
    name.split(' ')
        .map(|w| {
            if w.chars().count() <= 2 || w.chars().any(|c| c.is_ascii_digit()) {
                w.to_string()
            } else {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_string() + &c.as_str().to_lowercase())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 0/1 params without labels are on/off switches.
fn is_switch(d: &katana_core::map::ParamDef) -> bool {
    d.labels.is_empty() && d.min == 0 && d.max == 1
}

/// `HAZE_AUDIO_DEBUG=1`: every 2 s print input/output peaks and the engine's error counters
/// to stderr (one line, from the 30 Hz meter timer; nothing at all when unset).
fn audio_debug(m: &haze_dsp::Meters, d: &haze_dsp::Params, ip: f32, op: f32) {
    use std::cell::Cell;
    use std::sync::atomic::Ordering::Relaxed;
    thread_local! {
        static ON: bool = std::env::var_os("HAZE_AUDIO_DEBUG").is_some();
        static ACC: Cell<(f32, f32, u32)> = const { Cell::new((0.0, 0.0, 0)) };
    }
    if !ON.with(|x| *x) {
        return;
    }
    ACC.with(|c| {
        let (i, o, n) = c.get();
        let (i, o, n) = (i.max(ip), o.max(op), n + 1);
        if n < 60 {
            c.set((i, o, n));
            return;
        }
        let db = |x: f32| 20.0 * (x + 1e-9).log10();
        eprintln!(
            "audio: in {:.1} dBFS (input {}) out {:.1} dBFS underruns {} skips {} in_errors {} xruns {} load {:.2} rt {:#06b}",
            db(i),
            m.in_channel.load(Relaxed) + 1,
            db(o),
            m.ring_underruns.load(Relaxed),
            m.ring_skips.load(Relaxed),
            m.in_errors.load(Relaxed),
            m.xruns.load(Relaxed),
            f32::from_bits(m.load.load(Relaxed)),
            m.rt.load(Relaxed)
        );
        // over full scale, or loud with nothing coming in: the chain is making its own noise
        if o > 1.0 || (i < 0.001 && o > 0.03) {
            use haze_dsp::P::*;
            let ps = [
                ("lim", Limiter), ("auto", InputAuto), ("indb", InputGainDb), ("hum", HumHz), ("nam", NamOn), ("outdb", OutGainDb), ("gate", GateOn), ("gth", GateThreshDb), ("voi", AmpVoicing),
                ("gain", AmpGain), ("bass", AmpBass), ("mid", AmpMid), ("treb", AmpTreble), ("pres", AmpPresence),
                ("res", AmpResonance), ("mast", AmpMaster), ("sag", AmpSag), ("cab", CabOn), ("ir", CabIr),
                ("drv", DriveOn), ("dm", DriveModel), ("da", DriveAmt), ("dt", DriveTone), ("dl", DriveLevel),
                ("comp", CompOn), ("cpre", CompPre), ("cth", CompThreshDb), ("crat", CompRatio), ("cmk", CompMakeupDb),
                ("mod", ModOn), ("mpre", ModPre), ("mt", ModType), ("mr", ModRate), ("md", ModDepth), ("mm", ModMix),
                ("dly", DelayOn), ("dty", DelayType), ("dms", DelayMs), ("dfb", DelayFeedback), ("dmix", DelayMix),
                ("dly2", Delay2On), ("d2ty", Delay2Type), ("d2ms", Delay2Ms), ("d2fb", Delay2Feedback), ("d2mix", Delay2Mix),
                ("rev", ReverbOn), ("rt", ReverbType), ("rtime", ReverbTime), ("rpre", ReverbPreMs), ("rm", ReverbMix), ("drum", DrumOn),
            ];
            let txt: Vec<String> = ps.iter().map(|(n, p)| format!("{n}={}", d.get(*p))).collect();
            let eq: Vec<String> = (0..haze_dsp::params::EQ_SLOTS)
                .map(|i| format!("{}", d.get_i(haze_dsp::Params::eq(i, haze_dsp::EqKey::On))))
                .collect();
            eprintln!("audio params: {} eq_slots_on=[{}]", txt.join(" "), eq.join(","));
        }
        c.set((0.0, 0.0, 0));
    });
}

/// Group of an amp-head control on the Amp tab: drive, tone stack, output, solo.
/// The MkII id of a parameter: Gen 3 ids map through BTS's converter table, so one set of
/// display rules (units, scales, names) serves both models.
fn mk2_id(prm: &'static str) -> &'static str {
    katana_core::convert::mk2_equivalent(prm).unwrap_or(prm)
}

/// Parametric-EQ parameter -> (band caption, short label under the knob): Low | Low-Mid | High-Mid |
/// High | Level. None for anything else (the graphic EQ keeps the plain grid).
fn eq_band(name: &str) -> Option<(&'static str, String)> {
    let n = name.to_lowercase();
    let (band, rest): (&'static str, &str) = if let Some(r) = n
        .strip_prefix("low-mid ")
        .or_else(|| n.strip_prefix("low mid "))
    {
        ("Low-Mid", r)
    } else if let Some(r) = n
        .strip_prefix("high-mid ")
        .or_else(|| n.strip_prefix("high mid "))
    {
        ("High-Mid", r)
    } else if let Some(r) = n.strip_prefix("low ") {
        ("Low", r)
    } else if let Some(r) = n.strip_prefix("high ") {
        ("High", r)
    } else if n == "level" {
        ("Level", "level")
    } else {
        return None;
    };
    let mut c = rest.chars();
    let label = c
        .next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default();
    Some((band, label))
}

/// Groups parameters by the word(s) their names share ("Solo EQ Low Cut", "Solo Delay Time" ->
/// captions "Solo EQ" / "Solo Delay"; "Low Rate", "High Rate" -> "Low" / "High"): (caption, short
/// name) per name. None when the names do not split cleanly (the id prefix groups them then).
/// A name that stands alone keeps its full text and no caption.
fn name_groups(names: &[String]) -> Option<Vec<(String, String)>> {
    let words: Vec<Vec<&str>> = names.iter().map(|n| n.split(' ').collect()).collect();
    for l in 1..=2usize {
        // consecutive blocks sharing the first `l` words
        let key = |i: usize| -> Option<String> {
            (words[i].len() > l).then(|| words[i][..l].join(" ").to_lowercase())
        };
        let mut blocks: Vec<(usize, usize)> = Vec::new();
        let mut start = 0;
        for i in 1..=names.len() {
            if i == names.len() || key(i) != key(i - 1) || key(i).is_none() {
                blocks.push((start, i));
                start = i;
            }
        }
        let big = blocks
            .iter()
            .filter(|&&(a, b)| b - a >= 2 && key(a).is_some())
            .count();
        let single = blocks.len() - big;
        if big >= 2 && single <= 2 {
            let mut out = Vec::with_capacity(names.len());
            for &(a, b) in &blocks {
                for i in a..b {
                    if b - a >= 2 && key(a).is_some() {
                        let rest = words[i][l..].join(" ");
                        out.push((
                            words[i][..l].join(" "),
                            if rest.eq_ignore_ascii_case("sw") {
                                "On".to_string()
                            } else {
                                rest
                            },
                        ));
                    } else {
                        out.push((String::new(), names[i].clone()));
                    }
                }
            }
            return Some(out);
        }
        // every name shares this prefix: look one word deeper
        if blocks.len() != 1 {
            break;
        }
    }
    None
}

fn amp_head_group(prm: &str) -> &'static str {
    let prm = katana_core::convert::mk2_equivalent(prm).unwrap_or(prm);
    match prm {
        // Gen 3 GAIN converts from the MkII knob position
        "PRM_KNOB_POS_GAIN" => "Preamp",
        "PRM_PREAMP_A_GAIN" => "Preamp",
        "PRM_PREAMP_A_BASS"
        | "PRM_PREAMP_A_MIDDLE"
        | "PRM_PREAMP_A_TREBLE"
        | "PRM_PREAMP_A_PRESENCE" => "Tone",
        "PRM_PREAMP_A_SOLO_SW" | "PRM_PREAMP_A_SOLO_LEVEL" => "Solo",
        _ => "Output",
    }
}

/// Inspector label of a parameter. One name per concept across the app: the preamp
/// output is "Volume" (as on the amp's panel), the solo switch is "Solo Boost".
fn param_name(d: &katana_core::map::ParamDef) -> String {
    match mk2_id(d.prm) {
        "PRM_PREAMP_A_LEVEL" => "Volume".into(),
        _ if d.name == "SOLO SW" => "Solo Boost".into(),
        _ => nice(&d.name.replace('_', " ")),
    }
}

// BOSS index scales: the map stores the step number, the amp shows these values. Each table is
// exactly as long as the range of every parameter that uses it (`index_tables_match_the_ranges`).
static LOW_CUT: [&str; 18] = [
    "FLAT", "20 Hz", "25 Hz", "31.5 Hz", "40 Hz", "50 Hz", "63 Hz", "80 Hz", "100 Hz", "125 Hz",
    "160 Hz", "200 Hz", "250 Hz", "315 Hz", "400 Hz", "500 Hz", "630 Hz", "800 Hz",
];
static HIGH_CUT: [&str; 15] = [
    "630 Hz", "800 Hz", "1 kHz", "1.25 kHz", "1.6 kHz", "2 kHz", "2.5 kHz", "3.15 kHz", "4 kHz",
    "5 kHz", "6.3 kHz", "8 kHz", "10 kHz", "12.5 kHz", "FLAT",
];
static FREQ: [&str; 28] = [
    "20 Hz", "25 Hz", "31.5 Hz", "40 Hz", "50 Hz", "63 Hz", "80 Hz", "100 Hz", "125 Hz", "160 Hz",
    "200 Hz", "250 Hz", "315 Hz", "400 Hz", "500 Hz", "630 Hz", "800 Hz", "1 kHz", "1.25 kHz",
    "1.6 kHz", "2 kHz", "2.5 kHz", "3.15 kHz", "4 kHz", "5 kHz", "6.3 kHz", "8 kHz", "10 kHz",
];
static Q: [&str; 6] = ["0.5", "1", "2", "4", "8", "16"];
/// 2x2 chorus crossover: 100 Hz – 4 kHz
static XOVER: [&str; 17] = [
    "100 Hz", "125 Hz", "160 Hz", "200 Hz", "250 Hz", "315 Hz", "400 Hz", "500 Hz", "630 Hz",
    "800 Hz", "1 kHz", "1.25 kHz", "1.6 kHz", "2 kHz", "2.5 kHz", "3.15 kHz", "4 kHz",
];
static KEY: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];
static VOWEL: [&str; 5] = ["A", "E", "I", "O", "U"];
/// Pitch shifter MODE and octave RANGE, as the KATANA manuals list them.
static PS_MODE: [&str; 4] = ["FAST", "MEDIUM", "SLOW", "MONO"];
static OCT_RANGE: [&str; 4] = ["RANGE 1", "RANGE 2", "RANGE 3", "RANGE 4"];

/// The scale a parameter's step number indexes into, if it has one.
fn index_table(prm: &str) -> Option<&'static [&'static str]> {
    let t: &'static [&'static str] = match prm {
        "PRM_EQ_LOW_CUT" | "PRM_FX1_PEQ_LOW_CUT" | "PRM_SOLO_EQ_LOW_CUT" | "PRM_REVERB_LOWCUT" => {
            &LOW_CUT
        }
        "PRM_EQ_HIGH_CUT"
        | "PRM_FX1_PEQ_HIGH_CUT"
        | "PRM_SOLO_EQ_HIGH_CUT"
        | "PRM_REVERB_HICUT"
        | "PRM_DLY_COMMON_HICUT"
        | "PRM_SOLO_DELAY_HIGH_CUT" => &HIGH_CUT,
        "PRM_EQ_LOWMID_FREQ"
        | "PRM_EQ_HIGHMID_FREQ"
        | "PRM_FX1_PEQ_LOWMID_FREQ"
        | "PRM_FX1_PEQ_HIGHMID_FREQ"
        | "PRM_SOLO_EQ_MID_FREQ"
        | "PRM_FX1_ACPROCESS_MID_F" => &FREQ,
        "PRM_EQ_LOWMID_Q"
        | "PRM_EQ_HIGHMID_Q"
        | "PRM_FX1_PEQ_LOWMID_Q"
        | "PRM_FX1_PEQ_HIGHMID_Q"
        | "PRM_SOLO_EQ_MID_Q" => &Q,
        "PRM_FX1_2x2CHORUS_XOVERF" => &XOVER,
        "PRM_MASTER_KEY" => &KEY,
        "PRM_FX1_HUMANIZER_VOWEL1" | "PRM_FX1_HUMANIZER_VOWEL2" => &VOWEL,
        "PRM_FX1_PITCHSHIFT_MODE1" | "PRM_FX1_PITCHSHIFT_MODE2" => &PS_MODE,
        "PRM_FX1_OCTAVE_RANGE" => &OCT_RANGE,
        _ => return None,
    };
    Some(t)
}

/// A value with its sign (`+12`, `0`, `-7`), like the signed knobs on the amp.
fn signed(v: i16) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:+}")
    }
}

/// Parameters whose map value counts a real unit, shown the way BOSS lists them.
fn unit_text(d: &katana_core::map::ParamDef, v: i16) -> Option<String> {
    Some(match mk2_id(d.prm) {
        // stored in tenths of a second: 1…100 = 0.1 s … 10.0 s
        "PRM_REVERB_TIME" => format!("{}.{} s", v / 10, v % 10),
        // delay and pre-delay times are whole milliseconds
        "PRM_REVERB_PREDELAY"
        | "PRM_DLY_COMMON_DLY_TIME"
        | "PRM_SOLO_DELAY_TIME"
        | "PRM_FX1_DC30_ECHO_REPEAT_RATE"
        | "PRM_FX1_PITCHSHIFT_PREDELAY1"
        | "PRM_FX1_PITCHSHIFT_PREDELAY2"
        | "PRM_FX1_HARMONIST_PREDELAY1"
        | "PRM_FX1_HARMONIST_PREDELAY2" => format!("{v} ms"),
        // 2x2 chorus pre-delay: 0.0 … 40.0 ms in half-millisecond steps
        "PRM_FX1_2x2CHORUS_LOW_PREDELAY" | "PRM_FX1_2x2CHORUS_HIGH_PREDELAY" => {
            format!("{}.{} ms", v / 2, (v % 2) * 5)
        }
        // pan delay: share of the left delay time
        "PRM_DLY_PAN_TAPTIME" => format!("{v} %"),
        // pitch, in semitone steps
        "PRM_FX1_PITCHSHIFT_PITCH1"
        | "PRM_FX1_PITCHSHIFT_PITCH2"
        | "PRM_FX1_PEDAL_BEND_PITCH_MAX"
        | "PRM_PEDAL_FX_PEDAL_BEND_PITCH_MAX" => format!("{} st", signed(v)),
        // harmonist user scale: the interval for each note, in semitones
        p if p.starts_with("PRM_FX1_HARMONIST_V1_HARM_")
            || p.starts_with("PRM_FX1_HARMONIST_V2_HARM_") =>
        {
            format!("{} st", signed(v))
        }
        // phaser step rate: OFF, 0 … 100 (the map's -1 is OFF)
        "PRM_FX1_PHASER_STEPRATE" => {
            if v < 0 {
                "OFF".into()
            } else {
                v.to_string()
            }
        }
        // slicer patterns are named P1 … P20
        "PRM_FX1_SLICER_PATTERN" => format!("P{}", v + 1),
        _ => return None,
    })
}

fn param_text(d: &katana_core::map::ParamDef, v: i16) -> String {
    if is_switch(d) {
        return if v != 0 { "ON".into() } else { "OFF".into() };
    }
    if let Some(l) = d.label(v) {
        return l.to_string();
    }
    if let Some(t) = unit_text(d, v) {
        return t;
    }
    let prm = mk2_id(d.prm);
    if let Some(s) = index_table(prm).and_then(|t| t.get(v as usize)) {
        return s.to_string();
    }
    // EQ gains and levels in dB get a sign; the preamp GAIN is a plain 0–120 knob position
    // (0–100 on the Gen 3, converted from the MkII knob position)
    if (prm.contains("GAIN")
        && !prm.starts_with("PRM_PREAMP_")
        && !prm.starts_with("PRM_KNOB_POS_"))
        || prm.contains("_GEQ_")
        || d.prm.contains("_GE10_")
        || matches!(
            prm,
            "PRM_EQ_LEVEL" | "PRM_FX1_PEQ_LEVEL" | "PRM_SOLO_EQ_LEVEL"
        )
    {
        return format!("{v:+} dB").replace("+0 dB", "0 dB");
    }
    // the other signed knobs (TONE, BOTTOM, LOW/HIGH, FINE, …) show their sign too. Only ranges
    // centred on zero: a -1 sentinel below a 0…100 position (PRM_KNOB_POS_*) is not a signed knob.
    if d.min < 0 && d.min == -d.max {
        return signed(v);
    }
    v.to_string()
}

fn shellexpand(p: &str) -> String {
    let p = p.trim_matches(|c| c == '\'' || c == '"');
    // file:///C:/x on Windows, file:///home/x elsewhere
    let p = if cfg!(windows) {
        p.strip_prefix("file:///")
    } else {
        None
    }
    .or_else(|| p.strip_prefix("file://"))
    .unwrap_or(p);
    if let Some(rest) = p.strip_prefix("~/") {
        return katana_core::library::home_dir()
            .join(rest)
            .to_string_lossy()
            .into_owned();
    }
    p.to_string()
}

/// The engine parameters the app drives (tests read what a tone maps to).
#[cfg(test)]
pub fn dsp_params() -> Arc<haze_dsp::Params> {
    APP.with(|a| {
        a.borrow()
            .as_ref()
            .expect("app installed")
            .borrow()
            .dsp
            .clone()
    })
}

/// Sync a patch into the app's PC DSP parameters without touching the library or restoring state.
#[cfg(test)]
pub fn sync_patch_for_test(patch: katana_core::Patch) -> Vec<f32> {
    APP.with(|a| {
        let rc = a.borrow().clone().expect("app installed");
        let mut a = rc.borrow_mut();
        let old_edit = std::mem::replace(&mut a.edit, patch);
        let model = a.edit.model();
        let old_panel = std::mem::replace(&mut a.panel, Panel::for_model(model));
        let old_voicing = a.rack.rig.voicing.take();
        let old_nam = std::mem::replace(&mut a.nam_on, false);
        a.sync_dsp();
        let out = (0..haze_dsp::params::COUNT)
            .map(|i| a.dsp.get_i(i))
            .collect();
        a.nam_on = old_nam;
        a.rack.rig.voicing = old_voicing;
        a.panel = old_panel;
        a.edit = old_edit;
        a.sync_dsp();
        out
    })
}

/// What the open preset adds in the PC engine besides its settings.
#[cfg(test)]
pub fn pc_commands(fs: f32, params: &haze_dsp::Params) -> Vec<haze_dsp::Cmd> {
    let app = APP.with(|a| a.borrow().clone()).expect("app installed");
    let app = app.borrow();
    app.pc_commands(fs, params)
}

/// Snapshot fixture: light `midi` on the neck as if the tuner heard it.
pub(crate) fn fake_neck_note(midi: i32) {
    with_app(|a| {
        let ui = a.ui();
        a.tu.neck_live(&ui, Some(midi));
    });
}

pub(crate) fn with_app(f: impl FnOnce(&mut App)) {
    let app = APP.with(|a| a.borrow().clone());
    if let Some(app) = app {
        // never re-enter: UI callbacks are delivered from the event loop, not from setters
        crate::reentry::run_exclusive(&app, f);
    }
}

fn bind(ui: &MainWindow) {
    ui.on_search(|q| {
        with_app(|a| {
            a.query = q.to_string();
            a.refresh_list();
        })
    });
    ui.on_nav_clicked(|id| {
        with_app(|a| {
            a.nav_sel = id.to_string();
            a.ui().set_nav_selected(id);
            a.refresh_list();
        })
    });
    // One click = the amp plays it (when connected). Switching tones is the main job.
    ui.on_tone_clicked(|i| {
        with_app(|a| {
            if let Some(id) = a.visible.get(i as usize).cloned() {
                a.go_to(&id, true);
            }
        })
    });
    ui.on_essential_clicked(|id| {
        with_app(|a| {
            let id = id.to_string();
            a.go_to(&id, true);
        })
    });
    ui.on_tone_activated(|i| {
        with_app(|a| {
            if let Some(id) = a.visible.get(i as usize).cloned() {
                a.go_to(&id, true);
            }
        })
    });
    ui.on_unsaved_choice(|c| with_app(|a| a.unsaved_choice(c)));
    ui.on_toast_action_clicked(|| with_app(|a| a.run_undo()));
    // the window's own close button / Alt+F4: unsaved edits get the dialog, a clean window closes
    ui.window().on_close_requested(|| {
        with_app(|a| {
            if a.has_unsaved() {
                a.pending_nav = Some(Pending::Close);
                a.ui().set_unsaved_takes(false);
                a.ui().set_show_unsaved(true);
            } else {
                a.close_window();
            }
        });
        slint::CloseRequestResponse::KeepWindowShown
    });
    ui.on_tone_fav(|i| {
        with_app(|a| {
            if let Some(id) = a.visible.get(i as usize).cloned() {
                let _ = a.lib.update_tone(&id, |t| t.favorite = !t.favorite);
                a.refresh_row(&id);
                a.refresh_nav();
                if a.sel.as_deref() == Some(&id) {
                    let fav = a.lib.tone(&id).map(|t| t.favorite).unwrap_or(false);
                    a.ui().set_ed_fav(fav);
                }
            }
        })
    });
    ui.on_toggle_fav(|| {
        with_app(|a| {
            if let Some(id) = a.sel.clone() {
                let _ = a.lib.update_tone(&id, |t| t.favorite = !t.favorite);
                a.refresh_row(&id);
                a.refresh_nav();
                let fav = a.lib.tone(&id).map(|t| t.favorite).unwrap_or(false);
                a.ui().set_ed_fav(fav);
            }
        })
    });
    ui.on_amp_family(|f| {
        // the type goes to the patch, a PC amp picked before it leaves the rig: one step
        with_app(|a| a.jointly(|a| a.pick_family(f)))
    });
    ui.on_amp_variation(|var| {
        with_app(|a| {
            let at = a.panel.amp_type;
            if a.edit.model() == AmpModel::Gen3 {
                if let Some(r) = ParamRef::find_in(
                    AmpModel::Gen3,
                    "AMP",
                    katana_core::map::Key::Prm("PRMID_PATCH_AMP_PREAMP_VARIATION"),
                ) {
                    a.set_param(r, var as i16);
                }
                a.refresh_editor();
                a.after_edit();
                return;
            }
            let fam = a.edit.amp_family().map(|x| x.0).unwrap_or(1);
            let (_, n, vv) = AMP_PANEL[fam];
            a.set_param(at, if var { vv } else { n });
            a.set_status_byte(0, fam as u8);
            a.set_status_byte(12, var as u8);
            a.refresh_editor();
            a.after_edit();
        })
    });
    ui.on_pedal_clicked(|i| {
        with_app(|a| {
            let Some(n) = a.layout.get(i as usize).copied() else {
                return;
            };
            // the inspector always shows a block: clicking the open one keeps it (and its tab)
            a.stage = pc_chain::Stage::Block;
            if a.insp != Some(n) {
                a.insp = Some(n);
                a.insp_section = 0;
                a.refresh_inspector();
            } else {
                a.refresh_chain();
            }
        })
    });
    ui.on_slot_clicked(|k, i, sec| with_app(|a| a.slot_clicked(k, i, sec)));
    ui.on_slot_toggled(|k, i, sec| with_app(|a| a.slot_toggled(k, i, sec)));
    ui.on_chain_over(|item, x, row, inside| {
        let mut spot = crate::DropSpot::default();
        with_app(|a| spot = a.chain_over(&item, x, row, inside));
        spot
    });
    ui.on_chain_drop(|item, x, row, inside| {
        let mut spot = crate::DropSpot::default();
        with_app(|a| spot = a.chain_drop(&item, x, row, inside));
        spot
    });
    ui.on_chain_drag_cancel(|| with_app(|a| a.chain_drag_cancel()));
    ui.on_chain_place(|item, target, pre| with_app(|a| a.chain_place(&item, &target, pre)));
    ui.on_slot_action(|op, item| with_app(|a| a.slot_action(op.as_str(), &item)));
    ui.on_gear_action(|op, i| with_app(|a| a.gear_action(op.as_str(), i)));
    ui.on_gear_audition(|item, target| with_app(|a| a.gear_audition(&item, target)));
    ui.on_gear_audition_stop(|| with_app(|a| a.audition_end()));
    ui.on_gear_favourite(|item| with_app(|a| a.gear_favourite(&item)));
    ui.on_gear_search(|q, favs| with_app(|a| a.gear_search(q.as_str(), favs)));
    ui.on_pedal_toggled(|i| {
        with_app(|a| {
            let Some(n) = a.layout.get(i as usize).copied() else {
                return;
            };
            let on = a.node_on(a.panel.node(n));
            a.set_node_on(n, !on);
        })
    });
    ui.on_pedal_drag_start(|i| {
        with_app(|a| {
            let ok = a.routing().valid_gaps(i as usize);
            a.ui().set_drop_ok(ModelRc::new(VecModel::from(ok)));
        })
    });
    ui.on_pedal_dropped(|from, gap| {
        // defer: the pedal component that fired this is about to be rebuilt
        Timer::single_shot(Duration::ZERO, move || {
            with_app(|a| a.drop_pedal(from as usize, gap as usize))
        });
    });
    ui.on_insp_toggle(|on| {
        with_app(|a| {
            a.insp_edit(false, |a| {
                if let Some(n) = a.insp {
                    a.set_node_on(n, on);
                }
            })
        })
    });
    ui.on_insp_variant_picked(|c| {
        with_app(|a| {
            a.insp_edit(false, |a| {
                if let Some(n) = a.insp {
                    a.set_node_variant(n, c as usize);
                }
            })
        })
    });
    ui.on_insp_type_picked(|v| {
        with_app(|a| {
            a.insp_edit(false, |a| {
                if let Some(n) = a.insp {
                    a.set_node_type(n, v as i16);
                }
            })
        })
    });
    ui.on_eq_position(|post| {
        with_app(|a| {
            if a.hw || a.sel.is_none() {
                return;
            }
            if a.rack.rig.order.is_some() {
                return a.eq_to_side(post);
            }
            let mut routing = a.routing();
            if routing.eq_post == post {
                return;
            }
            routing.eq_post = post;
            a.set_routing(routing);
        })
    });
    ui.on_chain_preset(|i| with_app(|a| a.apply_chain_preset(i as usize)));
    ui.on_insp_section_picked(|i| {
        with_app(|a| {
            a.insp_section = i as usize;
            a.refresh_inspector();
        })
    });
    ui.on_insp_enum_request(|i| {
        with_app(|a| {
            let Some(r) = a.insp_rows.get(i as usize).copied() else {
                return;
            };
            let opts: Vec<Opt> = if is_switch(r.param) {
                vec![
                    Opt {
                        value: 0,
                        label: s("OFF"),
                    },
                    Opt {
                        value: 1,
                        label: s("ON"),
                    },
                ]
            } else {
                r.param
                    .labels
                    .iter()
                    .map(|(v, l)| Opt {
                        value: *v as i32,
                        label: s(l),
                    })
                    .collect()
            };
            a.popup = Some(Popup::Param(r));
            let ui = a.ui();
            ui.set_popup_title(s(format!(
                "{} · {}",
                group_of(r.param),
                param_name(r.param)
            )));
            ui.set_popup_options(ModelRc::new(VecModel::from(opts)));
            ui.invoke_open_popup();
        })
    });
    ui.on_popup_picked(|v| with_app(|a| {
        match a.popup.take() {
            Some(Popup::Param(r)) => a.insp_edit(false, |a| {
                a.set_param(r, v as i16);
                // a copy's values are not on the board
                if !a.in_twin {
                    a.refresh_editor();
                }
                a.after_edit();
            }),
            Some(Popup::Type) => a.insp_edit(false, |a| {
                if let Some(n) = a.insp {
                    a.set_node_type(n, v as i16);
                }
            }),
            Some(Popup::AudioIn(list)) => {
                let d = if v == 0 { None } else { list.get(v as usize - 1).cloned() };
                a.audio_cfg.input = d.as_ref().map(|d| d.id.clone());
                haze_dsp::asio::pair(&mut a.audio_cfg, true);
                a.ui().set_audio_device(s(dev_label(a.audio_cfg.output.as_deref(), "System default")));
                save_audio_cfg(a.lib.root(), &a.audio_cfg);
                a.ui().set_audio_input(s(input_label(a.audio_cfg.input.as_deref(), a.audio_cfg.channel)));
                match &d {
                    Some(d) if d.mic => a.toast(format!("{}: looks like a microphone — expect feedback on speakers. Use headphones!", d.label), true),
                    Some(d) => a.toast(format!("Guitar input: {}", d.label), false),
                    None => a.toast("No input: DI player only", false),
                }
                if d.is_some() && a.di_on {
                    a.set_di(false);
                }
                if a.engine.is_some() {
                    a.start_engine();
                }
                // interfaces have two inputs and the other one often holds a microphone:
                // ask which one is the guitar (the picker closes after this callback)
                let katana = d.as_ref().is_some_and(|d| haze_dsp::engine::is_katana(&d.id));
                if d.is_some_and(|d| d.id != "default") {
                    Timer::single_shot(Duration::ZERO, move || with_app(|a| {
                        let cur = a.audio_cfg.channel.map_or(0, |c| c as i32 + 1);
                        // a KATANA's inputs 1/2 are the amp's processed sound: auto uses its dry input 3
                        let (auto, auto_on) = if katana {
                            ("Auto: dry guitar (KATANA input 3)", "Auto: dry guitar (KATANA input 3)  ✓")
                        } else {
                            ("Auto: louder input  (never with a mic on the other input)", "Auto: louder input  ✓  (never with a mic on the other input)")
                        };
                        let opts = vec![
                            Opt { value: 1, label: s(if cur == 1 { "Input 1  ✓" } else { "Input 1" }) },
                            Opt { value: 2, label: s(if cur == 2 { "Input 2  ✓" } else { "Input 2" }) },
                            Opt { value: 0, label: s(if cur == 0 { auto_on } else { auto }) },
                        ];
                        a.popup = Some(Popup::AudioCh);
                        let ui = a.ui();
                        ui.set_popup_title(s("Guitar plugged into which input?"));
                        ui.set_popup_options(ModelRc::new(VecModel::from(opts)));
                        ui.invoke_open_popup();
                    }));
                }
            }
            Some(Popup::Tuning) => {
                a.tu.tuning = (v.max(0) as usize).min(haze_dsp::tuner::TUNINGS.len() - 1);
                a.tu.reset_strings();
                a.tu.save(a.lib.root());
                a.tu.push_settings(&a.ui());
            }
            Some(Popup::AudioCh) => {
                let katana = a.audio_cfg.input.as_deref().is_some_and(haze_dsp::engine::is_katana);
                a.audio_cfg.channel = (v > 0).then(|| v as usize - 1);
                save_audio_cfg(a.lib.root(), &a.audio_cfg);
                a.ui().set_audio_input(s(input_label(a.audio_cfg.input.as_deref(), a.audio_cfg.channel)));
                a.toast(
                    match a.audio_cfg.channel {
                        Some(c) => format!("Guitar on input {}: the other input is ignored", c + 1),
                        None if katana => "Auto input: the KATANA's dry guitar (input 3)".into(),
                        None => "Auto input: follows the louder input (a mic there will feed back)".into(),
                    },
                    a.audio_cfg.channel.is_none() && !katana,
                );
                if a.engine.is_some() {
                    a.start_engine();
                }
            }
            Some(Popup::AudioOut(list)) => {
                a.audio_cfg.output = if v == 0 { None } else { list.get(v as usize - 1).map(|d| d.id.clone()) };
                haze_dsp::asio::pair(&mut a.audio_cfg, false);
                save_audio_cfg(a.lib.root(), &a.audio_cfg);
                a.ui().set_audio_input(s(input_label(a.audio_cfg.input.as_deref(), a.audio_cfg.channel)));
                a.ui().set_audio_device(s(dev_label(a.audio_cfg.output.as_deref(), "System default")));
                if a.engine.is_some() {
                    a.start_engine();
                }
            }
            None => {}
        }
    }));
    ui.on_insp_type_request(|| {
        with_app(|a| {
            let Some(n) = a.insp else { return };
            a.popup = Some(Popup::Type);
            let ui = a.ui();
            ui.set_popup_title(s(format!("{} — type", a.panel.node(n).title)));
            ui.set_popup_options(ui.get_insp_types());
            ui.invoke_open_popup();
        })
    });
    ui.on_pedal_knob_set(|i, k, x| with_app(|a| a.pedal_knob(i as usize, k as usize, Some(x), 0)));
    ui.on_pedal_knob_step(|i, k, d| with_app(|a| a.pedal_knob(i as usize, k as usize, None, d)));
    ui.on_insp_param(|i, v| {
        with_app(|a| {
            a.insp_edit(true, |a| {
                let Some(r) = a.insp_rows.get(i as usize).copied() else {
                    return;
                };
                if a.edit.get(r) == v as i16 {
                    return;
                }
                a.set_param(r, v as i16);
                let ui = a.ui();
                let m = ui.get_insp_params();
                if let Some(mut row) = m.row_data(i as usize) {
                    row.value = v;
                    row.display = s(param_text(r.param, v as i16));
                    m.set_row_data(i as usize, row);
                }
                if let Some(n) = a.insp {
                    a.refresh_pedal(n);
                }
                a.after_edit();
            })
        })
    });
    ui.on_rename(|n| {
        with_app(|a| {
            let n = n.trim().to_string();
            if n.is_empty() {
                return;
            }
            a.edit.set_name(&n);
            if a.is_live() {
                let data = a.edit.block(0).to_vec();
                a.dev.send(Cmd::Param { rel: 0, data });
            }
            a.refresh_editor();
            a.after_edit();
        })
    });
    ui.on_audition(|| with_app(audition));
    ui.on_mode_picked(|hw| with_app(|a| {
        a.set_mode(hw);
        if !hw && a.audio_cfg.input.is_none() && a.engine.is_some() {
            // without a picked input the guitar never reaches the engine: say so up front
            a.toast("PC engine: no guitar input yet. Click \"In:\" and pick your guitar interface (e.g. USB AUDIO CODEC); DI ▶ plays a demo riff", true);
            return;
        }
        a.toast(if hw { "Amp mode: edits sync to the Katana" } else { "PC engine (beta): sound comes from this computer, the Katana gets no edits" }, false);
    }));
    ui.on_audio_device_request(|input| {
        with_app(|a| {
            let list: Vec<haze_dsp::DeviceInfo> = haze_dsp::list_devices(input)
                .into_iter()
                .filter(|d| input || d.id != "default")
                .collect();
            let mut opts = vec![Opt {
                value: 0,
                label: s(if input {
                    "— None (DI player only)"
                } else {
                    if cfg!(any(windows, target_os = "macos")) {
                        "System default"
                    } else {
                        "System default (PipeWire)"
                    }
                }),
            }];
            for (i, d) in list.iter().enumerate() {
                let warn = match (d.mic, d.busy) {
                    (true, _) => "   ⚠ microphone",
                    (false, true) => "   (in use)",
                    _ => "",
                };
                opts.push(Opt {
                    value: i as i32 + 1,
                    label: s(format!("{}{warn}", d.label)),
                });
            }
            a.popup = Some(if input {
                Popup::AudioIn(list)
            } else {
                Popup::AudioOut(list)
            });
            let ui = a.ui();
            ui.set_popup_title(s(if input {
                "Guitar input"
            } else {
                "Audio output"
            }));
            ui.set_popup_options(ModelRc::new(VecModel::from(opts)));
            ui.invoke_open_popup();
        })
    });
    ui.on_audio_buffer_picked(|b| {
        with_app(|a| {
            a.audio_cfg.buffer = b as u32;
            save_audio_cfg(a.lib.root(), &a.audio_cfg);
            a.ui().set_audio_buffer(b);
            if a.engine.is_some() {
                a.start_engine();
            }
        })
    });
    ui.on_audio_rate_picked(|r| {
        with_app(|a| {
            a.audio_cfg.rate = r as u32;
            save_audio_cfg(a.lib.root(), &a.audio_cfg);
            a.ui().set_audio_rate(r);
            if a.engine.is_some() {
                a.start_engine();
            }
        })
    });
    ui.on_limiter_toggled(|on| {
        with_app(|a| {
            a.dsp.set(haze_dsp::P::Limiter, on as i32 as f32);
            a.ui().set_limiter(on);
        })
    });
    ui.on_di_toggled(|on| with_app(|a| a.set_di(on)));
    ui.on_transport(|| {
        with_app(|a| {
            if a.hw {
                a.toast("Space plays the DI loop or the looper in PC mode", false);
                return;
            }
            if a.ui().get_page() == 8 {
                a.recorder_space();
            } else if a.ui().get_page() == 6 {
                a.loop_action(0);
            } else {
                let on = !a.di_on;
                a.set_di(on);
            }
        })
    });
    ui.on_loop_action(|x| with_app(|a| a.loop_action(x)));
    studio::wire(ui);
    ui.on_click_toggled(|| with_app(|a| a.toggle_click()));
    ui.on_gain_set(|what, v| with_app(|a| a.set_gain((what == "out") as usize, v)));
    ui.on_gain_done(|| with_app(|a| a.save_ui()));
    ui.on_drum_toggled(|on| {
        with_app(|a| {
            a.dsp.set(haze_dsp::P::DrumOn, on as i32 as f32);
            a.ui().set_drum_on(on);
        })
    });
    ui.on_drum_pattern_picked(|i| {
        with_app(|a| a.practice(|c| c.pattern = i.clamp(0, haze_dsp::practice::USER as i32 - 1)))
    });
    ui.on_user_slot_picked(|u| {
        with_app(|a| {
            a.practice(|c| {
                c.slot = u.clamp(0, crate::practice::USER_SLOTS as i32 - 1) as usize;
                c.pattern = haze_dsp::practice::USER as i32;
            })
        })
    });
    ui.on_user_len_picked(|n| {
        with_app(|a| a.practice(|c| c.ulen[c.slot] = if n <= 12 { 12 } else { 16 }))
    });
    ui.on_user_copy(|| with_app(|a| a.practice(|c| c.copy_to_user())));
    ui.on_user_clear(|| with_app(|a| a.practice(|c| c.users[c.slot] = [0; 8])));
    ui.on_groove_edit(|| with_app(|a| a.practice(|c| c.copy_to_free())));
    ui.on_drum_paint(|r, from, to, v| {
        with_app(|a| {
            a.practice(|c| {
                c.paint(
                    r.max(0) as usize,
                    from.max(0) as usize,
                    to.max(0) as usize,
                    v.clamp(0, 3) as u32,
                )
            })
        })
    });
    ui.on_mix_set(|ch, v| {
        with_app(|a| {
            a.practice(|c| {
                if let Some(m) = c.mix.get_mut(ch.max(0) as usize) {
                    *m = (v * 100.0).round().clamp(0.0, 100.0) as i32;
                }
            })
        })
    });
    ui.on_mix_mute(|ch| {
        with_app(|a| {
            a.practice(|c| {
                if let Some(m) = c.mute.get_mut(ch.max(0) as usize) {
                    *m = !*m;
                }
            })
        })
    });
    ui.on_mix_reset(|ch| {
        with_app(|a| {
            a.practice(|c| {
                if let Some(m) = c.mix.get_mut(ch.max(0) as usize) {
                    *m = crate::practice::UNITY;
                }
            })
        })
    });
    ui.on_kit_set(|k, v| {
        with_app(|a| {
            a.practice(|c| match k {
                0 => c.tune = v.clamp(-6, 6),
                1 => c.decay = v.clamp(40, 200),
                2 => c.swing = v.clamp(0, 100),
                3 => c.human = v.clamp(0, 100),
                _ => c.fills = v.clamp(0, 3),
            })
        })
    });
    ui.on_time_sig_picked(|i| with_app(|a| a.practice(|c| c.sig = i.clamp(0, 2))));
    ui.on_count_in_toggled(|on| with_app(|a| a.practice(|c| c.count_in = on)));
    ui.on_loop_sync_toggled(|on| with_app(|a| a.practice(|c| c.sync = on)));
    ui.on_trainer_toggled(|on| with_app(|a| a.practice(|c| c.trainer = on)));
    ui.on_trainer_set(|st, bars, target| {
        with_app(|a| {
            a.practice(|c| {
                c.step = st.clamp(1, 10);
                c.bars = bars.clamp(1, 8);
                c.target = target.clamp(40, 240);
            })
        })
    });
    ui.on_bpm_changed(|b| with_app(|a| a.set_bpm(b)));
    ui.on_tap(|| with_app(|a| a.tap()));
    ui.on_load_ir(|p| with_app(|a| a.load_ir(&p)));
    ui.on_ir_step(|d| with_app(|a| a.ir_step(d)));
    ui.on_t3k_pick(|| with_app(|a| a.t3k_pick()));
    ui.on_practice_tab_picked(|t| {
        with_app(|a| {
            a.pr.tab = t.clamp(0, crate::practice::TABS - 1);
            a.ui().set_practice_tab(a.pr.tab);
            a.save_practice_soon();
        })
    });
    ui.on_t3k_continue(|| with_app(|a| a.t3k_continue()));
    ui.on_update_check_toggled(|on| {
        with_app(|a| {
            crate::update::set(a.lib.root(), on);
            a.ui().set_update_check(on);
        })
    });
    ui.on_update_install(|| with_app(|a| a.install_update()));
    ui.on_update_release_page(|| with_app(|a| a.open_release_page()));
    ui.on_telemetry_picked(|on| with_app(|a| a.set_telemetry(on)));
    ui.on_t3k_key_request(|| with_app(|a| a.t3k_key_request()));
    ui.on_t3k_key_saved(|k| with_app(|a| a.t3k_key_saved(&k)));
    ui.on_ir_library(|| with_app(|a| a.ir_library()));
    ui.on_ir_lib_play(|p, i| with_app(|a| a.ir_lib_play(p, i)));
    ui.on_ir_lib_fav(|p, i| with_app(|a| a.ir_lib_fav(p, i)));
    ui.on_ir_lib_trash(|p| with_app(|a| a.ir_lib_trash(p)));
    ui.on_ir_lib_open(|p| with_app(|a| a.ir_lib_open(p)));
    ui.on_ir_lib_tab_picked(|t| with_app(|a| a.ir_lib_tab(t)));
    ui.on_load_di(|p| with_app(|a| a.load_wav(&p, false)));
    // screenshots / debugging: start on the Practice page
    if std::env::var_os("HAZE_PRACTICE").is_some() {
        ui.set_page(6);
    }
    ui.on_dsp_voicing_picked(|v| {
        with_app(|a| {
            a.put_voicing(Some(v));
        })
    });
    ui.on_ab_picked(|i| with_app(|a| a.ab_pick(i)));
    // Pages: Library shows All / Favorites, Setlists shows one collection (the first by default,
    // "" when there is none). The Rig page keeps whatever collection the picker browses.
    ui.on_tuner_tuning_request(|| {
        with_app(|a| {
            let opts: Vec<Opt> = haze_dsp::tuner::TUNINGS
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let notes: Vec<&str> = t
                        .strings
                        .iter()
                        .map(|&m| haze_dsp::tuner::note_name(m))
                        .collect();
                    Opt {
                        value: i as i32,
                        label: s(format!("{}   {}", t.name, notes.join(" "))),
                    }
                })
                .collect();
            a.popup = Some(Popup::Tuning);
            let ui = a.ui();
            ui.set_popup_title(s("Tuning"));
            ui.set_popup_options(ModelRc::new(VecModel::from(opts)));
            ui.invoke_open_popup();
        })
    });
    ui.on_tuner_reference_changed(|r| {
        with_app(|a| {
            a.tu.reference = r.clamp(430, 450);
            if let Some(t) = a.tuner.as_mut() {
                t.set_reference(a.tu.reference as f32);
                t.reset_readout();
            }
            a.tu.save(a.lib.root());
            a.ui().set_tuner_reference(a.tu.reference);
        })
    });
    ui.on_tuner_mute_toggled(|on| with_app(|a| a.set_tuner_mute(on)));
    ui.on_asset_action(|op, k, p| with_app(|a| a.asset_action(op.as_str(), k, p.as_str())));
    ui.on_dual_action(|op, v| with_app(|a| a.dual_action(op.as_str(), v)));
    ui.on_split_action(|op, v| with_app(|a| a.split_action(op.as_str(), v)));
    ui.on_match_action(|op, text| with_app(|a| a.tone_match_action(op.as_str(), text.as_str())));
    ui.on_cab_action(|op, v| with_app(|a| a.cab_action(op.as_str(), v)));
    ui.on_rack_action(|op, i, v| with_app(|a| a.rack_action(op.as_str(), i, v)));
    ui.on_pcfx_toggled(|card| {
        with_app(|a| {
            if crate::pcfx::toggle(&a.dsp, card.max(0) as usize) {
                crate::pcfx::save(a.lib.root(), &a.dsp);
            }
            a.show_pcfx();
        })
    });
    ui.on_pcfx_set(|card, ctl, v| {
        with_app(|a| {
            crate::pcfx::set(&a.dsp, card.max(0) as usize, ctl.max(0) as usize, v);
            crate::pcfx::save(a.lib.root(), &a.dsp);
            a.show_pcfx();
        })
    });
    ui.on_tuner_mode_picked(|chromatic| {
        with_app(|a| {
            a.tu.chromatic = chromatic;
            a.tu.save(a.lib.root());
            a.tu.push_settings(&a.ui());
        })
    });
    ui.on_neck_key_picked(|k| {
        with_app(|a| {
            a.tu.key = k.rem_euclid(12);
            a.tu.save(a.lib.root());
            a.tu.push_neck(&a.ui());
        })
    });
    ui.on_neck_scale_picked(|i| {
        with_app(|a| {
            a.tu.scale = (i.max(0) as usize).min(crate::neck::SCALES.len() - 1);
            a.tu.save(a.lib.root());
            a.tu.push_neck(&a.ui());
        })
    });
    ui.on_page_picked(|page| {
        with_app(|a| {
            // MUTE belongs to the tuner: leaving the page brings the sound back
            if page != 4 && a.ui().get_tuner_mute() {
                a.set_tuner_mute(false);
            }
            if page == 5 {
                a.show_pcfx();
            }
            if page == 6 {
                // looper memory on the first visit, not at start-up
                a.ensure_loop_buffer();
            }
            if page == 7 {
                a.tu.push_neck(&a.ui());
            }
            if page == 4 {
                // a fresh visit starts with no string marked tuned
                a.tu.reset_strings();
                a.tu.push_settings(&a.ui());
            }
            let in_set = a.nav_sel != "all" && a.nav_sel != "fav";
            match page {
                1 if in_set => a.nav_sel = "all".into(),
                2 if !in_set || a.nav_sel.is_empty() => {
                    let sets = a.lib.setlists.iter();
                    let first = sets
                        .clone()
                        .find(|x| x.kind != SetlistKind::Backup)
                        .or_else(|| sets.clone().next());
                    a.nav_sel = first.map(|x| x.id.clone()).unwrap_or_default();
                }
                _ => {}
            }
            a.ui().set_nav_selected(s(&a.nav_sel));
            a.ui().set_page(page);
            a.refresh_list();
            // these two read the page to know whether they are on screen
            if page == 8 {
                a.studio_frame();
            }
            if page == 9 {
                a.midi_ports();
            }
        })
    });
    // ◀ ▶ in the preset header: step through amp channels in AMP mode, or collection presets otherwise
    ui.on_tone_step(|d| {
        with_app(|a| {
            if a.ui().get_hw_mode() && a.amp_model.is_some() && a.ui().get_arrows_amp() {
                let n = 9i32;
                let cur = a.cur_slot as i32;
                let next = (cur + d).rem_euclid(n) as u8;
                a.dev.send(Cmd::SelectSlot(next));
                return;
            }
            if a.visible.is_empty() {
                return;
            }
            let n = a.visible.len() as i32;
            let cur = a
                .sel
                .as_ref()
                .and_then(|id| a.visible.iter().position(|v| v == id))
                .map_or(if d > 0 { -1 } else { n }, |i| i as i32);
            let next = (cur + d).rem_euclid(n) as usize;
            let id = a.visible[next].clone();
            a.go_to(&id, true);
        })
    });
    // ---------------------------------------------------------------- setlist editing
    // Rows are addressed by their position in the visible list; the setlist itself is edited
    // by tone id, so a search or tag filter never scrambles the stored order.
    ui.on_set_new(|| {
        with_app(|a| {
            let n = a
                .lib
                .setlists
                .iter()
                .filter(|x| x.kind == SetlistKind::Setlist)
                .count()
                + 1;
            match a
                .lib
                .add_setlist(&format!("Setlist {n}"), SetlistKind::Setlist, vec![])
            {
                Ok(id) => {
                    a.nav_sel = id;
                    a.ui().set_nav_selected(s(&a.nav_sel));
                    a.refresh_nav();
                    a.refresh_list();
                }
                Err(e) => a.toast(e.to_string(), true),
            }
        })
    });
    ui.on_set_rename(|name| {
        with_app(|a| {
            let name = name.trim().to_string();
            let id = a.nav_sel.clone();
            if name.is_empty() || !a.lib.setlists.iter().any(|x| x.id == id) {
                return;
            }
            if let Err(e) = a.lib.update_setlist(&id, |x| x.name = name) {
                a.toast(e.to_string(), true);
            }
            a.refresh_nav();
            a.refresh_list();
        })
    });
    ui.on_set_add_current(|| {
        with_app(|a| {
            let (Some(tid), id) = (a.sel.clone(), a.nav_sel.clone()) else {
                return;
            };
            a.add_to_setlist(&tid, &id);
        })
    });
    ui.on_tone_add_to(|i, set| {
        with_app(|a| {
            let Some(tid) = a.visible.get(i as usize).cloned() else {
                return;
            };
            a.add_to_setlist(&tid, &set);
        })
    });
    ui.on_song_move(|i, d| {
        with_app(|a| {
            let id = a.nav_sel.clone();
            let Some(tid) = a.visible.get(i as usize).cloned() else {
                return;
            };
            let r = a.lib.update_setlist(&id, |x| {
                if let Some(k) = x.tones.iter().position(|t| *t == tid) {
                    let j = k as i32 + d;
                    if j >= 0 && (j as usize) < x.tones.len() {
                        x.tones.swap(k, j as usize);
                    }
                }
            });
            if let Err(e) = r {
                a.toast(e.to_string(), true);
            }
            a.refresh_list();
        })
    });
    ui.on_song_remove(|i| {
        with_app(|a| {
            let id = a.nav_sel.clone();
            let Some(tid) = a.visible.get(i as usize).cloned() else {
                return;
            };
            let mut pos = 0;
            let mut name = String::new();
            if let Err(e) = a.lib.update_setlist(&id, |x| {
                if let Some(k) = x.tones.iter().position(|t| *t == tid) {
                    pos = k;
                    x.tones.remove(k);
                }
            }) {
                a.toast(e.to_string(), true);
                return;
            }
            if let Some(t) = a.lib.tone(&tid) {
                name = t.name.clone();
            }
            a.refresh_nav();
            a.refresh_list();
            a.toast_undo(
                format!("“{name}” removed from the setlist"),
                UndoOp::Song {
                    set: id,
                    tone: tid,
                    pos,
                },
            );
        })
    });
    // Starter rigs: copy the template into the library and open it on the rig
    ui.on_template_use(|i| {
        with_app(|a| {
            let Some(t) = crate::templates::TEMPLATES.get(i as usize) else {
                return;
            };
            let mut p = t.build(&a.mk2);
            // rigs are written for the MkII; a connected Gen 3 gets them converted
            if a.amp_model == Some(AmpModel::Gen3) {
                p = katana_core::convert::mk2_to_gen3(&p).0;
            }
            let studio = t.studio();
            // what such a rig adds plays in the PC engine only
            let to_pc = studio.is_some() && a.hw;
            if to_pc {
                a.set_mode(false);
            }
            match a
                .lib
                .add_with_studio(p, "Haze starter rig", t.blurb, studio)
            {
                Ok((id, new)) => {
                    a.nav_sel = "all".into();
                    a.ui().set_nav_selected(s("all"));
                    a.refresh_nav();
                    a.refresh_list();
                    a.go_to(&id, true);
                    a.ui().set_page(0);
                    a.toast(
                        if new {
                            let mode = if to_pc { " · switched to PC mode" } else { "" };
                            format!("“{}” added to your library{mode}", t.name)
                        } else {
                            format!("“{}” is already in your library", t.name)
                        },
                        false,
                    );
                }
                Err(e) => a.toast(e.to_string(), true),
            }
        })
    });
    ui.on_sort_picked(|v| {
        with_app(|a| {
            a.sort = v;
            a.ui().set_sort(v);
            a.save_ui();
            a.refresh_list();
        })
    });
    ui.on_skin_picked(|v| {
        with_app(|a| {
            a.skin = v;
            a.ui().global::<T>().set_skin(v);
            a.save_ui();
            // block colours come from Rust: repaint the chain and the open inspector
            a.refresh_editor();
        })
    });
    ui.on_gear_pedals_picked(|v| {
        with_app(|a| {
            a.gear_pedals = v;
            a.ui().set_gear_pedals(v);
            a.save_ui();
            a.refresh_rig();
        })
    });
    ui.on_effect_names_picked(|v| {
        with_app(|a| {
            a.effect_names = v;
            a.ui().global::<T>().set_effect_names(v);
            a.save_ui();
        })
    });
    ui.on_hints_toggled(|v| {
        with_app(|a| {
            a.hints = v;
            a.ui().global::<T>().set_hints(v);
            a.save_ui();
        })
    });
    ui.on_ui_scale_picked(|v| {
        with_app(|a| {
            a.ui_scale = v;
            a.ui().set_ui_scale(v);
            a.save_ui();
            a.apply_scale();
        })
    });
    ui.on_set_tags(|t| {
        with_app(|a| {
            let Some(id) = a.sel.clone() else { return };
            let mut tags: Vec<String> = t
                .split(',')
                .map(|x| x.trim().trim_start_matches('#').to_string())
                .filter(|x| !x.is_empty())
                .collect();
            tags.dedup();
            if let Err(e) = a.lib.update_tone(&id, |x| x.tags = tags) {
                a.toast(e.to_string(), true);
                return;
            }
            // a filter on a tag nobody carries any more would show an empty library
            if let Some(u) = a.tag.strip_prefix('#') {
                if !a.lib.tones.iter().any(|x| x.tags.iter().any(|g| g == u)) {
                    a.tag.clear();
                    a.ui().set_tag(s(""));
                }
            }
            a.refresh_editor();
            a.refresh_list();
        })
    });
    ui.on_tag_picked(|t| {
        with_app(|a| {
            a.tag = t.to_string();
            a.ui().set_tag(t);
            a.refresh_list();
        })
    });
    ui.on_save(|| with_app(|a| a.save_current()));
    ui.on_save_copy(|| {
        with_app(|a| {
            let Some(id) = a.sel.clone() else { return };
            let origin = a
                .lib
                .tone(&id)
                .map(|t| t.origin.clone())
                .unwrap_or_default();
            let mut p = a.edit.clone();
            let base = p.name();
            let mut name: String =
                format!("{} 2", base.chars().take(14).collect::<String>().trim_end());
            let mut n = 2;
            while a.lib.tones.iter().any(|t| t.name == name) && n < 99 {
                n += 1;
                name = format!(
                    "{} {n}",
                    base.chars()
                        .take(16 - 1 - n.to_string().len())
                        .collect::<String>()
                        .trim_end()
                );
            }
            p.set_name(&name);
            match a.lib.add_with_studio(p, &origin, "", a.rack.document()) {
                Ok((_, false)) => a.toast("A copy with this name already exists", true),
                Ok((nid, true)) => {
                    a.edit = a.saved.clone();
                    a.refresh_nav();
                    a.refresh_list();
                    a.select(&nid);
                    a.toast(format!("Created “{name}”"), false);
                }
                Err(e) => a.toast(e.to_string(), true),
            }
        })
    });
    ui.on_insp_delay_sync(|ms| with_app(|a| a.insp_edit(false, |a| a.delay_sync(ms))));
    ui.on_undo(|| with_app(|a| a.history_step(false)));
    ui.on_redo(|| with_app(|a| a.history_step(true)));
    ui.on_revert(|| {
        with_app(|a| {
            a.jointly(|a| {
                a.edit = a.saved.clone();
                if a.is_live() {
                    a.dev.send(Cmd::Audition(Box::new(a.edit.clone())));
                }
                a.refresh_editor();
                a.after_edit();
                a.rack_action("revert", 0, 0);
            });
        })
    });
    ui.on_delete_tone(|| {
        with_app(|a| {
            let Some(id) = a.sel.clone() else { return };
            a.trash_tone(&id);
        })
    });
    ui.on_tone_trash(|i| {
        with_app(|a| {
            if let Some(id) = a.visible.get(i as usize).cloned() {
                a.trash_tone(&id);
            }
        })
    });
    ui.on_export_tone(|haze| {
        with_app(|a| {
            if let Some(id) = a.sel.clone() {
                let name = a.edit.name();
                a.export(&name, vec![id], if haze { &["haze"] } else { &["tsl"] });
            }
        })
    });
    ui.on_export_list(|| {
        with_app(|a| {
            let title = a.ui().get_nav_title().to_string();
            let ids = a.visible.clone();
            // PC presets go out whole beside the file for BOSS Tone Studio
            let haze = (ids.iter()).any(|i| a.lib.tone(i).is_some_and(|t| t.studio.is_some()));
            let formats: &[&str] = if haze { &["haze", "tsl"] } else { &["tsl"] };
            a.export(&title, ids, formats);
        })
    });
    ui.on_write_slot(|slot| {
        with_app(|a| {
            if a.sel.is_none() {
                return;
            }
            if !fit_to_amp(a) {
                return;
            }
            let name = a.edit.name();
            // read the slot first so its current content lands in the library, then write
            a.pending_write = Some((slot as u8, a.edit.clone(), name));
            a.dev.send(Cmd::ReadSlot(slot as u8));
        })
    });
    ui.on_write_setlist(|| {
        with_app(|a| {
            let Some(amp) = a.amp_model else {
                a.toast("Connect an amp first", true);
                return;
            };
            let ids: Vec<String> = a.visible.iter().take(8).cloned().collect();
            if ids.is_empty() {
                return;
            }
            // Back up current amp channels before overwriting
            a.dev.send(Cmd::ReadAllSlots);
            let mut written = 0usize;
            for (i, id) in ids.iter().enumerate() {
                let Some(tone) = a.lib.tones.iter().find(|t| &t.id == id) else {
                    continue;
                };
                let patch = if tone.patch.model() == amp {
                    tone.patch.clone()
                } else if amp == katana_core::model::Model::Gen3
                    && tone.patch.model() == katana_core::model::Model::Mk2
                {
                    katana_core::convert::mk2_to_gen3(&tone.patch).0
                } else {
                    continue;
                };
                let slot = (i + 1) as u8;
                a.dev.send(Cmd::WriteSlot {
                    slot,
                    patch: Box::new(patch),
                });
                written += 1;
            }
            a.dev.send(Cmd::ReadAllSlots);
            if written > 0 {
                a.toast(
                    &format!(
                        "Loaded {written} preset{} to amp channels A1–B4",
                        if written == 1 { "" } else { "s" }
                    ),
                    false,
                );
            } else {
                a.toast("No compatible presets to load to this amp", true);
            }
        })
    });
    ui.on_open_discord(|| {
        let _ = crate::t3k::open_browser("https://discord.gg/xSnKEjVyCu");
    });
    ui.on_open_sponsor(|| {
        let _ = crate::t3k::open_browser("https://github.com/sponsors/wiktor-jozwiak");
    });
    ui.on_open_github(|| {
        let _ = crate::t3k::open_browser("https://github.com/wiktor-jozwiak/haze");
    });
    ui.on_connect(|| {
        with_app(|a| {
            a.ui().set_conn_text(s("Connecting…"));
            a.dev.send(Cmd::Connect);
        })
    });
    ui.on_select_slot(|i| with_app(|a| a.dev.send(Cmd::SelectSlot(i as u8))));
    ui.on_pull_slot(|i| with_app(|a| a.dev.send(Cmd::ReadSlot(i as u8))));
    ui.on_backup_amp(|| with_app(|a| a.dev.send(Cmd::ReadAllSlots)));
    ui.on_import_path(|p| with_app(|a| a.import_path(&p)));
    ui.on_loop_track_picked(|k| {
        with_app(|a| {
            a.loop_track = (k as usize).min(2);
            a.ui().set_loop_track(a.loop_track as i32);
        })
    });
    ui.on_loop_import(|p| with_app(|a| a.loop_import(&p)));
    ui.on_import_windows(|| {
        with_app(|a| {
            let dirs = find_bts_dirs();
            if dirs.is_empty() {
                a.toast("No mounted BOSS Tone Studio library", true);
                return;
            }
            for d in dirs {
                a.import_path(&d.to_string_lossy());
            }
        })
    });
}

/// Makes the tone on screen playable on the connected amp. A MkII tone headed for a Gen 3 is
/// converted (BOSS Tone Studio's own table), stored as a new library tone and opened in its
/// place. A Gen 3 tone cannot go back to a MkII. False: nothing to send.
fn fit_to_amp(a: &mut App) -> bool {
    let Some(amp) = a.amp_model else { return true };
    if a.sel.is_none() || a.edit.model() == amp {
        return true;
    }
    if amp != AmpModel::Gen3 {
        a.toast(
            format!(
                "This tone is for the {}, the connected amp is a {}",
                a.edit.model().label(),
                amp.label()
            ),
            true,
        );
        return false;
    }
    let src = a.sel.clone().unwrap_or_default();
    let origin = a
        .lib
        .tone(&src)
        .map(|t| t.origin.clone())
        .unwrap_or_default();
    let (g3, lost) = katana_core::convert::mk2_to_gen3(&a.edit);
    let origin = if origin.is_empty() {
        "Converted from MkII".to_string()
    } else {
        format!("Converted from MkII · {origin}")
    };
    match a.lib.add_patch(g3, &origin, "") {
        Ok((id, _)) => {
            a.refresh_nav();
            a.refresh_list();
            a.select(&id);
            if lost.is_empty() {
                a.toast("Converted to KATANA Gen 3 and saved as a new tone", false);
            } else {
                a.toast(format!("Converted to KATANA Gen 3. Types with no Gen 3 equivalent were replaced in: {}", lost.join(", ")), false);
            }
            true
        }
        Err(e) => {
            a.toast(e.to_string(), true);
            false
        }
    }
}

fn audition(a: &mut App) {
    if !a.connected {
        a.toast("Amp not connected", true);
        return;
    }
    if !fit_to_amp(a) {
        return;
    }
    let Some(id) = a.sel.clone() else { return };
    a.dev.send(Cmd::Audition(Box::new(a.edit.clone())));
    let prev = a.live.replace(id.clone());
    if let Some(p) = prev {
        a.refresh_row(&p);
    }
    a.refresh_row(&id);
    a.ui().set_ed_live(true);
}

impl Drop for App {
    fn drop(&mut self) {
        self.dev.send(Cmd::Shutdown);
    }
}

/// Usage ping: ask once, ping if the answer was yes. Does nothing in a build with no endpoint.
pub fn start_telemetry() {
    if crate::telemetry::url().is_none() {
        return;
    }
    with_app(|a| {
        let ui = a.ui();
        ui.set_has_telemetry(true);
        match crate::telemetry::answer(a.lib.root()) {
            None => ui.set_show_telemetry(true),
            Some(on) => {
                ui.set_telemetry(on);
                crate::telemetry::ping(a.lib.root(), None);
            }
        }
    });
}

/// Window only: ask GitHub (once a day) whether there is a newer release.
pub fn start_update_check() {
    let mut root = None;
    with_app(|a| {
        a.ui()
            .set_update_check(crate::update::enabled(a.lib.root()));
        root = Some(a.lib.root().to_path_buf());
    });
    // outside `with_app`: a cached answer calls back at once
    if let Some(root) = root {
        crate::update::check(&root, |v| {
            let _ = slint::invoke_from_event_loop(move || with_app(|a| a.on_new_version(v)));
        });
    }
}

pub fn shutdown() {
    let app = APP.with(|a| a.borrow_mut().take());
    if let Some(app) = app {
        let mut a = app.borrow_mut();
        a.engine = None;
        a.takes_finish();
        a.dev.send(Cmd::Shutdown);
        drop(a);
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// inotify on <library>/tones and /setlists; blocks in poll (no CPU while idle), coalesces a
/// burst of writes into one reload 250 ms after the last event.
#[cfg(target_os = "linux")]
fn watch_library(root: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let dirs: Vec<std::ffi::CString> = ["tones", "setlists"]
        .iter()
        .filter_map(|d| std::ffi::CString::new(root.join(d).as_os_str().as_bytes()).ok())
        .collect();
    let _ = std::thread::Builder::new()
        .name("haze-library-watch".into())
        .spawn(move || unsafe {
            let fd = libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK);
            if fd < 0 {
                return;
            }
            let mask =
                libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM | libc::IN_DELETE;
            for d in &dirs {
                libc::inotify_add_watch(fd, d.as_ptr(), mask);
            }
            let mut buf = [0u8; 4096];
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            loop {
                if libc::poll(&mut pfd, 1, -1) < 0 {
                    break;
                }
                // drain, then keep draining until the burst has been quiet for 250 ms
                loop {
                    while libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) > 0 {}
                    if libc::poll(&mut pfd, 1, 250) <= 0 {
                        break;
                    }
                }
                if slint::invoke_from_event_loop(|| with_app(|a| a.reload_library())).is_err() {
                    break;
                }
            }
            libc::close(fd);
        });
}

/// Windows: change notifications on <library>/tones and /setlists; blocks in
/// WaitForMultipleObjects (no CPU while idle), same 250 ms coalescing as on Linux.
#[cfg(windows)]
fn watch_library(root: &std::path::Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_TIMEOUT};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};
    let dirs: Vec<Vec<u16>> = ["tones", "setlists"]
        .iter()
        .map(|d| root.join(d).as_os_str().encode_wide().chain([0]).collect())
        .collect();
    let _ = std::thread::Builder::new()
        .name("haze-library-watch".into())
        .spawn(move || unsafe {
            let mask = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE;
            let hs: Vec<HANDLE> = dirs
                .iter()
                .map(|d| FindFirstChangeNotificationW(d.as_ptr(), 0, mask))
                .filter(|h| *h != INVALID_HANDLE_VALUE)
                .collect();
            if hs.is_empty() {
                return;
            }
            let rearm = || {
                hs.iter().for_each(|h| {
                    FindNextChangeNotification(*h);
                })
            };
            loop {
                if WaitForMultipleObjects(hs.len() as u32, hs.as_ptr(), 0, INFINITE) == WAIT_FAILED
                {
                    break;
                }
                // re-arm, then keep re-arming until the burst has been quiet for 250 ms
                loop {
                    rearm();
                    if WaitForMultipleObjects(hs.len() as u32, hs.as_ptr(), 0, 250) == WAIT_TIMEOUT
                    {
                        break;
                    }
                }
                if slint::invoke_from_event_loop(|| with_app(|a| a.reload_library())).is_err() {
                    break;
                }
            }
            hs.iter().for_each(|h| {
                FindCloseChangeNotification(*h);
            });
        });
}

/// macOS: kqueue on <library>/tones and /setlists. A directory's NOTE_WRITE fires when an entry
/// is created, removed or renamed (the library saves through a temp file and a rename); blocks
/// in kevent (no CPU while idle), same 250 ms coalescing as on Linux.
#[cfg(target_os = "macos")]
fn watch_library(root: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    let dirs: Vec<std::ffi::CString> = ["tones", "setlists"]
        .iter()
        .filter_map(|d| std::ffi::CString::new(root.join(d).as_os_str().as_bytes()).ok())
        .collect();
    let _ = std::thread::Builder::new()
        .name("haze-library-watch".into())
        .spawn(move || unsafe {
            let kq = libc::kqueue();
            if kq < 0 {
                return;
            }
            let fds: Vec<i32> = dirs
                .iter()
                .map(|d| libc::open(d.as_ptr(), libc::O_EVTONLY))
                .filter(|fd| *fd >= 0)
                .collect();
            let changes: Vec<libc::kevent> = fds
                .iter()
                .map(|fd| libc::kevent {
                    ident: *fd as usize,
                    filter: libc::EVFILT_VNODE,
                    flags: libc::EV_ADD | libc::EV_CLEAR,
                    fflags: libc::NOTE_WRITE | libc::NOTE_DELETE | libc::NOTE_RENAME,
                    data: 0,
                    udata: null_mut(),
                })
                .collect();
            let close_all = || {
                fds.iter().for_each(|fd| {
                    libc::close(*fd);
                });
                libc::close(kq);
            };
            if fds.is_empty()
                || libc::kevent(
                    kq,
                    changes.as_ptr(),
                    changes.len() as i32,
                    null_mut(),
                    0,
                    null(),
                ) < 0
            {
                return close_all();
            }
            let mut evs: [libc::kevent; 8] = std::mem::zeroed();
            let quiet = libc::timespec {
                tv_sec: 0,
                tv_nsec: 250_000_000,
            };
            loop {
                if libc::kevent(kq, null(), 0, evs.as_mut_ptr(), evs.len() as i32, null()) < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                // keep draining until the burst has been quiet for 250 ms
                while libc::kevent(kq, null(), 0, evs.as_mut_ptr(), evs.len() as i32, &quiet) > 0 {}
                if slint::invoke_from_event_loop(|| with_app(|a| a.reload_library())).is_err() {
                    break;
                }
            }
            close_all();
        });
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn watch_library(_root: &std::path::Path) {}

#[cfg(test)]
mod drive_tests {
    #[test]
    fn amp_models_land_on_the_drive_scale() {
        let d = super::drive_level;
        assert_eq!(d("ACOUSTIC"), 0);
        assert_eq!(d("CLEAN VARIATION"), 1);
        assert_eq!(d("VO DRIVE"), 2);
        assert_eq!(d("CRUNCH"), 3);
        assert_eq!(d("LEAD"), 4);
        assert_eq!(d("POWER DRIVE"), 4);
        assert_eq!(d("BROWN VARIATION"), 5);
        assert_eq!(d("R-FIER MODERN"), 5);
    }
}

#[cfg(test)]
mod audio_cfg_tests {
    use super::{load_audio_cfg, save_audio_cfg};

    #[test]
    fn guitar_channel_round_trips() {
        let dir = std::env::temp_dir().join(format!("haze-audio-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ch in [Some(1), Some(0), None] {
            let c = haze_dsp::Config {
                input: Some("front:CARD=CODEC,DEV=0".into()),
                channel: ch,
                ..Default::default()
            };
            save_audio_cfg(&dir, &c);
            assert_eq!(load_audio_cfg(&dir).channel, ch);
        }
        // configs written before `ch=` existed load as auto
        std::fs::write(
            dir.join("audio.conf"),
            "in=front:CARD=CODEC,DEV=0\nout=\nbuffer=128\nrate=48000\n",
        )
        .unwrap();
        assert_eq!(load_audio_cfg(&dir).channel, None);
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod display_tests {
    use super::{index_table, mk2_id, param_text, AmpModel};
    use katana_core::map::{Key, ParamRef};

    fn text(block: &str, prm: &'static str, v: i16) -> String {
        let r = ParamRef::find(block, Key::Prm(prm))
            .unwrap_or_else(|| panic!("{block}/{prm} is not in the map"));
        param_text(r.param, v)
    }

    #[test]
    fn reverb_time_counts_tenths_of_a_second() {
        let t = |v| text("Patch_1", "PRM_REVERB_TIME", v);
        assert_eq!(t(1), "0.1 s");
        assert_eq!(t(10), "1.0 s");
        assert_eq!(t(30), "3.0 s");
        assert_eq!(t(99), "9.9 s");
        assert_eq!(t(100), "10.0 s");
    }

    #[test]
    fn cut_filters_show_the_boss_frequencies() {
        assert_eq!(text("Patch_1", "PRM_REVERB_LOWCUT", 0), "FLAT");
        assert_eq!(text("Patch_1", "PRM_REVERB_LOWCUT", 1), "20 Hz");
        assert_eq!(text("Patch_1", "PRM_REVERB_LOWCUT", 12), "250 Hz");
        assert_eq!(text("Patch_1", "PRM_REVERB_LOWCUT", 17), "800 Hz");
        assert_eq!(text("Patch_1", "PRM_REVERB_HICUT", 0), "630 Hz");
        assert_eq!(text("Patch_1", "PRM_REVERB_HICUT", 10), "6.3 kHz");
        assert_eq!(text("Patch_1", "PRM_REVERB_HICUT", 13), "12.5 kHz");
        assert_eq!(text("Patch_1", "PRM_REVERB_HICUT", 14), "FLAT");
        // the same scales on the other blocks that have them
        assert_eq!(text("Delay(1)", "PRM_DLY_COMMON_HICUT", 14), "FLAT");
        assert_eq!(text("Fx(1)", "PRM_FX1_PEQ_HIGH_CUT", 14), "FLAT");
        assert_eq!(text("Patch_Mk2V2", "PRM_SOLO_EQ_LOW_CUT", 0), "FLAT");
    }

    #[test]
    fn times_show_their_unit() {
        assert_eq!(text("Patch_1", "PRM_REVERB_PREDELAY", 10), "10 ms");
        assert_eq!(text("Delay(1)", "PRM_DLY_COMMON_DLY_TIME", 400), "400 ms");
        assert_eq!(text("Delay(1)", "PRM_DLY_COMMON_DLY_TIME", 2000), "2000 ms");
        assert_eq!(text("Delay(1)", "PRM_DLY_PAN_TAPTIME", 50), "50 %");
        assert_eq!(text("Fx(1)", "PRM_FX1_PITCHSHIFT_PREDELAY1", 300), "300 ms");
        assert_eq!(
            text("Fx(1)", "PRM_FX1_DC30_ECHO_REPEAT_RATE", 400),
            "400 ms"
        );
        // 2x2 chorus pre-delay counts half milliseconds
        assert_eq!(text("Fx(1)", "PRM_FX1_2x2CHORUS_LOW_PREDELAY", 0), "0.0 ms");
        assert_eq!(text("Fx(1)", "PRM_FX1_2x2CHORUS_LOW_PREDELAY", 3), "1.5 ms");
        assert_eq!(
            text("Fx(1)", "PRM_FX1_2x2CHORUS_HIGH_PREDELAY", 80),
            "40.0 ms"
        );
    }

    #[test]
    fn scales_and_special_values() {
        assert_eq!(text("Fx(1)", "PRM_FX1_2x2CHORUS_XOVERF", 0), "100 Hz");
        assert_eq!(text("Fx(1)", "PRM_FX1_2x2CHORUS_XOVERF", 16), "4 kHz");
        assert_eq!(text("Patch_1", "PRM_MASTER_KEY", 0), "C");
        assert_eq!(text("Patch_1", "PRM_MASTER_KEY", 11), "B");
        assert_eq!(text("Fx(1)", "PRM_FX1_HUMANIZER_VOWEL1", 0), "A");
        assert_eq!(text("Fx(1)", "PRM_FX1_HUMANIZER_VOWEL1", 4), "U");
        assert_eq!(text("Fx(1)", "PRM_FX1_SLICER_PATTERN", 0), "P1");
        assert_eq!(text("Fx(1)", "PRM_FX1_SLICER_PATTERN", 19), "P20");
        assert_eq!(text("Fx(1)", "PRM_FX1_PHASER_STEPRATE", -1), "OFF");
        assert_eq!(text("Fx(1)", "PRM_FX1_PHASER_STEPRATE", 0), "0");
        assert_eq!(text("Fx(1)", "PRM_FX1_PHASER_STEPRATE", 50), "50");
    }

    #[test]
    fn signed_values_carry_their_sign() {
        assert_eq!(text("Fx(1)", "PRM_FX1_PITCHSHIFT_PITCH1", -24), "-24 st");
        assert_eq!(text("Fx(1)", "PRM_FX1_PITCHSHIFT_PITCH1", 0), "0 st");
        assert_eq!(text("Fx(1)", "PRM_FX1_PITCHSHIFT_PITCH1", 12), "+12 st");
        assert_eq!(text("Patch_0", "PRM_ODDS_TONE", 12), "+12");
        assert_eq!(text("Patch_0", "PRM_ODDS_TONE", 0), "0");
        assert_eq!(text("Patch_0", "PRM_ODDS_TONE", -7), "-7");
        assert_eq!(text("Fx(1)", "PRM_FX1_PEQ_LEVEL", 5), "+5 dB");
        assert_eq!(text("Fx(1)", "PRM_FX1_PEQ_LEVEL", 0), "0 dB");
        assert_eq!(text("Fx(1)", "PRM_FX1_HARMONIST_V1_HARM_1", -5), "-5 st");
        assert_eq!(text("Fx(1)", "PRM_FX1_HARMONIST_V2_HARM_12", 7), "+7 st");
    }

    #[test]
    fn knob_positions_are_not_signed() {
        // -1…100: a 0…100 position with a -1 sentinel, not a knob centred on zero
        assert_eq!(text("Status", "PRM_KNOB_POS_FX", 50), "50");
        assert_eq!(text("Status", "PRM_KNOB_POS_FX", 0), "0");
    }

    #[test]
    fn plain_knobs_stay_plain_numbers() {
        assert_eq!(text("Patch_1", "PRM_REVERB_EFFECT_LEVEL", 35), "35");
        assert_eq!(text("Patch_1", "PRM_REVERB_DENSITY", 8), "8");
        assert_eq!(text("Patch_0", "PRM_PREAMP_A_GAIN", 60), "60");
    }

    /// A step beyond a table would show a bare number again, so every table must cover the whole
    /// range of every parameter that uses it (and no parameter may silently drop out of it).
    #[test]
    fn index_tables_match_the_ranges() {
        for (m, least) in [(AmpModel::Mk2, 45), (AmpModel::Gen3, 43)] {
            let mut n = 0;
            for b in m.blocks() {
                for d in b.params {
                    if let Some(t) = index_table(mk2_id(d.prm)) {
                        assert_eq!(
                            (d.min, d.max as usize + 1),
                            (0, t.len()),
                            "{}/{}",
                            b.key,
                            d.prm
                        );
                        n += 1;
                    }
                }
            }
            assert!(n >= least, "{m:?}: only {n} parameters use a scale");
        }
    }

    #[test]
    fn gen3_params_read_like_their_mkii_twins() {
        let text3 = |block: &str, prm: &'static str, v: i16| {
            let r = ParamRef::find_in(AmpModel::Gen3, block, Key::Prm(prm))
                .unwrap_or_else(|| panic!("{block}/{prm}"));
            param_text(r.param, v)
        };
        assert_eq!(text3("DELAY(2)", "PRMID_PATCH_DELAY_TIME", 450), "450 ms");
        assert_eq!(text3("REVERB(1)", "PRMID_PATCH_REVERB_TIME", 25), "2.5 s");
        assert_eq!(text3("EQ_PEQ(1)", "PRMID_PATCH_EQ_PEQ_LOW_CUT", 0), "FLAT");
        assert_eq!(
            text3("EQ_PEQ(1)", "PRMID_PATCH_EQ_PEQ_LOW_GAIN", 3),
            "+3 dB"
        );
        assert_eq!(text3("EQ_GE10(1)", "PRMID_PATCH_EQ_GE10_1kHz", -4), "-4 dB");
        assert_eq!(text3("AMP", "PRMID_PATCH_AMP_GAIN", 60), "60");
        assert_eq!(text3("OTHER", "PRMID_PATCH_OTHER_MASTER_KEY", 6), "F#");
    }
}
