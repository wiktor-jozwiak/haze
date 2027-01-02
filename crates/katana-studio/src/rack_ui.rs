//! Per-tone Studio rack. A/B compares amp patches through the same PC rack.
use super::gear_look::{look, Family};
use super::pc_chain::{end_of, Stage};
use super::{s, App, History};
use crate::{AssetRow, CabUi, DualUi, GearAsset, GearLook, RackControl, RackRow, SplitUi, StripUi};
use haze_dsp::conv::{CabMix, CabShape, MicPos};
use haze_dsp::desk::{Desk, Strip, ROOMS};
use haze_dsp::dual::{Branch, Settings};
use haze_dsp::stock::{available, CONES_COUNT, MICS, SPEAKERS};
use haze_dsp::{
    rack::{Block, Kind, Rack, LIMIT},
    Cmd, Fx, Host, Params, PathMix, Route, Unit, P, TWINS,
};
use katana_core::chain::Node;
use katana_core::map::ParamRef;
use katana_core::patch::Patch;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use slint::{Model, VecModel};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    blocks: Vec<Block>,
    /// PC amp in place of the one the KATANA type maps to (`haze_dsp::blocks::VOICINGS`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voicing: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nam: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cab: Option<Cab>,
    /// where the mics stand; absent: the default spots
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mics: Option<Mics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    room: Option<Ambience>,
    /// the mixer behind the cabinet; absent: both mics in one response, like before there was one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    desk: Option<Desk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dual: Option<Dual>,
    /// the curve that brings the preset to a recording
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tone_match: Option<haze_dsp::tonematch::ToneMatch>,
    /// the user's own order of the chain; absent: the usual one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<Route>,
    /// preset blocks taken off the chain
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden: Vec<Fx>,
    /// second copies of preset blocks, played by the PC engine only
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    twins: Vec<Twin>,
}

/// A second copy of a preset block with settings of its own: the blocks of the patch as they
/// were when it was made and as they were edited since. Only the values of its own block are
/// read, and nothing of them goes to the amp. `id` is what the order calls it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Twin {
    pub(super) id: u32,
    pub(super) of: Fx,
    /// block key → bytes as hex, like a tone file
    pub(super) blocks: BTreeMap<String, String>,
}

/// `base` with the blocks of the copy.
pub(super) fn twin_patch(t: &Twin, base: &Patch) -> Patch {
    let mut p = base.clone();
    for (key, hex) in &t.blocks {
        let Some(i) = p.model().block_index(key) else {
            continue;
        };
        let pair = |i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        let bytes: Vec<u8> = (0..hex.len() / 2).filter_map(|i| pair(2 * i)).collect();
        p.set_block(i, &bytes);
    }
    p
}

/// The blocks of `p` as a copy stores them.
pub(super) fn twin_blocks(p: &Patch) -> BTreeMap<String, String> {
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect();
    let all = p.iter_blocks();
    all.map(|(k, b)| (k.to_string(), hex(b))).collect()
}

/// The PC side of a preset, as undo sees it. Pinned files are not in here: loading one can take
/// seconds, so only Revert brings them back.
#[derive(Clone, PartialEq, Debug, Default)]
pub(super) struct Rig {
    pub(super) blocks: Vec<Block>,
    /// amp A picked for the PC alone (PUSHED, MODERN, BASS): the KATANA has no such type
    pub(super) voicing: Option<i32>,
    pub(super) order: Option<Route>,
    pub(super) hidden: Vec<Fx>,
    pub(super) twins: Vec<Twin>,
    pub(super) cab: Option<Cab>,
    pub(super) mics: Mics,
    pub(super) room: Ambience,
    pub(super) desk: Option<Desk>,
    pub(super) dual: Option<Dual>,
    pub(super) tone_match: Option<haze_dsp::tonematch::ToneMatch>,
}

/// The preset's second amp branch. Files are named like pinned ones.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Dual {
    pub(super) settings: Settings,
    /// capture instead of the modelled voicing
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) nam: Option<String>,
    /// user IR instead of the voicing's cabinet
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ir: Option<String>,
    /// mic B of this cabinet
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cab: Option<Cab>,
    /// where the two mics of this cabinet stand
    #[serde(default, skip_serializing_if = "is_default")]
    pub(super) mics: Mics,
    /// the mixer behind this cabinet
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) desk: Option<Desk>,
}

impl Rig {
    /// Whether the engine needs the chain spelled out: for an order of the user's own, and for a
    /// desk, whose stereo image only effects in a routed chain keep.
    fn routed(&self) -> bool {
        self.order.is_some() || self.has_desk()
    }

    fn has_desk(&self) -> bool {
        self.desk.is_some() || self.dual.as_ref().is_some_and(|d| d.desk.is_some())
    }
}

/// The desk of a cabinet, or the one that sounds like the older controls of a preset without.
fn desk_of(desk: Option<Desk>, cab: Option<&Cab>, room: Ambience) -> Desk {
    desk.unwrap_or_else(|| {
        let mix = cab.map(|c| c.mix);
        let level = match room.mix {
            0 => Strip::LEVEL.0,
            mix => (20.0 * (mix as f32 * 0.01).log10()).round() as i32,
        };
        Desk {
            mic1: Strip::at(mix.map_or(0, |m| m.a)),
            mic2: Strip {
                invert: mix.is_some_and(|m| m.invert),
                ..Strip::at(mix.map_or(0, |m| m.b))
            },
            room: Strip::at(level),
            room_size: room.size,
            ..Desk::default()
        }
    })
}

/// Mic A (the cabinet itself) and mic B (heard while `Cab` is there).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Mics {
    pub(super) a: MicPos,
    pub(super) b: MicPos,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Room ambience behind the cabinet, in percent.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Ambience {
    mix: i32,
    size: i32,
}

impl Default for Ambience {
    fn default() -> Self {
        Self { mix: 0, size: 40 }
    }
}

/// The second IR of the preset's cabinet and how it is mixed with the first. An empty name:
/// mic B hears the same cabinet as A.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Cab {
    pub(super) ir: String,
    pub(super) mix: CabMix,
}

/// Files a preset asks for: a name inside the library folder, or a full path outside it.
/// Index 0 is the NAM capture, 1 the cabinet IR. An empty slot follows the global choice.
pub(super) type Assets = [Option<String>; 2];

pub(super) fn reference(path: &Path, dir: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldRack {
    version: u32,
    delays: Vec<OldDelay>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldDelay {
    id: u32,
    enabled: bool,
    model: i32,
    ms: i32,
    feedback: i32,
    mix: i32,
}

type Parsed = (Rig, Assets);

fn decode(data: Option<&Value>) -> Option<Parsed> {
    let Some(value) = data else {
        return Some(Default::default());
    };
    let mut assets = Assets::default();
    let mut rig = Rig::default();
    rig.blocks = match value.get("version")?.as_u64()? {
        1 => {
            let old: OldRack = serde_json::from_value(value.clone()).ok()?;
            debug_assert_eq!(old.version, 1);
            old.delays
                .into_iter()
                .map(|d| Block {
                    id: d.id,
                    kind: Kind::Delay,
                    model: d.model,
                    enabled: d.enabled,
                    values: [d.ms, d.feedback, d.mix],
                    pre: false,
                })
                .collect()
        }
        2 => {
            let doc = serde_json::from_value::<Document>(value.clone()).ok()?;
            assets = [doc.nam, doc.ir];
            let mics_ok = |m: Mics| m.a.valid() && m.b.valid();
            if doc.dual.as_ref().is_some_and(|d| {
                !d.settings.valid()
                    || !mics_ok(d.mics)
                    || d.desk.is_some_and(|d| !d.valid())
                    || d.cab.as_ref().is_some_and(|c| !c.mix.valid())
            }) || doc.cab.as_ref().is_some_and(|c| !c.mix.valid())
                || doc.desk.is_some_and(|d| !d.valid())
                || doc.tone_match.as_ref().is_some_and(|t| !t.valid())
                || (doc.mics.is_some_and(|m| !m.a.valid() || !m.b.valid()))
                || (doc
                    .room
                    .is_some_and(|r| !(0..=100).contains(&r.mix) || !(0..=100).contains(&r.size)))
            {
                return None;
            }
            // an order that names a block twice, or one that is not there, is not ours
            let known = |u: Unit| match u {
                Unit::Fx(_) => true,
                Unit::Rack(id) => {
                    doc.blocks.iter().any(|b| b.id == id) || doc.twins.iter().any(|t| t.id == id)
                }
            };
            // copies share the ids of the rack, and only an order can place them
            let lone = |(i, t): (usize, &Twin)| {
                t.id > 0
                    && !doc.blocks.iter().any(|b| b.id == t.id)
                    && !doc.twins[..i].iter().any(|o| o.id == t.id)
                    && (doc.order.as_ref()).is_some_and(|o| o.find(Unit::Rack(t.id)).is_some())
            };
            if doc.twins.len() > TWINS || !doc.twins.iter().enumerate().all(lone) {
                return None;
            }
            if (doc.order.as_ref()).is_some_and(|o| !o.valid() || !o.units().all(|(_, u)| known(u)))
            {
                return None;
            }
            let voicings = 0..haze_dsp::blocks::VOICINGS.len() as i32;
            if doc.voicing.is_some_and(|v| !voicings.contains(&v)) {
                return None;
            }
            rig.voicing = doc.voicing;
            rig.cab = doc.cab;
            rig.mics = doc.mics.unwrap_or_default();
            rig.room = doc.room.unwrap_or_default();
            rig.desk = doc.desk;
            rig.dual = doc.dual;
            rig.tone_match = doc.tone_match;
            rig.order = doc.order;
            rig.hidden = doc.hidden;
            rig.twins = doc.twins;
            doc.blocks
        }
        _ => return None,
    };
    let blocks = &rig.blocks;
    (blocks.len() <= LIMIT
        && blocks
            .iter()
            .enumerate()
            .all(|(i, b)| b.valid() && !blocks[..i].iter().any(|other| other.id == b.id)))
    .then_some((rig, assets))
}

pub(super) struct Editor {
    pub(super) rig: Rig,
    saved: Rig,
    pub(super) assets: Assets,
    saved_assets: Assets,
    unsupported: Option<Value>,
    pub(super) history: History<Rig>,
    rows: Rc<VecModel<RackRow>>,
    pub(super) retry: bool,
    /// Tone Matches that changed the pinned IR: the rig and the pin before and after. A pin is
    /// not part of the rig, and undoing the match has to bring it back.
    pub(super) matched: Vec<[(Rig, Option<String>); 2]>,
    /// what the engine's copies of preset blocks read, by id
    live: Vec<(u32, Arc<Params>)>,
}

impl Editor {
    pub(super) fn open(data: Option<&Value>) -> Self {
        let parsed = decode(data);
        let unsupported = if parsed.is_none() {
            data.cloned()
        } else {
            None
        };
        let (rig, assets) = parsed.unwrap_or_default();
        Self {
            history: History::new(rig.clone()),
            saved: rig.clone(),
            rig,
            saved_assets: assets.clone(),
            assets,
            unsupported,
            rows: Rc::new(VecModel::default()),
            retry: false,
            matched: Vec::new(),
            live: Vec::new(),
        }
    }

    pub(super) fn document(&self) -> Option<Value> {
        if self.unsupported.is_some() {
            return self.unsupported.clone();
        }
        (self.rig != Rig::default() || self.assets != Assets::default()).then(|| {
            let rig = self.rig.clone();
            serde_json::to_value(Document {
                version: 2,
                blocks: rig.blocks,
                voicing: rig.voicing,
                nam: self.assets[0].clone(),
                ir: self.assets[1].clone(),
                cab: rig.cab,
                mics: (rig.mics != Mics::default()).then_some(rig.mics),
                room: (rig.room != Ambience::default()).then_some(rig.room),
                desk: rig.desk,
                dual: rig.dual,
                tone_match: rig.tone_match,
                order: rig.order,
                hidden: rig.hidden,
                twins: rig.twins,
            })
            .unwrap()
        })
    }

    pub(super) fn unsupported(&self) -> bool {
        self.unsupported.is_some()
    }

    pub(super) fn has_dual(&self) -> bool {
        self.rig.dual.is_some()
    }

    /// IR of amp B's cabinet, None for the built-in one.
    pub(super) fn dual_ir(&self) -> Option<&str> {
        self.rig.dual.as_ref()?.ir.as_deref()
    }

    pub(super) fn id_at(&self, index: usize) -> Option<u32> {
        self.rig.blocks.get(index).map(|b| b.id)
    }

    pub(super) fn index_of(&self, id: u32) -> Option<usize> {
        self.rig.blocks.iter().position(|b| b.id == id)
    }

    pub(super) fn full(&self) -> bool {
        self.rig.blocks.len() >= LIMIT
    }

    /// An id no block has.
    pub(super) fn free_id(&self) -> u32 {
        (1..)
            .find(|id| {
                self.rig.blocks.iter().all(|b| b.id != *id)
                    && self.rig.twins.iter().all(|t| t.id != *id)
            })
            .unwrap()
    }

    pub(super) fn twin(&self, id: u32) -> Option<&Twin> {
        self.rig.twins.iter().find(|t| t.id == id)
    }

    pub(super) fn twins_full(&self) -> bool {
        self.rig.twins.len() >= TWINS
    }

    pub(super) fn dirty(&self) -> bool {
        self.rig != self.saved || self.assets != self.saved_assets
    }

    pub(super) fn mark_saved(&mut self) {
        self.saved.clone_from(&self.rig);
        self.saved_assets.clone_from(&self.assets);
        self.history.end_gesture();
    }
}

/// A place in this list is stored in drags: new kinds go to its end.
pub(super) const KINDS: [(Kind, &str); 9] = [
    (Kind::Delay, "Delay"),
    (Kind::Drive, "Drive"),
    (Kind::Compressor, "Compressor"),
    (Kind::Eq, "EQ"),
    (Kind::Modulation, "Modulation"),
    (Kind::Reverb, "Reverb"),
    (Kind::Filter, "Filter"),
    (Kind::Pitch, "Pitch"),
    (Kind::Special, "Utility"),
];

pub(super) fn model_name(b: &Block) -> &'static str {
    let mut models = b.kind.models().iter();
    models.find(|m| m.0 == b.model).unwrap().1
}

pub(super) fn block_look(b: &Block) -> GearLook {
    let family = match b.kind {
        Kind::Drive => Family::Drive,
        Kind::Delay => Family::Delay,
        Kind::Reverb => Family::Reverb,
        _ => Family::Other,
    };
    look(family, model_name(b), 3)
}

/// Gain, dynamics and wah pedals belong in front of the amp.
pub(super) fn starts_pre(kind: Kind) -> bool {
    matches!(kind, Kind::Drive | Kind::Compressor | Kind::Filter)
}

/// What the front of a rack unit says above the name of the model.
fn family_text(b: &Block) -> &'static str {
    match (b.kind, b.model) {
        (Kind::Delay, _) => "DELAY",
        (Kind::Drive, _) => "DRIVE",
        (Kind::Compressor, _) => "COMPRESSOR",
        (Kind::Eq, _) => "EQUALIZER",
        (Kind::Modulation, _) | (Kind::Special, 2..=4) => "MODULATION",
        (Kind::Reverb, _) => "REVERB",
        (Kind::Filter, _) => "FILTER",
        (Kind::Pitch, _) => "PITCH",
        (Kind::Special, 0 | 1) => "DYNAMICS",
        (Kind::Special, 100) => "ENHANCER",
        (Kind::Special, 101) => "REPEATER",
        (Kind::Special, 5 | 102) => "LO-FI",
        (Kind::Special, _) => "IMAGE",
    }
}

fn row(d: Block) -> RackRow {
    let models = d.kind.models();
    let [a, b, c] = std::array::from_fn(|i| {
        let c = d.kind.controls(d.model)[i];
        let v = d.values[i];
        RackControl {
            label: s(c.label),
            unit: s(c.unit),
            minimum: c.min,
            maximum: c.max,
            value: v,
        }
    });
    RackRow {
        label: s(model_name(&d)),
        family: s(family_text(&d)),
        look: block_look(&d),
        enabled: d.enabled,
        pre: d.pre,
        variants: models.len() > 1,
        a,
        b,
        c,
    }
}

impl App {
    /// The engine values of a copy: the app's own mapping, run over its patch. The other of MOD
    /// and FX is off there, because the two slots share settings of the engine.
    pub(super) fn twin_params(&mut self, t: &Twin) -> Arc<Params> {
        let mut patch = twin_patch(t, &self.edit);
        let other = match t.of {
            Fx::Mod => Some(Node::Fx),
            Fx::Fx => Some(Node::Mod),
            _ => None,
        };
        if let Some(sw) = other.and_then(|n| self.panel.node(n).sw) {
            patch.set(sw, 0);
        }
        let edit = std::mem::replace(&mut self.edit, patch);
        let dsp = std::mem::replace(&mut self.dsp, Arc::new(Params::default()));
        self.sync_dsp();
        self.edit = edit;
        std::mem::replace(&mut self.dsp, dsp)
    }

    /// The switch of a copy.
    pub(super) fn twin_switch(&self, of: Fx) -> Option<ParamRef> {
        match of {
            Fx::Eq2 => super::eq2_switch_ref(self.edit.model()),
            _ => self.panel.node(super::pc_chain::node_of(of)).sw,
        }
    }

    /// Bring the values the engine's copies read up to date, in place.
    fn refresh_twins(&mut self) {
        for t in self.rack.rig.twins.clone() {
            let next = self.twin_params(&t);
            if let Some((_, live)) = self.rack.live.iter().find(|l| l.0 == t.id) {
                live.copy_from(&next);
            }
        }
    }

    pub(super) fn send_rack(&mut self) {
        // back from an order of its own the engine needs its fixed one with fresh processors
        let route = self.rack.rig.routed().then(|| self.route());
        if self.engine.is_none() {
            return;
        }
        let copies = self.rack.rig.twins.clone();
        let twins: Vec<haze_dsp::Twin> = copies
            .iter()
            .map(|t| haze_dsp::Twin {
                id: t.id,
                fx: t.of,
                params: self.twin_params(t),
            })
            .collect();
        self.rack.live = twins.iter().map(|t| (t.id, t.params.clone())).collect();
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        let blocks = &self.rack.rig.blocks;
        let rack = if route.is_some() || self.rack_routed {
            Rack::prepare_twinned(e.fs(), blocks, &twins, route.as_ref(), &self.dsp)
        } else {
            Rack::prepare(e.fs(), blocks)
        };
        self.rack.retry = !e.send(Cmd::SetRack(rack));
        if !self.rack.retry {
            self.rack_routed = route.is_some();
            self.rack_route = route;
        }
    }

    /// A desk runs the usual chain spelled out: send it again once an edit of the preset has
    /// moved a block in it.
    pub(super) fn follow_route(&mut self) {
        let rig = &self.rack.rig;
        if self.engine.is_some() && rig.order.is_none() && rig.has_desk() && !self.rack.retry {
            self.rack.retry = self.rack_route.as_ref() != Some(&self.route());
        }
    }

    pub(super) fn open_rack(&mut self, data: Option<&Value>) {
        self.audition_end();
        let had_blocks = !self.rack.rig.blocks.is_empty() || self.rack.retry || self.rack_routed;
        self.rack = Editor::open(data);
        self.cab_solo = 0;
        self.cab_b_solo = 0;
        self.send_room();
        self.dual_mute = [false; 2];
        self.dual_solo = 0;
        self.eq2_kept = false;
        self.ui().set_rack_rows(self.rack.rows.clone().into());
        self.refresh_rack();
        if had_blocks || !self.rack.rig.blocks.is_empty() || self.rack.rig.routed() {
            if self.rack.rig.routed() {
                // built from the values of the new preset, which are not in the engine yet:
                // the next meter frame sends it
                self.rack.retry = self.engine.is_some();
            } else {
                self.send_rack();
            }
        }
        self.apply_assets();
    }

    fn asset_dir(&self, kind: usize) -> PathBuf {
        if kind == 0 {
            crate::irlib::nam_dir(self.lib.root())
        } else {
            crate::irlib::dir(self.lib.root())
        }
    }

    /// Put the preset's pinned files into the engine; a slot it leaves empty goes back to
    /// the global choice if the previous preset had overridden it.
    pub(super) fn apply_assets(&mut self) {
        for kind in 0..2 {
            self.apply_asset(kind);
        }
        // a preset that keeps the same first IR may still differ in the mix
        if self.rack.rig.cab.is_some()
            || self.rack.rig.mics.a != MicPos::default()
            || self.rack.rig.tone_match.is_some()
            || self.rack.rig.desk.is_some()
            || self.cab_blended
            || self.cab_shaped
            || self.desk_live
        {
            self.send_cab();
        }
        self.send_dual(true);
        self.refresh_assets();
    }

    fn apply_asset(&mut self, kind: usize) {
        let pinned = self.rack.assets[kind].clone();
        let was = std::mem::replace(&mut self.from_pin[kind], pinned.is_some());
        if self.engine.is_none() || (pinned.is_none() && !was) {
            return;
        }
        let remember = pinned.is_none();
        let global = [&self.pr.nam, &self.pr.ir][kind];
        let name = pinned.or_else(|| (!global.is_empty()).then(|| global.clone()));
        let path = name.map(|n| self.asset_dir(kind).join(n));
        match path.filter(|p| available(p)) {
            Some(p) if kind == 0 => self.load_nam(&p, remember),
            Some(p) => self.load_file(&p.to_string_lossy(), true, remember),
            None => self.builtin_asset(kind),
        }
    }

    /// Pin `ir` to the preset (None: the global choice again) and play it.
    fn pin_ir(&mut self, ir: Option<String>) {
        if self.rack.assets[1] != ir {
            self.rack.assets[1] = ir;
            self.apply_asset(1);
            self.refresh_assets();
        }
    }

    /// The cabinet Tone Match chose together with its curve, as one undo step.
    pub(super) fn put_match(&mut self, next: Rig, ir: Option<String>) {
        let before = (self.rack.rig.clone(), self.rack.assets[1].clone());
        self.cab_solo = 0;
        if before.1 != ir {
            let pair = [before, (next.clone(), ir.clone())];
            self.rack.matched.push(pair);
        }
        self.put_rig(next, false);
        self.pin_ir(ir);
    }

    /// Which of the two amps reaches the mixer: solo wins over mute.
    fn audible(&self) -> [bool; 2] {
        match self.dual_solo {
            1 => [true, false],
            2 => [false, true],
            _ => [!self.dual_mute[0], !self.dual_mute[1]],
        }
    }

    /// Bring the engine's second branch up to date. `rebuild`: voicing, capture or IR changed.
    /// A capture is loaded on a worker thread; anything older that finishes later is dropped.
    pub(super) fn send_dual(&mut self, rebuild: bool) {
        let audible = self.audible();
        let Some(fs) = self.engine.as_ref().map(|e| e.fs()) else {
            return;
        };
        let Some(dual) = self.rack.rig.dual.clone() else {
            self.dual_gen += 1;
            self.dual_edit = false;
            self.dual_cab = false;
            if self.dual_live || self.dual_next.is_some() {
                self.dual_next = Some(None);
                self.flush_dual();
            }
            return;
        };
        if !rebuild {
            self.dual_edit = true;
            self.flush_dual();
            return;
        }
        self.dual_gen += 1;
        let gen = self.dual_gen;
        let file = |name: &Option<String>, dir: PathBuf| {
            name.as_ref().map(|n| dir.join(n)).filter(|p| available(p))
        };
        let ir = file(&dual.ir, self.asset_dir(1));
        let shape = self.shape_b(&dual, fs);
        let Some(nam) = file(&dual.nam, self.asset_dir(0)) else {
            let b = Branch::shaped(fs, dual.settings, audible, None, ir.as_deref(), &shape);
            self.dual_cab = false;
            return self.put_branch(b);
        };
        let rig = crate::t3k::credit(&nam).map(|c| c.has_cab());
        let _ = std::thread::Builder::new()
            .name("haze-nam".into())
            .spawn(move || {
                let amp = haze_dsp::nam::NamAmp::load_with(&nam, fs, rig);
                let (amp, error) = match amp {
                    Ok(a) => (Some(a), None),
                    Err(e) => (None, Some(e)),
                };
                let b = Branch::shaped(fs, dual.settings, audible, amp, ir.as_deref(), &shape);
                let _ = slint::invoke_from_event_loop(move || {
                    super::with_app(|a| {
                        if a.dual_gen != gen || a.engine.as_ref().is_none_or(|e| e.fs() != fs) {
                            return;
                        }
                        if let Some(e) = error {
                            a.toast(format!("Amp B: {e}"), true);
                        }
                        a.put_branch(b);
                        // mics and knobs may have moved while the capture loaded
                        a.dual_cab = true;
                        if a.heard != super::pc_chain::Heard::Dual {
                            a.send_dual(false);
                        }
                    })
                });
            });
    }

    /// Amp B's cabinet as its mics hear it. A second IR that cannot be read leaves mic B out.
    fn shape_b(&mut self, dual: &Dual, fs: f32) -> CabShape {
        let second = dual.cab.as_ref().and_then(|c| {
            if c.ir.is_empty() {
                return Some((c.mix, None));
            }
            let path = self.cab_path(&c.ir);
            if self
                .cab_b_second
                .as_ref()
                .is_none_or(|b| b.0 != path || b.1 != fs)
            {
                let mut x = haze_dsp::conv::load_wav(&path, fs, Some(8192)).ok()?;
                haze_dsp::conv::level_by_band(&mut x, fs);
                self.cab_b_second = Some((path, fs, x));
            }
            Some((c.mix, self.cab_b_second.as_ref().map(|b| b.2.clone())))
        });
        CabShape {
            mics: [dual.mics.a, dual.mics.b],
            second,
            solo: self.cab_b_solo,
            tone: self.rack.rig.tone_match.clone(),
            desk: self.heard_desk(1),
        }
    }

    fn put_branch(&mut self, b: Branch) {
        self.dual_next = Some(Some(Box::new(b)));
        self.flush_dual();
    }

    /// Deliver the waiting branch, then the mixer settings: in that order, so an edit never
    /// lands on the branch that is about to be replaced. What does not fit stays for later.
    pub(super) fn flush_dual(&mut self) {
        let audible = self.audible();
        // the response of cabinet B, built only when there is room to send it
        let cab = match (&self.engine, self.dual_cab, self.rack.rig.dual.clone()) {
            (Some(e), true, Some(dual)) => {
                let fs = e.fs();
                let shape = self.shape_b(&dual, fs);
                let file = |name: &Option<String>, dir: PathBuf| {
                    name.as_ref().map(|n| dir.join(n)).filter(|p| available(p))
                };
                let ir = file(&dual.ir, self.asset_dir(1));
                let capture = file(&dual.nam, self.asset_dir(0)).is_some();
                Branch::response(fs, &dual.settings, capture, ir.as_deref(), &shape)
            }
            _ => None,
        };
        let desk = self.heard_desk(1);
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        if self.dual_next.is_some() {
            if !e.can_send() {
                return;
            }
            let next = self.dual_next.take().unwrap();
            self.dual_live = next.is_some();
            e.send(Cmd::SetDual(next));
        }
        if self.dual_edit && e.can_send() {
            if let Some(d) = &self.rack.rig.dual {
                e.send(Cmd::EditDual(d.settings, audible));
            }
            self.dual_edit = false;
        }
        if self.dual_cab && self.dual_next.is_none() {
            match cab {
                // a full queue: all of it again with the next frame
                Some((a, b)) => {
                    let second = b.is_some();
                    let sent = e.send(Cmd::SetDualIr(Box::new(a)))
                        && b.is_none_or(|b| e.send(Cmd::SetIrB(1, 0, Box::new(b))))
                        && e.send(Cmd::SetDesk(1, desk, second, self.cab_b_solo));
                    self.dual_cab = !sent;
                }
                None => self.dual_cab = false,
            }
        }
        self.flush_desk();
    }

    /// The desk behind cabinet A (0) or B (1) as the engine should play it: the preset's, or while
    /// the room, the bus or the DI of a preset without one is soloed, one that sounds alike.
    fn heard_desk(&self, which: usize) -> Option<Desk> {
        let rig = &self.rack.rig;
        let (desk, cab, solo) = match (which, &rig.dual) {
            (0, _) => (rig.desk, rig.cab.as_ref(), self.cab_solo),
            (_, Some(d)) => (d.desk, d.cab.as_ref(), self.cab_b_solo),
            _ => return None,
        };
        desk.or_else(|| (solo > 2).then(|| desk_of(None, cab, rig.room)))
    }

    /// Faders, mutes and solo of the desks that changed. What does not fit goes with the next
    /// meter frame.
    pub(super) fn flush_desk(&mut self) {
        for which in 0..2 {
            // a new branch, or new responses, bring their desk along
            if !self.desk_edit[which] || (which == 1 && (self.dual_next.is_some() || self.dual_cab))
            {
                continue;
            }
            let desk = self.heard_desk(which);
            let rig = &self.rack.rig;
            let (second, solo) = match (which, &rig.dual) {
                (0, _) => (rig.cab.is_some(), self.cab_solo),
                (_, d) => (d.as_ref().is_some_and(|d| d.cab.is_some()), self.cab_b_solo),
            };
            let Some(e) = self.engine.as_mut() else {
                self.desk_edit = [false; 2];
                return;
            };
            self.desk_edit[which] = !e.send(Cmd::SetDesk(which, desk, second, solo));
        }
    }

    fn refresh_dual(&self) {
        let dual = self.rack.rig.dual.as_ref();
        let d = dual.cloned().unwrap_or_default();
        let v = d.settings;
        let control = |label, unit, (minimum, maximum): (i32, i32), value| RackControl {
            label: s(label),
            unit: s(unit),
            minimum,
            maximum,
            value,
        };
        let knob = |label, value| control(label, "%", Settings::KNOB, value);
        let pan = |p: i32| match p {
            0 => "C".to_string(),
            p if p < 0 => format!("L {}", -p),
            p => format!("R {p}"),
        };
        let amp = d.nam.clone().unwrap_or_else(|| {
            usize::try_from(v.voicing).map_or_else(
                |_| "Clean DI (no amp)".into(),
                |i| haze_dsp::blocks::VOICINGS[i].to_string(),
            )
        });
        let missing = |name: &Option<String>, kind| {
            name.as_ref()
                .is_some_and(|n| !available(&self.asset_dir(kind).join(n)))
        };
        self.ui().set_dual(DualUi {
            on: dual.is_some(),
            amp: s(amp),
            voice: if d.nam.is_some() { -1 } else { v.voicing },
            amp_missing: missing(&d.nam, 0),
            ir: s(d.ir.as_deref().unwrap_or("built-in cabinet")),
            ir_missing: missing(&d.ir, 1),
            invert: v.invert,
            mute_a: self.dual_mute[0],
            mute_b: self.dual_mute[1],
            solo: self.dual_solo as i32,
            gain: knob("Gain", v.gain),
            bass: knob("Bass", v.bass),
            middle: knob("Middle", v.middle),
            treble: knob("Treble", v.treble),
            volume: knob("Volume", v.volume),
            drive: knob("Drive", v.drive),
            a_level: control("Level", " dB", Settings::LEVEL, v.a_level),
            b_level: control("Level", " dB", Settings::LEVEL, v.b_level),
            a_pan: control("Pan", "", Settings::PAN, v.a_pan),
            b_pan: control("Pan", "", Settings::PAN, v.b_pan),
            a_pan_text: s(pan(v.a_pan)),
            b_pan_text: s(pan(v.b_pan)),
            delay: control("B delay", "", Settings::DELAY, v.delay),
            delay_text: s(format!("{:.2} ms", v.delay as f32 / 100.0)),
        });
    }

    /// The mixer of a split chain, on the stage.
    pub(super) fn refresh_split(&self) {
        let n = match self.stage {
            Stage::Mix(n) => n,
            _ => 0,
        };
        let split = self.split(n);
        let mix = split.map(|s| s.mix).unwrap_or_default();
        let pan = |v: i32| match v {
            0 => "C".to_string(),
            v if v < 0 => format!("L {}", -v),
            v => format!("R {v}"),
        };
        let control = |label, unit, (minimum, maximum): (i32, i32), value| RackControl {
            label: s(label),
            unit: s(unit),
            minimum,
            maximum,
            value,
        };
        self.ui().set_split(SplitUi {
            on: split.is_some(),
            before: split.is_some_and(|s| !s.at.seg().stereo()),
            note: s(match split.map(|s| s.at) {
                Some(Host::Pre) => "In front of the amps the line is mono: the paths are summed, without panorama.",
                Some(Host::A1 | Host::B1) => "In front of this amp the line is mono: the paths are summed, without panorama.",
                Some(Host::Loop | Host::LoopB) => "Between amp and cabinet the line is mono: the paths are summed, without panorama.",
                Some(Host::A2 | Host::B2) => "Behind this cabinet the paths are mixed in stereo.",
                _ => "Behind the amps the paths are mixed in stereo.",
            }),
            a_level: control("Level", " dB", PathMix::LEVEL, mix.a_level),
            b_level: control("Level", " dB", PathMix::LEVEL, mix.b_level),
            a_pan: control("Pan", "", PathMix::PAN, mix.a_pan),
            b_pan: control("Pan", "", PathMix::PAN, mix.b_pan),
            a_pan_text: s(pan(mix.a_pan)),
            b_pan_text: s(pan(mix.b_pan)),
        });
    }

    /// A knob of the split's mixer, or its removal.
    pub(super) fn split_action(&mut self, op: &str, value: i32) {
        if self.hw || self.sel.is_none() || self.rack.unsupported() {
            return;
        }
        // the split on the stage, else the first one
        let n = match self.stage {
            Stage::Mix(n) => n,
            _ => 0,
        };
        if op == "remove" {
            return self.remove_split(n);
        }
        let mut next = self.rack.rig.clone();
        let Some(order) = next.order.as_mut() else {
            return;
        };
        let mut forks = order.forks();
        let Some(split) = forks.get_mut(n as usize) else {
            return;
        };
        let level = |v: i32| v.clamp(PathMix::LEVEL.0, PathMix::LEVEL.1);
        let pan = |v: i32| v.clamp(PathMix::PAN.0, PathMix::PAN.1);
        match op {
            "a-level" => split.mix.a_level = level(value),
            "b-level" => split.mix.b_level = level(value),
            "a-pan" => split.mix.a_pan = pan(value),
            "b-pan" => split.mix.b_pan = pan(value),
            _ => return,
        }
        order.set_forks(forks);
        self.put_rig(next, true);
    }

    /// Fill the gear browser. Called when it opens, so newly imported files show up.
    fn refresh_gear(&self) {
        self.refresh_gear_effects();
        let ui = self.ui();
        // the same order `dual_action` "pick" counts in
        let clean = "Clean DI (no amp)";
        let mut names = vec![(clean.to_string(), clean.to_string())];
        names.extend(haze_dsp::blocks::VOICINGS.map(|v| (v.to_string(), v.to_string())));
        names.extend(
            self.captures()
                .into_iter()
                .map(|c| (crate::irlib::label(Path::new(&c)), c)),
        );
        let amps: Vec<GearAsset> = names
            .iter()
            .enumerate()
            .map(|(i, (name, key))| GearAsset {
                about: s(i
                    .checked_sub(1)
                    .and_then(|v| haze_dsp::amps::AMPS.get(v))
                    .map_or(String::new(), |a| {
                        // the name often tells the kind
                        let kind = format!("{:?}", a.kind);
                        if a.name.contains(&kind) {
                            a.about.into()
                        } else {
                            format!("{kind}: {}", a.about)
                        }
                    })),
                ..self.gear_asset("amp", i, name, key)
            })
            .collect();
        ui.set_gear_amps(Rc::new(VecModel::from(amps)).into());
        let dir = self.asset_dir(1);
        let cabs: Vec<GearAsset> = crate::irlib::cabs(self.lib.root())
            .iter()
            .enumerate()
            .map(|(i, p)| self.gear_asset("cab", i, &crate::irlib::label(p), &reference(p, &dir)))
            .collect();
        ui.set_gear_cabs(Rc::new(VecModel::from(cabs)).into());
        let named = |all: Vec<(&str, &str)>| -> slint::ModelRc<GearAsset> {
            let row = |(i, (name, about)): (usize, (&str, &str))| GearAsset {
                name: s(name),
                key: s(about),
                index: i as i32,
                ..Default::default()
            };
            Rc::new(VecModel::from_iter(all.into_iter().enumerate().map(row))).into()
        };
        ui.set_gear_mics(named(MICS.iter().map(|m| (m.name, m.about)).collect()));
        ui.set_gear_speakers(named(SPEAKERS.iter().map(|m| (m.name, m.about)).collect()));
        ui.set_gear_rooms(named(ROOMS.iter().map(|m| (m.name, m.about)).collect()));
        self.find_assets();
    }

    pub(super) fn captures(&self) -> Vec<String> {
        let dir = self.asset_dir(0);
        crate::irlib::files(&dir, "nam")
            .iter()
            .map(|p| reference(p, &dir))
            .collect()
    }

    /// Controls of the second amp.
    pub(super) fn dual_action(&mut self, op: &str, value: i32) {
        self.audition_end();
        if self.hw || self.sel.is_none() || self.rack.unsupported.is_some() {
            return;
        }
        let mut dual = self.rack.rig.dual.clone();
        match (op, dual.as_mut()) {
            ("add", None) => {
                dual = Some(Dual::default());
            }
            ("remove", Some(_)) => {
                dual = None;
            }
            // a given voice, adding the second amp if there is none
            ("pick", _) => {
                let captures = self.captures();
                let modelled = haze_dsp::blocks::VOICINGS.len() as i32 + 1;
                if !(0..modelled + captures.len() as i32).contains(&value) {
                    return;
                }
                let d = dual.get_or_insert_with(Dual::default);
                if value < modelled {
                    d.nam = None;
                    d.settings.voicing = value - 1;
                } else {
                    d.nam = Some(captures[(value - modelled) as usize].clone());
                }
            }
            // mute and solo are for listening, not part of the preset
            ("mute", Some(_)) if (0..2).contains(&value) => {
                self.dual_mute[value as usize] = !self.dual_mute[value as usize];
            }
            ("solo", Some(_)) => {
                self.dual_solo = if self.dual_solo == value as u8 {
                    0
                } else {
                    value.clamp(0, 2) as u8
                };
            }
            ("invert", Some(d)) => d.settings.invert = !d.settings.invert,
            ("amp", Some(d)) => {
                // clean DI, the modelled voicings, then the captures of the library
                let captures = self.captures();
                let modelled = haze_dsp::blocks::VOICINGS.len() as i32 + 1;
                let at = match &d.nam {
                    Some(n) => captures
                        .iter()
                        .position(|c| c == n)
                        .map_or(0, |i| modelled + i as i32),
                    None => d.settings.voicing + 1,
                };
                let next = (at + value.signum()).rem_euclid(modelled + captures.len() as i32);
                if next < modelled {
                    d.nam = None;
                    d.settings.voicing = next - 1;
                } else {
                    d.nam = Some(captures[(next - modelled) as usize].clone());
                }
            }
            ("ir", Some(d)) => {
                let dir = self.asset_dir(1);
                let irs: Vec<String> = crate::irlib::cabs(self.lib.root())
                    .iter()
                    .map(|p| reference(p, &dir))
                    .collect();
                let at = match &d.ir {
                    Some(n) => irs.iter().position(|c| c == n).map_or(0, |i| i as i32 + 1),
                    None => 0,
                };
                let next = (at + value.signum()).rem_euclid(irs.len() as i32 + 1);
                d.ir = (next > 0).then(|| irs[next as usize - 1].clone());
            }
            // the built-in cabinet, then a given file of the library
            ("ir-pick", Some(d)) => {
                let library = crate::irlib::cabs(self.lib.root());
                d.ir = match value {
                    0 => None,
                    n => match usize::try_from(n - 1).ok().and_then(|i| library.get(i)) {
                        Some(p) => Some(reference(p, &self.asset_dir(1))),
                        None => return,
                    },
                };
                self.stage = Stage::CabB;
            }
            (_, Some(d)) => {
                let v = &mut d.settings;
                let (slot, range) = match op {
                    "gain" => (&mut v.gain, Settings::KNOB),
                    "bass" => (&mut v.bass, Settings::KNOB),
                    "middle" => (&mut v.middle, Settings::KNOB),
                    "treble" => (&mut v.treble, Settings::KNOB),
                    "volume" => (&mut v.volume, Settings::KNOB),
                    "drive" => (&mut v.drive, Settings::KNOB),
                    "a-level" => (&mut v.a_level, Settings::LEVEL),
                    "b-level" => (&mut v.b_level, Settings::LEVEL),
                    "a-pan" => (&mut v.a_pan, Settings::PAN),
                    "b-pan" => (&mut v.b_pan, Settings::PAN),
                    "delay" => (&mut v.delay, Settings::DELAY),
                    _ => return,
                };
                *slot = value.clamp(range.0, range.1);
            }
            _ => return,
        }
        if self.rack.rig.dual.is_none() || op == "pick" {
            self.stage = Stage::AmpB;
        }
        let listening = matches!(op, "mute" | "solo");
        let step = matches!(
            op,
            "add" | "remove" | "pick" | "amp" | "ir" | "ir-pick" | "invert"
        );
        let next = Rig {
            dual,
            ..self.rack.rig.clone()
        };
        self.put_rig(next, !step);
        if listening {
            self.send_dual(false);
            self.refresh_dual();
            self.refresh_rack();
        }
    }

    fn cab_path(&self, name: &str) -> PathBuf {
        self.asset_dir(1).join(name)
    }

    /// Put the cabinet as its mics hear it into the engine: the user IR (slot 3) and, once a
    /// mic has moved or a second one is there, the built-in slots too. Everything is folded
    /// into one response per slot here, off the audio thread. A full queue sets `cab_retry`.
    pub(super) fn send_cab(&mut self) {
        self.cab_retry = false;
        let Some(fs) = self.engine.as_ref().map(|e| e.fs()) else {
            return;
        };
        let shape = self.shape_a(fs);
        let response = |a: &[f32], name: &str| {
            let (a, b) = shape.pair(a, fs);
            let b = b.map(|b| haze_dsp::conv::IrSpectrum::new(&b, name));
            (haze_dsp::conv::IrSpectrum::new(&a, name), b)
        };
        let mut specs = Vec::new();
        if let Some((name, a)) = self.cab_a.as_ref() {
            specs.push((haze_dsp::conv::USER_SLOT, response(a, name)));
        }
        let shaped = shape.shaped();
        if shaped || self.cab_shaped {
            if self.cab_stock.as_ref().is_none_or(|c| c.0 != fs) {
                let stock = std::array::from_fn(|k| haze_dsp::conv::builtin_cab(k, fs));
                self.cab_stock = Some((fs, stock));
            }
            for (k, a) in self.cab_stock.iter().flat_map(|c| c.1.iter().enumerate()) {
                let slot = haze_dsp::conv::CAB_SLOTS[k];
                specs.push((slot, response(a, haze_dsp::conv::CABS[k])));
            }
        }
        let desk = (shape.desk.is_some() || self.desk_live).then(|| {
            let second = shape.second.is_some();
            Cmd::SetDesk(0, shape.desk, second, self.cab_solo)
        });
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        for (slot, (a, b)) in specs {
            if !e.send(Cmd::SetIr(slot, Box::new(a)))
                || b.is_some_and(|b| !e.send(Cmd::SetIrB(0, slot, Box::new(b))))
            {
                self.cab_retry = true;
                return;
            }
        }
        if desk.is_some_and(|d| !e.send(d)) {
            self.cab_retry = true;
            return;
        }
        self.desk_edit[0] = false;
        self.desk_live = shape.desk.is_some();
        self.cab_blended = shaped && self.cab_a.is_some();
        self.cab_shaped = shaped;
    }

    /// The preset's cabinet as its mics hear it: mic B with its own file, or (no name) with
    /// whatever A hears. A file that cannot be read leaves mic B out.
    fn shape_a(&mut self, fs: f32) -> CabShape {
        let second = self.rack.rig.cab.clone().and_then(|c| {
            if c.ir.is_empty() {
                return Some((c.mix, None));
            }
            let path = self.cab_path(&c.ir);
            if self.cab_b.as_ref().is_none_or(|b| b.0 != path) {
                let mut x = haze_dsp::conv::load_wav(&path, fs, Some(8192)).ok()?;
                haze_dsp::conv::level_by_band(&mut x, fs);
                self.cab_b = Some((path, x));
            }
            Some((c.mix, self.cab_b.as_ref().map(|b| b.1.clone())))
        });
        let mics = self.rack.rig.mics;
        CabShape {
            mics: [mics.a, mics.b],
            second,
            solo: self.cab_solo,
            tone: self.rack.rig.tone_match.clone(),
            desk: self.heard_desk(0),
        }
    }

    /// The room of the preset into the engine's parameters.
    fn send_room(&self) {
        let room = self.rack.rig.room;
        self.dsp.set(P::RoomMix, room.mix as f32 * 0.01);
        self.dsp.set(P::RoomSize, room.size as f32 * 0.01);
    }

    fn refresh_cab(&self) {
        self.refresh_tone_match();
        let ui = self.ui();
        // with the engine stopped nothing is loaded: the one that would be
        let pinned = (self.rack.assets[1].as_ref())
            .filter(|_| self.engine.is_none())
            .map(|n| self.asset_dir(1).join(n))
            .filter(|p| available(p));
        let a_name = (self.current_asset[1].as_ref().or(pinned.as_ref()))
            .map_or_else(String::new, |p| crate::irlib::label(p));
        let rig = &self.rack.rig;
        let cab = rig.cab.as_ref();
        ui.set_cab_mix(self.cab_ui(rig.desk, cab, rig.mics, self.cab_solo, a_name));
        let dual = rig.dual.clone().unwrap_or_default();
        let a_name = dual
            .ir
            .as_deref()
            .map_or_else(String::new, |n| crate::irlib::label(Path::new(n)));
        let cab = dual.cab.as_ref();
        ui.set_cab_b_mix(self.cab_ui(dual.desk, cab, dual.mics, self.cab_b_solo, a_name));
    }

    /// What the stage shows of one cabinet: the preset's or the one of amp B.
    fn cab_ui(
        &self,
        desk: Option<Desk>,
        cab: Option<&Cab>,
        mics: Mics,
        solo: u8,
        a_name: String,
    ) -> CabUi {
        let mix = cab.map_or_else(CabMix::default, |c| c.mix);
        let own = desk.is_some();
        let desk = desk_of(desk, cab, self.rack.rig.room);
        let [s1, s2, s3, s4, s5] = std::array::from_fn(|i| {
            let strip = desk.strips()[i];
            // the room has a width where the others have a balance
            let (what, range, at) = if i == 2 {
                ("Width", (0, 100), desk.room_width)
            } else {
                ("Pan", Strip::PAN, strip.pan)
            };
            StripUi {
                name: s(["MIC 1", "MIC 2", "ROOM", "BUS", "DI"][i]),
                there: i != 1 || cab.is_some(),
                level: strip.level,
                level_text: s(match strip.level {
                    v if v <= Strip::LEVEL.0 => "off".to_string(),
                    v => format!("{v:+} dB"),
                }),
                pan_text: s(match at {
                    v if i == 2 => format!("{v} %"),
                    0 => "C".to_string(),
                    v if v < 0 => format!("L {}", -v),
                    v => format!("R {v}"),
                }),
                pan: RackControl {
                    label: s(what),
                    unit: s(""),
                    minimum: range.0,
                    maximum: range.1,
                    value: at,
                },
                mute: strip.mute,
                invert: strip.invert,
                solo: solo as usize == i + 1,
            }
        });
        let control = |label, unit, (minimum, maximum): (i32, i32), value| RackControl {
            label: s(label),
            unit: s(unit),
            minimum,
            maximum,
            value,
        };
        CabUi {
            desk: own,
            on: cab.is_some(),
            a_name: s(a_name),
            name: s(cab.map_or("", |c| c.ir.as_str())),
            missing: cab.is_some_and(|c| !c.ir.is_empty() && !available(&self.cab_path(&c.ir))),
            solo: solo as i32,
            s1,
            s2,
            s3,
            s4,
            s5,
            a_mic: s(MICS[mics.a.model as usize].name),
            b_mic: s(MICS[mics.b.model as usize].name),
            a_mic_at: mics.a.model,
            b_mic_at: mics.b.model,
            a_speaker: s(SPEAKERS[mics.a.speaker as usize].name),
            b_speaker: s(SPEAKERS[mics.b.speaker as usize].name),
            speaker_at: mics.a.speaker,
            a_cone: mics.a.cone,
            b_cone: mics.b.cone,
            a_angle: control("A angle", "°", MicPos::ANGLE, mics.a.angle),
            b_angle: control("B angle", "°", MicPos::ANGLE, mics.b.angle),
            room_kind: s(ROOMS[desk.room_kind as usize].name),
            room_kind_at: desk.room_kind,
            delay: control("B delay", "", CabMix::DELAY, mix.delay),
            delay_text: s(format!("{:.2} ms", mix.delay as f32 / 100.0)),
            hp: control("Low cut", " Hz", CabMix::HP, mix.hp),
            lp: control("High cut", " Hz", CabMix::LP, mix.lp),
            a_pos: control("A position", " %", MicPos::POS, mics.a.pos),
            a_dist: control("A distance", " cm", MicPos::DIST, mics.a.dist),
            b_pos: control("B position", " %", MicPos::POS, mics.b.pos),
            b_dist: control("B distance", " cm", MicPos::DIST, mics.b.dist),
            room_size: control("Room size", " %", (0, 100), desk.room_size),
        }
    }

    /// Controls of the two-IR cabinet.
    pub(super) fn cab_action(&mut self, op: &str, value: i32) {
        self.audition_end();
        if self.hw || self.sel.is_none() || self.rack.unsupported.is_some() {
            return;
        }
        // "2:op" is the same control of amp B's cabinet
        let (second, op) = match op.strip_prefix("2:") {
            Some(op) => (true, op),
            None => (false, op),
        };
        let dual = self.rack.rig.dual.clone();
        if second && dual.is_none() {
            return;
        }
        let here = if second { Stage::CabB } else { Stage::CabA };
        if self.desk_action(second, op, value) {
            // picked in the gear browser: show where it went
            if op == "room-kind" && self.stage != here {
                self.stage = here;
                self.refresh_chain();
            }
            return;
        }
        let library = crate::irlib::cabs(self.lib.root());
        let dir = self.asset_dir(1);
        let (mut cab, mut mics) = match &dual {
            Some(d) if second => (d.cab.clone(), d.mics),
            _ => (self.rack.rig.cab.clone(), self.rack.rig.mics),
        };
        let mut solo = if second {
            self.cab_b_solo
        } else {
            self.cab_solo
        };
        // the rig with these mics on the cabinet in hand
        let with = |rig: &Rig, cab: Option<Cab>, mics: Mics| {
            let mut next = rig.clone();
            match next.dual.as_mut().filter(|_| second) {
                Some(d) => (d.cab, d.mics) = (cab, mics),
                None => (next.cab, next.mics) = (cab, mics),
            }
            next
        };
        // which microphone it is, the speaker in front of it, and which of the speakers
        let choice = op.split_once('-').and_then(|(which, what)| {
            let m = match which {
                "a" => &mut mics.a,
                "b" => &mut mics.b,
                _ => return None,
            };
            let what = what
                .strip_suffix("-step")
                .map_or((what, false), |w| (w, true));
            Some(match what {
                ("mic", step) => (&mut m.model, MICS.len(), step),
                ("speaker", step) => (&mut m.speaker, SPEAKERS.len(), step),
                ("cone", step) => (&mut m.cone, CONES_COUNT, step),
                _ => return None,
            })
        });
        if let Some((slot, n, step)) = choice {
            let n = n as i32;
            *slot = match step {
                true => (*slot + value.signum()).rem_euclid(n),
                false if (0..n).contains(&value) => value,
                false => return,
            };
            // mics in front of one cabinet see the same speakers; picking a microphone for the
            // second stand puts one there
            if op.starts_with("b-") && cab.is_none() {
                cab = Some(Cab {
                    ir: String::new(),
                    mix: CabMix::default(),
                });
            }
            if op.starts_with("a-speaker") && cab.as_ref().is_some_and(|c| c.ir.is_empty()) {
                mics.b.speaker = mics.a.speaker;
            }
            self.stage = here;
            let next = with(&self.rack.rig, cab, mics);
            return self.put_rig(next, false);
        }
        // where the mics stand: there with or without mic B
        let knob = match op {
            "a-pos" => Some((&mut mics.a.pos, MicPos::POS)),
            "a-dist" => Some((&mut mics.a.dist, MicPos::DIST)),
            "b-pos" => Some((&mut mics.b.pos, MicPos::POS)),
            "b-dist" => Some((&mut mics.b.dist, MicPos::DIST)),
            "a-angle" => Some((&mut mics.a.angle, MicPos::ANGLE)),
            "b-angle" => Some((&mut mics.b.angle, MicPos::ANGLE)),
            _ => None,
        };
        if let Some((slot, range)) = knob {
            *slot = value.clamp(range.0, range.1);
            let next = with(&self.rack.rig, cab, mics);
            return self.put_rig(next, true);
        }
        match (op, cab.as_mut()) {
            ("add", None) => {
                // no library: mic B hears the same cabinet as A
                cab = Some(Cab {
                    ir: (library.first())
                        .filter(|p| p.is_file())
                        .map_or_else(String::new, |p| reference(p, &dir)),
                    mix: CabMix::default(),
                });
                solo = 0;
            }
            // a given library file as the second IR
            ("pick", c) => {
                let Some(file) = usize::try_from(value).ok().and_then(|i| library.get(i)) else {
                    return;
                };
                let ir = reference(file, &dir);
                match c {
                    Some(c) => c.ir = ir,
                    None => {
                        cab = Some(Cab {
                            ir,
                            mix: CabMix::default(),
                        });
                        solo = 0;
                    }
                }
            }
            ("remove", Some(_)) => {
                cab = None;
                mics.b = MicPos::default();
                solo = 0;
            }
            ("step", Some(c)) if !library.is_empty() => {
                // round the library, with "same cabinet as A" before its first file
                let at = library.iter().position(|p| reference(p, &dir) == c.ir);
                let n = library.len() as i32 + 1;
                let now = at.map_or(if c.ir.is_empty() { 0 } else { 1 }, |i| i as i32 + 1);
                let i = (now + value.signum()).rem_euclid(n) as usize;
                c.ir = match i.checked_sub(1) {
                    Some(i) => reference(&library[i], &dir),
                    None => String::new(),
                };
            }
            (_, Some(c)) => {
                let (slot, range) = match op {
                    "delay" => (&mut c.mix.delay, CabMix::DELAY),
                    "hp" => (&mut c.mix.hp, CabMix::HP),
                    "lp" => (&mut c.mix.lp, CabMix::LP),
                    _ => return,
                };
                *slot = value.clamp(range.0, range.1);
            }
            _ => return,
        }
        let had = match &dual {
            Some(d) if second => d.cab.is_some(),
            _ => self.rack.rig.cab.is_some(),
        };
        if !had || op == "pick" {
            self.stage = here;
        }
        if second {
            self.cab_b_solo = solo;
        } else {
            self.cab_solo = solo;
        }
        let step = matches!(op, "add" | "pick" | "remove" | "step");
        let next = with(&self.rack.rig, cab, mics);
        self.put_rig(next, !step);
    }

    /// The mixer behind a cabinet. The first touch of a fader gives the preset a desk that sounds
    /// like it did; its older room is in there from then on. False: `op` is none of the mixer's.
    fn desk_action(&mut self, second: bool, op: &str, value: i32) -> bool {
        let rig = &self.rack.rig;
        let (had, cab, solo) = match &rig.dual {
            Some(d) if second => (d.desk, d.cab.as_ref(), self.cab_b_solo),
            _ => (rig.desk, rig.cab.as_ref(), self.cab_solo),
        };
        // solo is for listening, not part of the preset
        if op == "solo" {
            let next = value.clamp(0, 5) as u8;
            let next = if next == solo || (next == 2 && cab.is_none()) {
                0
            } else {
                next
            };
            let slot = if second {
                &mut self.cab_b_solo
            } else {
                &mut self.cab_solo
            };
            *slot = next;
            match (had, second) {
                (Some(_), _) => {
                    self.desk_edit[second as usize] = true;
                    self.flush_desk();
                }
                // without a desk the solo is in the responses
                (None, true) => {
                    self.dual_cab = true;
                    self.flush_dual();
                }
                (None, false) => self.send_cab(),
            }
            self.refresh_cab();
            self.refresh_rack();
            return true;
        }
        if op == "desk-reset" {
            let mut next = rig.clone();
            match next.dual.as_mut().filter(|_| second) {
                Some(d) => d.desk = None,
                None => next.desk = None,
            }
            if had.is_some() {
                self.put_rig(next, false);
            }
            return true;
        }
        let mut desk = desk_of(had, cab, rig.room);
        let continuous = match op.split_once('-') {
            Some(("room", what)) => {
                let kinds = ROOMS.len() as i32;
                match what {
                    "size" => desk.room_size = value.clamp(0, 100),
                    "width" => desk.room_width = value.clamp(0, 100),
                    "step" => {
                        desk.room_kind = (desk.room_kind + value.signum()).rem_euclid(kinds);
                    }
                    "kind" if (0..kinds).contains(&value) => desk.room_kind = value,
                    _ => return true,
                }
                // a room nobody hears is no choice: picking one opens its fader
                if matches!(what, "kind" | "step") && desk.room.level <= Strip::LEVEL.0 {
                    desk.room.level = -15;
                }
                !matches!(what, "kind" | "step")
            }
            Some((strip, what)) => {
                let i = strip
                    .strip_prefix('s')
                    .and_then(|n| n.parse::<usize>().ok());
                let Some(strip) = i.and_then(|i| desk.strip_mut(i.checked_sub(1)?)) else {
                    return false;
                };
                match what {
                    "level" => strip.level = value.clamp(Strip::LEVEL.0, Strip::LEVEL.1),
                    "pan" => strip.pan = value.clamp(Strip::PAN.0, Strip::PAN.1),
                    "mute" => strip.mute = !strip.mute,
                    "invert" => strip.invert = !strip.invert,
                    _ => return true,
                }
                matches!(what, "level" | "pan")
            }
            None => return false,
        };
        if desk == desk_of(had, cab, rig.room) {
            return true;
        }
        let mut next = rig.clone();
        // the older room is one for both cabinets: each desk takes it over
        if next.room.mix > 0 {
            next.desk = Some(desk_of(next.desk, next.cab.as_ref(), next.room));
            if let Some(d) = &mut next.dual {
                d.desk = Some(desk_of(d.desk, d.cab.as_ref(), next.room));
            }
        }
        next.room = Ambience::default();
        match next.dual.as_mut().filter(|_| second) {
            Some(d) => d.desk = Some(desk),
            None => next.desk = Some(desk),
        }
        self.put_rig(next, continuous);
        true
    }

    /// Modelled amp or built-in cab, without forgetting the global choice.
    pub(super) fn builtin_asset(&mut self, kind: usize) {
        self.current_asset[kind] = None;
        if kind == 0 {
            self.nam_gen += 1;
            self.nam_on = false;
        } else {
            self.cab_a = None;
            self.cab_blended = false;
            self.user_ir = false;
            self.ui().set_ir_name(s("built-in (per amp)"));
        }
        self.sync_dsp();
    }

    pub(super) fn refresh_assets(&mut self) {
        let rows: Vec<AssetRow> = (0..2)
            .map(|kind| {
                let pinned = self.rack.assets[kind].as_ref();
                let missing = pinned.is_some_and(|n| !available(&self.asset_dir(kind).join(n)));
                AssetRow {
                    title: s(["Amp capture (NAM)", "Cabinet IR"][kind]),
                    name: s(pinned.map_or("follows the global choice", String::as_str)),
                    pinned: pinned.is_some(),
                    missing,
                    can_pin: self.current_asset[kind].is_some(),
                }
            })
            .collect();
        self.ui()
            .set_rack_assets(Rc::new(VecModel::from(rows)).into());
        self.refresh_cab();
        self.refresh_dual();
        self.refresh_chain();
    }

    pub(super) fn asset_action(&mut self, op: &str, kind: i32, path: &str) {
        let kind = kind as usize;
        if self.hw || self.sel.is_none() || self.rack.unsupported.is_some() || kind > 1 {
            return;
        }
        let next = match op {
            "pin" => match &self.current_asset[kind] {
                Some(p) => Some(reference(p, &self.asset_dir(kind))),
                None => return,
            },
            "unpin" => None,
            "locate" => {
                let p = Path::new(path.trim().trim_matches(|c| c == '\'' || c == '"'));
                let ext = ["nam", "wav"][kind];
                let fits = p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
                if !fits || !p.is_file() {
                    return self.toast(format!("Choose an existing .{ext} file"), true);
                }
                let Ok(p) = p.canonicalize() else { return };
                Some(reference(&p, &self.asset_dir(kind)))
            }
            _ => return,
        };
        self.rack.assets[kind] = next;
        // pinning what already plays needs no reload
        if op == "pin" {
            self.from_pin[kind] = true;
            if kind == 0 {
                // a capture still loading would replace the one just pinned
                self.nam_gen += 1;
            }
            self.refresh_assets();
        } else {
            self.apply_assets();
        }
        self.refresh_rack();
    }

    pub(super) fn refresh_rack(&mut self) {
        let ui = self.ui();
        let r = &self.rack;
        ui.set_rack_unsupported(r.unsupported.is_some());
        ui.set_ed_dirty(self.edit != self.saved || r.dirty());
        self.refresh_history();
        let blocks = &r.rig.blocks;
        if r.rows.row_count() != blocks.len() {
            r.rows
                .set_vec(blocks.iter().copied().map(row).collect::<Vec<_>>());
        } else {
            for (i, d) in blocks.iter().enumerate() {
                r.rows.set_row_data(i, row(*d));
            }
        }
        self.refresh_chain();
    }

    /// Make `next` the PC side of the preset, as one undo step (`continuous`: part of the knob
    /// sweep that is going on).
    pub(super) fn put_rig(&mut self, next: Rig, continuous: bool) {
        if next == self.rack.rig {
            return;
        }
        self.audition_end();
        let stamp = self.stamp();
        let r = &mut self.rack;
        if !continuous {
            r.history.end_gesture();
        }
        let old = std::mem::replace(&mut r.rig, next);
        r.history.commit(&r.rig, std::time::Instant::now(), stamp);
        if !continuous {
            r.history.end_gesture();
        }
        // the patch keeps a history of its own: a sweep over there ends here
        self.hist.drop_redo();
        self.hist.end_gesture();
        self.apply_rig(&old);
    }

    /// Amp A for the PC alone, None: the one the preset's KATANA type maps to.
    pub(super) fn put_voicing(&mut self, voicing: Option<i32>) {
        let next = Rig {
            voicing,
            ..self.rack.rig.clone()
        };
        self.put_rig(next, false);
    }

    /// Undo or redo the step of the rig that is next.
    pub(super) fn rig_step(&mut self, redo: bool) {
        let r = &mut self.rack;
        let next = if redo {
            r.history.redo(&r.rig)
        } else {
            r.history.undo(&r.rig)
        };
        if let Some(next) = next {
            let old = std::mem::replace(&mut r.rig, next);
            let [from, to] = if redo { [0, 1] } else { [1, 0] };
            let pin = (r.matched.iter())
                .find(|m| m[from].0 == old && m[to].0 == r.rig && m[from].1 == r.assets[1])
                .map(|m| m[to].1.clone());
            self.apply_rig(&old);
            if let Some(pin) = pin {
                self.pin_ir(pin);
            }
        }
    }

    /// Bring engine and UI from `old` to the rig of the preset, touching only what differs.
    fn apply_rig(&mut self, old: &Rig) {
        let now = &self.rack.rig;
        let shape = |r: &Rig| -> Vec<Block> {
            let plain = |b: &Block| Block {
                enabled: true,
                values: [0; 3],
                ..*b
            };
            r.blocks.iter().map(plain).collect()
        };
        let edited: Vec<Block> = (now.blocks.iter())
            .filter(|b| !old.blocks.contains(b))
            .copied()
            .collect();
        let split = now.dual.is_some() != old.dual.is_some() && now.routed();
        let rebuild = match (&now.dual, &old.dual) {
            (Some(a), Some(b)) => {
                a.nam != b.nam || a.ir != b.ir || a.settings.voicing != b.settings.voicing
            }
            (a, b) => a.is_some() != b.is_some(),
        };
        // the curve of Tone Match lies on both cabinets
        let tone = now.tone_match != old.tone_match;
        let (cab, dual) = (
            now.cab != old.cab
                || now.mics != old.mics
                || now.desk.is_some() != old.desk.is_some()
                || tone,
            now.dual != old.dual || (tone && now.dual.is_some()),
        );
        let cab_b = match (&now.dual, &old.dual) {
            (Some(a), Some(b)) => {
                a.cab != b.cab || a.mics != b.mics || a.desk.is_some() != b.desk.is_some() || tone
            }
            _ => false,
        };
        let room = now.room != old.room;
        // the faders of a desk go to the engine as they are: no new response
        let desk = now.desk != old.desk && !cab;
        let desk_b = |r: &Rig| r.dual.as_ref().and_then(|d| d.desk);
        self.desk_edit[0] |= desk;
        self.desk_edit[1] |= desk_b(now) != desk_b(old) && !cab_b;
        let voicing = now.voicing != old.voicing;
        // a sweep of a split's mixer goes to the engine as it is: no rebuild
        let mix = match (&now.order, &old.order) {
            (Some(a), Some(b)) if a != b => {
                let (new, was) = (a.forks(), b.forks());
                let mut same = a.clone();
                let back = new.iter().zip(&was).map(|(n, w)| haze_dsp::Fork {
                    mix: w.mix,
                    ..n.clone()
                });
                same.set_forks(back.collect());
                let changed = new.iter().zip(&was).map(|(n, _)| n.mix).enumerate();
                let changed = changed.filter(|(i, m)| was[*i].mix != *m);
                if new.len() == was.len() && same == *b {
                    changed.collect()
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        let order = now.order != old.order && mix.is_empty();
        let routed = now.routed() != old.routed();
        let ids = |r: &Rig| r.twins.iter().map(|t| (t.id, t.of)).collect::<Vec<_>>();
        let twins = now.twins != old.twins;
        if shape(now) != shape(old) || order || routed || split || ids(now) != ids(old) {
            self.send_rack();
        } else {
            if let Some(e) = self.engine.as_mut() {
                for &(n, mix) in &mix {
                    self.rack.retry |= !e.send(Cmd::EditSplit(n, mix));
                }
                for b in edited {
                    self.rack.retry |= !e.send(Cmd::EditRackBlock(b));
                }
            }
            if twins {
                self.refresh_twins();
            }
        }
        if voicing {
            self.sync_dsp();
            self.refresh_chain();
        }
        if cab {
            self.send_cab();
        }
        if room {
            self.send_room();
        }
        if dual {
            self.dual_cab |= cab_b && !rebuild;
            self.send_dual(rebuild);
            self.refresh_dual();
        }
        self.flush_desk();
        if cab || room || dual || desk {
            self.refresh_cab();
        }
        if order {
            self.refresh_order();
        }
        if !mix.is_empty() {
            self.refresh_split();
        }
        self.refresh_rack();
    }

    pub(super) fn rack_action(&mut self, op: &str, index: i32, value: i32) {
        // the gear browser opens with or without a preset
        if op == "browse" {
            return self.refresh_gear();
        }
        self.audition_end();
        if (self.hw && op != "revert") || self.sel.is_none() || self.rack.unsupported.is_some() {
            return;
        }
        match op {
            // one history for the whole preset
            "undo" | "redo" => return self.history_step(op == "redo"),
            "revert" => {
                if self.rack.assets != self.rack.saved_assets {
                    self.rack.assets.clone_from(&self.rack.saved_assets);
                    self.apply_assets();
                }
                let saved = self.rack.saved.clone();
                self.put_rig(saved, false);
                return self.refresh_rack();
            }
            "add" | "add-pre" | "add-post" => {
                let Some(&(kind, _)) = KINDS.get(value as usize) else {
                    return;
                };
                let model = if op == "add" {
                    kind.models()[0].0
                } else {
                    index
                };
                let pre = op == "add-pre" || (op == "add" && starts_pre(kind));
                if !kind.models().iter().any(|m| m.0 == model) || self.rack.full() {
                    return;
                }
                let seg = end_of(&self.route(), if pre { Host::Pre } else { Host::Main });
                return self.add_block(kind, model, seg, usize::MAX);
            }
            _ => {}
        }
        let i = index as usize;
        let Some(&block) = self.rack.rig.blocks.get(i) else {
            return;
        };
        let me = Unit::Rack(block.id);
        match op {
            "copy" if !self.rack.full() => {
                let mut route = self.route();
                let Some((seg, at)) = route.find(me) else {
                    return;
                };
                let id = self.rack.free_id();
                let mut rig = self.rack.rig.clone();
                rig.blocks.push(Block { id, ..block });
                route.seg_mut(seg).insert(at + 1, Unit::Rack(id));
                self.stage = Stage::Rack(id);
                return self.settle(rig, route);
            }
            "remove" => {
                let mut route = self.route();
                if let Some((seg, at)) = route.find(me) {
                    route.seg_mut(seg).remove(at);
                }
                let mut rig = self.rack.rig.clone();
                rig.blocks.remove(i);
                return self.settle(rig, route);
            }
            // to the other side of the amp, next to the rack blocks that are there
            "position" => {
                let mut route = self.route();
                let Some((seg, at)) = route.find(me) else {
                    return;
                };
                route.seg_mut(seg).remove(at);
                if block.pre {
                    let line = route.seg_mut(end_of(&route.clone(), Host::Main));
                    let first = line.iter().position(|u| matches!(u, Unit::Rack(_)));
                    let at = first.unwrap_or(line.len());
                    line.insert(at, me);
                } else {
                    let seg = end_of(&route, Host::Pre);
                    route.seg_mut(seg).push(me);
                }
                return self.settle(self.rack.rig.clone(), route);
            }
            _ => {}
        }
        let mut next = self.rack.rig.clone();
        let b = &mut next.blocks[i];
        match op {
            "bypass" => b.enabled = !b.enabled,
            "model" => {
                let models = b.kind.models();
                let n = models.iter().position(|t| t.0 == b.model).unwrap();
                let n = (n as i32 + value.signum()).rem_euclid(models.len() as i32);
                b.set_model(models[n as usize].0);
            }
            "a" | "b" | "c" => {
                let k = (op.as_bytes()[0] - b'a') as usize;
                let control = b.kind.controls(b.model)[k];
                b.values[k] = value.clamp(control.min, control.max);
            }
            _ => return,
        }
        self.put_rig(next, matches!(op, "a" | "b" | "c"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use haze_dsp::Seg;
    #[test]
    fn cabinet_b_and_more_splits_are_optional_in_the_document() {
        // a second amp saved before cabinet B had mics reads as before, and saves as before
        let json = serde_json::to_value(Dual::default()).unwrap();
        assert!(json.get("cab").is_none() && json.get("mics").is_none());
        let plain: Dual = serde_json::from_value(json).unwrap();
        assert_eq!(plain, Dual::default());
        let mut editor = Editor::open(None);
        let mut order = Route {
            loop_b: vec![Unit::Fx(Fx::Gate)],
            ..Default::default()
        };
        order.set_forks(
            [Host::LoopB, Host::Main]
                .map(|at| haze_dsp::Fork {
                    at,
                    mix: PathMix::default(),
                    path_a: Vec::new(),
                    path_b: Vec::new(),
                    join: Vec::new(),
                })
                .into(),
        );
        let mut mics = Mics::default();
        mics.b.pos = 80;
        editor.rig.order = Some(order.clone());
        editor.rig.dual = Some(Dual {
            mics: mics.clone(),
            ..Dual::default()
        });
        let back = Editor::open(editor.document().as_ref());
        assert!(!back.unsupported());
        assert_eq!(back.rig.order, Some(order));
        assert_eq!(back.rig.dual.map(|d| d.mics), Some(mics));
    }

    #[test]
    fn the_tone_match_is_kept_and_checked() {
        let mut editor = Editor::open(None);
        let m = haze_dsp::tonematch::ToneMatch {
            bands: [-35; haze_dsp::tonematch::BANDS],
            amount: 80,
            name: "riff.wav".into(),
        };
        editor.rig.tone_match = Some(m.clone());
        let mut doc = editor.document().unwrap();
        assert_eq!(Editor::open(Some(&doc)).rig.tone_match, Some(m));
        doc["tone_match"]["bands"][4] = serde_json::json!(900);
        assert!(Editor::open(Some(&doc)).unsupported());
    }

    #[test]
    fn mics_and_room_are_optional_in_the_document() {
        let old = serde_json::json!({"version":2,"blocks":[],"cab":{"ir":"b.wav",
            "mix":{"a":-6,"b":-6,"invert":false,"delay":0,"hp":20,"lp":20000}}});
        let editor = Editor::open(Some(&old));
        assert!(!editor.unsupported());
        assert_eq!(editor.rig.mics, Mics::default());
        assert_eq!(editor.rig.room, Ambience::default());
        // untouched, they are not written
        assert_eq!(editor.document(), Some(old.clone()));
        let mut doc = old.clone();
        doc["mics"] = serde_json::json!({"a":{"pos":80,"dist":12}});
        doc["room"] = serde_json::json!({"mix":20,"size":70});
        let editor = Editor::open(Some(&doc));
        assert!(!editor.unsupported());
        assert_eq!(editor.rig.mics.b, MicPos::default());
        assert_eq!(editor.document().unwrap()["mics"]["a"]["pos"], 80);
        // out of range: not ours, kept as it came
        doc["mics"]["a"]["dist"] = 999.into();
        let editor = Editor::open(Some(&doc));
        assert!(editor.unsupported() && editor.document() == Some(doc));
    }

    #[test]
    fn legacy_and_future_documents_survive_saves() {
        assert_eq!(Editor::open(None).document(), None);
        let future = serde_json::json!({"version":2,"delays":[],"ir":"lost.wav"});
        let editor = Editor::open(Some(&future));
        assert!(editor.unsupported.is_some());
        assert_eq!(editor.document(), Some(future));
    }

    #[test]
    fn pinned_files_round_trip_without_blocks() {
        let dir = Path::new("/lib/ir");
        assert_eq!(reference(&dir.join("a/b.wav"), dir), "a/b.wav");
        assert_eq!(reference(Path::new("/x/c.wav"), dir), "/x/c.wav");
        let doc = serde_json::json!({"version":2,"blocks":[],"ir":"lost.wav"});
        let editor = Editor::open(Some(&doc));
        assert!(editor.unsupported.is_none() && !editor.dirty());
        assert_eq!(editor.assets, [None, Some("lost.wav".into())]);
        assert_eq!(editor.document(), Some(doc));
    }

    #[test]
    fn second_cab_ir_round_trips_and_bad_values_are_left_alone() {
        let mut doc = serde_json::json!({"version":2,"blocks":[],"cab":{"ir":"b.wav",
            "mix":{"a":-3,"b":-9,"invert":true,"delay":42,"hp":80,"lp":6000}}});
        let editor = Editor::open(Some(&doc));
        assert!(editor.unsupported.is_none() && !editor.dirty());
        assert_eq!(editor.document(), Some(doc.clone()));
        doc["cab"]["mix"]["delay"] = 9999.into();
        assert!(Editor::open(Some(&doc)).unsupported.is_some());
    }

    #[test]
    fn second_amp_round_trips_and_bad_values_are_left_alone() {
        let dual = Dual {
            nam: Some("x.nam".into()),
            ..Default::default()
        };
        let mut doc = serde_json::json!({"version":2,"blocks":[],"dual":dual});
        let editor = Editor::open(Some(&doc));
        assert!(editor.unsupported.is_none() && !editor.dirty());
        assert_eq!(editor.document(), Some(doc.clone()));
        doc["dual"]["settings"]["voicing"] = (haze_dsp::blocks::VOICINGS.len() as i32).into();
        assert!(Editor::open(Some(&doc)).unsupported.is_some());
    }

    #[test]
    fn a_pc_amp_is_part_of_the_preset() {
        let doc = serde_json::json!({"version":2,"blocks":[],"voicing":7});
        let editor = Editor::open(Some(&doc));
        assert_eq!(editor.rig.voicing, Some(7));
        assert_eq!(editor.document(), Some(doc));
        for bad in [-1, haze_dsp::blocks::VOICINGS.len() as i32] {
            let doc = serde_json::json!({"version":2,"blocks":[],"voicing":bad});
            assert!(Editor::open(Some(&doc)).unsupported.is_some());
        }
    }

    #[test]
    fn an_order_of_its_own_round_trips_and_a_broken_one_is_left_alone() {
        let block = Block::new(3, Kind::Drive);
        let mut doc = serde_json::json!({"version":2,"blocks":[block],
            "order":{"pre":["gate","booster"],"loop":[3],"main":["delay","reverb"]},
            "hidden":["mod"]});
        let editor = Editor::open(Some(&doc));
        assert!(editor.unsupported.is_none() && !editor.dirty());
        assert_eq!(editor.document(), Some(doc.clone()));
        assert_eq!(
            editor.rig.order.as_ref().unwrap().find(Unit::Rack(3)),
            Some((Seg::Loop, 0))
        );
        for bad in [
            serde_json::json!({"pre":["gate","gate"]}),
            serde_json::json!({"pre":[9]}),
            serde_json::json!({"pre":["wobble"]}),
            serde_json::json!({"side":["gate"]}),
        ] {
            doc["order"] = bad;
            let editor = Editor::open(Some(&doc));
            assert!(editor.unsupported.is_some());
            assert_eq!(editor.document(), Some(doc.clone()), "kept as it is");
        }
    }

    #[test]
    fn second_copies_round_trip_and_broken_ones_are_left_alone() {
        let patch = Patch::default();
        let twin = Twin {
            id: 4,
            of: Fx::Delay,
            blocks: twin_blocks(&patch),
        };
        assert!(twin_patch(&twin, &patch) == patch);
        let mut doc = serde_json::json!({"version":2,"blocks":[],"twins":[twin],
            "order":{"main":["delay",4]}});
        let editor = Editor::open(Some(&doc));
        assert!(!editor.unsupported() && !editor.dirty());
        assert_eq!(editor.document(), Some(doc.clone()));
        assert_eq!(editor.free_id(), 1);
        // no order to place it, an id of the rack, an unknown field
        for (key, value) in [
            ("order", serde_json::json!({"main":["delay"]})),
            ("blocks", serde_json::json!([Block::new(4, Kind::Drive)])),
            ("twins", serde_json::json!([{"id":4,"of":"delay"}])),
        ] {
            let was = doc[key].clone();
            doc[key] = value;
            let editor = Editor::open(Some(&doc));
            assert!(editor.unsupported(), "{key}");
            assert_eq!(editor.document(), Some(doc.clone()));
            doc[key] = was;
        }
    }

    #[test]
    fn reject_invalid_racks() {
        let delay = Block::new(1, Kind::Delay);
        for blocks in [
            vec![delay, delay],
            vec![Block {
                values: [0, 0, 0],
                ..delay
            }],
            vec![Block { model: 99, ..delay }],
            (1..=LIMIT as u32 + 1)
                .map(|id| Block::new(id, Kind::Drive))
                .collect(),
        ] {
            assert!(decode(Some(&serde_json::json!({"version":2,"blocks":blocks}))).is_none());
        }
    }

    #[test]
    fn old_delays_upgrade_in_order_with_their_settings() {
        let old = serde_json::json!({"version":1,"delays":[
            {"id":5,"enabled":false,"model":8,"ms":470,"feedback":27,"mix":32},
            {"id":2,"enabled":true,"model":1,"ms":210,"feedback":9,"mix":51}
        ]});
        let editor = Editor::open(Some(&old));
        assert_eq!(
            editor.rig.blocks[0],
            Block {
                id: 5,
                kind: Kind::Delay,
                enabled: false,
                model: 8,
                values: [470, 27, 32],
                pre: false,
            }
        );
        assert_eq!(editor.rig.blocks[1].id, 2);
        let doc = editor.document().unwrap();
        assert_eq!(doc["version"], 2);
        assert_eq!(decode(Some(&doc)).unwrap().0, editor.rig);
    }
}
