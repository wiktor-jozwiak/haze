//! Per-tone Studio rack. A/B compares amp patches through the same PC rack.
use super::{s, App, History};
use crate::{AssetRow, CabUi, DualUi, RackControl, RackRow};
use haze_dsp::conv::CabMix;
use haze_dsp::dual::{Branch, Settings};
use haze_dsp::{
    rack::{Block, Kind, Rack, LIMIT},
    Cmd,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use slint::{Model, VecModel};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nam: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cab: Option<Cab>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dual: Option<Dual>,
}

/// The preset's second amp branch. Files are named like pinned ones.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Dual {
    settings: Settings,
    /// capture instead of the modelled voicing
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nam: Option<String>,
    /// user IR instead of the voicing's cabinet
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ir: Option<String>,
}

/// The second IR of the preset's cabinet and how it is mixed with the first.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Cab {
    ir: String,
    mix: CabMix,
}

/// Files a preset asks for: a name inside the library folder, or a full path outside it.
/// Index 0 is the NAM capture, 1 the cabinet IR. An empty slot follows the global choice.
pub(super) type Assets = [Option<String>; 2];

fn reference(path: &Path, dir: &Path) -> String {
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

type Parsed = (Vec<Block>, Assets, Option<Cab>, Option<Dual>);

fn decode(data: Option<&Value>) -> Option<Parsed> {
    let Some(value) = data else {
        return Some(Default::default());
    };
    let mut assets = Assets::default();
    let mut cab = None;
    let mut dual = None;
    let blocks = match value.get("version")?.as_u64()? {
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
            cab = doc.cab;
            dual = doc.dual;
            if dual.as_ref().is_some_and(|d: &Dual| !d.settings.valid()) {
                return None;
            }
            if cab.as_ref().is_some_and(|c: &Cab| !c.mix.valid()) {
                return None;
            }
            doc.blocks
        }
        _ => return None,
    };
    (blocks.len() <= LIMIT
        && blocks
            .iter()
            .enumerate()
            .all(|(i, b)| b.valid() && !blocks[..i].iter().any(|other| other.id == b.id)))
    .then_some((blocks, assets, cab, dual))
}

pub(super) struct Editor {
    blocks: Vec<Block>,
    saved: Vec<Block>,
    pub(super) assets: Assets,
    saved_assets: Assets,
    cab: Option<Cab>,
    saved_cab: Option<Cab>,
    dual: Option<Dual>,
    saved_dual: Option<Dual>,
    unsupported: Option<Value>,
    history: History<Vec<Block>>,
    rows: Rc<VecModel<RackRow>>,
    pub(super) retry: bool,
}

impl Editor {
    pub(super) fn open(data: Option<&Value>) -> Self {
        let parsed = decode(data);
        let unsupported = if parsed.is_none() {
            data.cloned()
        } else {
            None
        };
        let (blocks, assets, cab, dual) = parsed.unwrap_or_default();
        Self {
            history: History::new(blocks.clone()),
            saved: blocks.clone(),
            blocks,
            saved_assets: assets.clone(),
            assets,
            saved_cab: cab.clone(),
            cab,
            saved_dual: dual.clone(),
            dual,
            unsupported,
            rows: Rc::new(VecModel::default()),
            retry: false,
        }
    }

    pub(super) fn document(&self) -> Option<Value> {
        if self.unsupported.is_some() {
            return self.unsupported.clone();
        }
        (!self.blocks.is_empty()
            || self.assets != Assets::default()
            || self.cab.is_some()
            || self.dual.is_some())
        .then(|| {
            serde_json::to_value(Document {
                version: 2,
                blocks: self.blocks.clone(),
                nam: self.assets[0].clone(),
                ir: self.assets[1].clone(),
                cab: self.cab.clone(),
                dual: self.dual.clone(),
            })
            .unwrap()
        })
    }

    pub(super) fn dirty(&self) -> bool {
        self.blocks != self.saved
            || self.assets != self.saved_assets
            || self.cab != self.saved_cab
            || self.dual != self.saved_dual
    }

    pub(super) fn mark_saved(&mut self) {
        self.saved.clone_from(&self.blocks);
        self.saved_assets.clone_from(&self.assets);
        self.saved_cab.clone_from(&self.cab);
        self.saved_dual.clone_from(&self.dual);
        self.history.end_gesture();
    }
}

fn row(d: Block) -> RackRow {
    let models = d.kind.models();
    let [a, b, c] = std::array::from_fn(|i| {
        let c = d.kind.controls()[i];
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
        label: s(models.iter().find(|t| t.0 == d.model).unwrap().1),
        enabled: d.enabled,
        pre: d.pre,
        variants: models.len() > 1,
        a,
        b,
        c,
    }
}

impl App {
    pub(super) fn send_rack(&mut self) {
        if let Some(e) = self.engine.as_mut() {
            self.rack.retry = !e.send(Cmd::SetRack(Rack::prepare(e.fs(), &self.rack.blocks)));
        }
    }

    pub(super) fn open_rack(&mut self, data: Option<&Value>) {
        let had_blocks = !self.rack.blocks.is_empty() || self.rack.retry;
        self.rack = Editor::open(data);
        self.cab_solo = 0;
        self.dual_mute = [false; 2];
        self.dual_solo = 0;
        self.ui().set_rack_rows(self.rack.rows.clone().into());
        self.refresh_rack();
        if had_blocks || !self.rack.blocks.is_empty() {
            self.send_rack();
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
            let pinned = self.rack.assets[kind].clone();
            let was = std::mem::replace(&mut self.from_pin[kind], pinned.is_some());
            if self.engine.is_none() || (pinned.is_none() && !was) {
                continue;
            }
            let remember = pinned.is_none();
            let global = [&self.pr.nam, &self.pr.ir][kind];
            let name = pinned.or_else(|| (!global.is_empty()).then(|| global.clone()));
            let path = name.map(|n| self.asset_dir(kind).join(n));
            match path.filter(|p| p.is_file()) {
                Some(p) if kind == 0 => self.load_nam(&p, remember),
                Some(p) => self.load_file(&p.to_string_lossy(), true, remember),
                None => self.builtin_asset(kind),
            }
        }
        // a preset that keeps the same first IR may still differ in the mix
        if self.rack.cab.is_some() || self.cab_blended {
            self.send_cab();
        }
        self.send_dual(true);
        self.refresh_assets();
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
        let Some(dual) = self.rack.dual.clone() else {
            self.dual_gen += 1;
            self.dual_edit = false;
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
            name.as_ref().map(|n| dir.join(n)).filter(|p| p.is_file())
        };
        let ir = file(&dual.ir, self.asset_dir(1));
        let Some(nam) = file(&dual.nam, self.asset_dir(0)) else {
            let b = Branch::new(fs, dual.settings, audible, None, ir.as_deref());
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
                let b = Branch::new(fs, dual.settings, audible, amp, ir.as_deref());
                let _ = slint::invoke_from_event_loop(move || {
                    super::with_app(|a| {
                        if a.dual_gen != gen || a.engine.as_ref().is_none_or(|e| e.fs() != fs) {
                            return;
                        }
                        if let Some(e) = error {
                            a.toast(format!("Amp B: {e}"), true);
                        }
                        a.put_branch(b);
                        // knobs may have moved while the capture loaded
                        a.send_dual(false);
                    })
                });
            });
    }

    fn put_branch(&mut self, b: Branch) {
        self.dual_next = Some(Some(Box::new(b)));
        self.flush_dual();
    }

    /// Deliver the waiting branch, then the mixer settings: in that order, so an edit never
    /// lands on the branch that is about to be replaced. What does not fit stays for later.
    pub(super) fn flush_dual(&mut self) {
        let audible = self.audible();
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
            if let Some(d) = &self.rack.dual {
                e.send(Cmd::EditDual(d.settings, audible));
            }
            self.dual_edit = false;
        }
    }

    fn refresh_dual(&self) {
        let dual = self.rack.dual.as_ref();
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
                .is_some_and(|n| !self.asset_dir(kind).join(n).is_file())
        };
        self.ui().set_dual(DualUi {
            on: dual.is_some(),
            amp: s(amp),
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

    /// Controls of the second amp. Undo does not cover them; Revert does.
    pub(super) fn dual_action(&mut self, op: &str, value: i32) {
        if self.hw || self.sel.is_none() || self.rack.unsupported.is_some() {
            return;
        }
        let mut dual = self.rack.dual.clone();
        let mut rebuild = false;
        match (op, dual.as_mut()) {
            ("add", None) => {
                dual = Some(Dual::default());
                rebuild = true;
            }
            ("remove", Some(_)) => {
                dual = None;
                rebuild = true;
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
                let dir = self.asset_dir(0);
                let captures: Vec<String> = crate::irlib::files(&dir, "nam")
                    .iter()
                    .map(|p| reference(p, &dir))
                    .collect();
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
                rebuild = true;
            }
            ("ir", Some(d)) => {
                let dir = self.asset_dir(1);
                let irs: Vec<String> = crate::irlib::list(self.lib.root())
                    .iter()
                    .map(|p| reference(p, &dir))
                    .collect();
                let at = match &d.ir {
                    Some(n) => irs.iter().position(|c| c == n).map_or(0, |i| i as i32 + 1),
                    None => 0,
                };
                let next = (at + value.signum()).rem_euclid(irs.len() as i32 + 1);
                d.ir = (next > 0).then(|| irs[next as usize - 1].clone());
                rebuild = true;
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
        self.rack.dual = dual;
        self.send_dual(rebuild);
        self.refresh_dual();
        self.refresh_rack();
    }

    fn cab_path(&self, name: &str) -> PathBuf {
        self.asset_dir(1).join(name)
    }

    /// Put the user IR into the engine, mixed with the preset's second one if it has it.
    /// A full queue sets `cab_retry`.
    pub(super) fn send_cab(&mut self) {
        self.cab_retry = false;
        let Some(fs) = self.engine.as_ref().map(|e| e.fs()) else {
            return;
        };
        let second = self.rack.cab.clone().and_then(|c| {
            let path = self.cab_path(&c.ir);
            if self.cab_b.as_ref().is_none_or(|b| b.0 != path) {
                let mut x = haze_dsp::conv::load_wav(&path, fs, Some(8192)).ok()?;
                haze_dsp::conv::level_by_band(&mut x, fs);
                self.cab_b = Some((path, x));
            }
            Some(c.mix)
        });
        let Some((name, a)) = self.cab_a.as_ref() else {
            return;
        };
        let mixed = second
            .zip(self.cab_b.as_ref())
            .map(|(mix, b)| mix.blend(a, &b.1, self.cab_solo, fs));
        let blended = mixed.is_some();
        let spec = haze_dsp::conv::IrSpectrum::new(mixed.as_deref().unwrap_or(a), name.clone());
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        if e.send(Cmd::SetIr(3, Box::new(spec))) {
            self.cab_blended = blended;
        } else {
            self.cab_retry = true;
        }
    }

    fn refresh_cab(&self) {
        let cab = self.rack.cab.as_ref();
        let mix = cab.map_or_else(CabMix::default, |c| c.mix);
        let control = |label, unit, (minimum, maximum): (i32, i32), value| RackControl {
            label: s(label),
            unit: s(unit),
            minimum,
            maximum,
            value,
        };
        self.ui().set_cab_mix(CabUi {
            on: cab.is_some(),
            a_name: s(self.current_asset[1]
                .as_ref()
                .map_or_else(String::new, |p| crate::irlib::label(p))),
            name: s(cab.map_or("", |c| c.ir.as_str())),
            missing: cab.is_some_and(|c| !self.cab_path(&c.ir).is_file()),
            invert: mix.invert,
            solo: self.cab_solo as i32,
            a: control("A level", " dB", CabMix::LEVEL, mix.a),
            b: control("B level", " dB", CabMix::LEVEL, mix.b),
            delay: control("B delay", "", CabMix::DELAY, mix.delay),
            delay_text: s(format!("{:.2} ms", mix.delay as f32 / 100.0)),
            hp: control("Low cut", " Hz", CabMix::HP, mix.hp),
            lp: control("High cut", " Hz", CabMix::LP, mix.lp),
        });
    }

    /// Controls of the two-IR cabinet. Undo does not cover them; Revert does.
    pub(super) fn cab_action(&mut self, op: &str, value: i32) {
        if self.hw || self.sel.is_none() || self.rack.unsupported.is_some() {
            return;
        }
        let library = crate::irlib::list(self.lib.root());
        let dir = self.asset_dir(1);
        let mut cab = self.rack.cab.clone();
        match (op, cab.as_mut()) {
            ("add", None) => {
                let Some(first) = library.first() else {
                    return self.toast("IR library is empty: import a folder of .wav IRs", true);
                };
                cab = Some(Cab {
                    ir: reference(first, &dir),
                    mix: CabMix::default(),
                });
                self.cab_solo = 0;
            }
            ("remove", Some(_)) => {
                cab = None;
                self.cab_solo = 0;
            }
            ("step", Some(c)) if !library.is_empty() => {
                let at = library.iter().position(|p| reference(p, &dir) == c.ir);
                let n = library.len() as i32;
                let i = at.map_or(0, |i| (i as i32 + value.signum()).rem_euclid(n));
                c.ir = reference(&library[i as usize], &dir);
            }
            ("solo", Some(_)) => {
                self.cab_solo = if self.cab_solo == value as u8 {
                    0
                } else {
                    value.clamp(0, 2) as u8
                };
            }
            ("invert", Some(c)) => c.mix.invert = !c.mix.invert,
            (_, Some(c)) => {
                let (slot, range) = match op {
                    "a" => (&mut c.mix.a, CabMix::LEVEL),
                    "b" => (&mut c.mix.b, CabMix::LEVEL),
                    "delay" => (&mut c.mix.delay, CabMix::DELAY),
                    "hp" => (&mut c.mix.hp, CabMix::HP),
                    "lp" => (&mut c.mix.lp, CabMix::LP),
                    _ => return,
                };
                *slot = value.clamp(range.0, range.1);
            }
            _ => return,
        }
        self.rack.cab = cab;
        self.send_cab();
        self.refresh_cab();
        self.refresh_rack();
    }

    /// Modelled amp or built-in cab, without forgetting the global choice.
    fn builtin_asset(&mut self, kind: usize) {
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

    pub(super) fn refresh_assets(&self) {
        let rows: Vec<AssetRow> = (0..2)
            .map(|kind| {
                let pinned = self.rack.assets[kind].as_ref();
                let missing = pinned.is_some_and(|n| !self.asset_dir(kind).join(n).is_file());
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

    fn refresh_rack(&self) {
        let ui = self.ui();
        let r = &self.rack;
        ui.set_rack_unsupported(r.unsupported.is_some());
        ui.set_rack_undo(r.history.can_undo());
        ui.set_rack_redo(r.history.can_redo());
        ui.set_ed_dirty(self.edit != self.saved || r.dirty());
        if r.rows.row_count() != r.blocks.len() {
            r.rows
                .set_vec(r.blocks.iter().copied().map(row).collect::<Vec<_>>());
        } else {
            for (i, d) in r.blocks.iter().enumerate() {
                r.rows.set_row_data(i, row(*d));
            }
        }
    }

    pub(super) fn rack_action(&mut self, op: &str, index: i32, value: i32) {
        if (self.hw && op != "revert") || self.sel.is_none() || self.rack.unsupported.is_some() {
            return;
        }
        if op == "revert"
            && (self.rack.assets != self.rack.saved_assets
                || self.rack.cab != self.rack.saved_cab
                || self.rack.dual != self.rack.saved_dual)
        {
            self.rack.dual.clone_from(&self.rack.saved_dual);
            self.rack.assets.clone_from(&self.rack.saved_assets);
            self.rack.cab.clone_from(&self.rack.saved_cab);
            self.apply_assets();
            self.refresh_rack();
        }
        let r = &mut self.rack;
        let i = index as usize;
        let mut next = r.blocks.clone();
        let count = next.len();
        let continuous = matches!(op, "a" | "b" | "c");
        if !continuous {
            r.history.end_gesture();
        }
        match op {
            "undo" => {
                let Some(v) = r.history.undo(&next) else {
                    return;
                };
                next = v;
            }
            "redo" => {
                let Some(v) = r.history.redo(&next) else {
                    return;
                };
                next = v;
            }
            "revert" => next.clone_from(&r.saved),
            "add" | "copy" if count < LIMIT => {
                let id = (1..).find(|id| next.iter().all(|b| b.id != *id)).unwrap();
                if op == "add" {
                    let kind = match value {
                        0 => Kind::Delay,
                        1 => Kind::Drive,
                        2 => Kind::Compressor,
                        3 => Kind::Eq,
                        4 => Kind::Modulation,
                        5 => Kind::Reverb,
                        _ => return,
                    };
                    // gain and dynamics pedals belong in front of the amp
                    let pre = matches!(kind, Kind::Drive | Kind::Compressor);
                    next.push(Block {
                        pre,
                        ..Block::new(id, kind)
                    });
                } else if i < count {
                    next.insert(i + 1, Block { id, ..next[i] });
                }
            }
            _ if i >= count => return,
            "remove" => {
                next.remove(i);
            }
            "up" if i > 0 => next.swap(i, i - 1),
            "down" if i + 1 < count => next.swap(i, i + 1),
            "bypass" => next[i].enabled = !next[i].enabled,
            "position" => next[i].pre = !next[i].pre,
            "move" if (value as usize) < count => {
                let item = next.remove(i);
                next.insert(value as usize, item);
            }
            "model" => {
                let models = next[i].kind.models();
                let n = models.iter().position(|t| t.0 == next[i].model).unwrap();
                next[i].model =
                    models[(n as i32 + value.signum()).rem_euclid(models.len() as i32) as usize].0;
            }
            "a" | "b" | "c" => {
                let k = (op.as_bytes()[0] - b'a') as usize;
                let control = next[i].kind.controls()[k];
                next[i].values[k] = value.clamp(control.min, control.max);
            }
            _ => return,
        }
        // listed in signal order: everything in front of the amp first
        next.sort_by_key(|b| !b.pre);
        if next == r.blocks {
            return;
        }
        r.blocks = next;
        r.history.commit(&r.blocks, std::time::Instant::now());
        if !continuous {
            r.history.end_gesture();
        }
        if continuous || op == "bypass" {
            if let Some(e) = self.engine.as_mut() {
                r.retry |= !e.send(Cmd::EditRackBlock(r.blocks[i]));
            }
        } else {
            self.send_rack();
        }
        self.refresh_rack();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        doc["dual"]["settings"]["voicing"] = 7.into();
        assert!(Editor::open(Some(&doc)).unsupported.is_some());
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
            (1..=5).map(|id| Block::new(id, Kind::Drive)).collect(),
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
            editor.blocks[0],
            Block {
                id: 5,
                kind: Kind::Delay,
                enabled: false,
                model: 8,
                values: [470, 27, 32],
                pre: false,
            }
        );
        assert_eq!(editor.blocks[1].id, 2);
        let doc = editor.document().unwrap();
        assert_eq!(doc["version"], 2);
        assert_eq!(decode(Some(&doc)).unwrap().0, editor.blocks);
    }
}
