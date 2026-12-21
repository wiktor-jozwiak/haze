//! The full signal chain. `Chain::process` runs on the audio thread: no allocation, no locks.
//! Large objects (IRs, DI loops) arrive as boxes through a wait-free SPSC ring (`rtrb`) and
//! the replaced ones go back through a second ring, so they are freed on the UI thread.

use crate::blocks::{Amp, Drive, Gate, HumFilter, Limiter, Modulation, Trim, TRIM_MAKEUP};
use crate::conv::{Cabinet, IrSpectrum};
use crate::dual::{Branch, Settings, MAX_ALIGN};
use crate::filters::{db, DelayLine, Fade, NoDenormals, Smooth};
use crate::fx::{Comp, Echo, EqSlot, Verb};
use crate::fxunit::FxUnit;
use crate::nam::NamAmp;
use crate::params::{EqKey, Meters, Params, EQ_SLOTS, FX_SLOTS, P};
use crate::pcfx::{PcFx, PcVals};
use crate::practice::{Drums, Kit, LoopAction, LoopState, Looper};
use crate::rack::{Block, Rack};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Post-amp signal into the guitar-level domain and back: the DI riff sits at −18 LUFS at
/// the input and around +4 LUFS after amp and cab whatever the voicing (measured).
const POST_IN: f32 = 0.1;
const POST_OUT: f32 = 10.0;

/// The drum bus at fader 0 dB sits about 3 dB under the DI riff through a clean amp at the
/// output. Measured at the default output gain: guitar −16.6 dBFS RMS, the bare rock kit
/// −34.2 dBFS, so the kit alone could never get within 17 dB of the guitar.
pub const DRUM_MAKEUP: f32 = 5.4;

pub enum Cmd {
    SetRack(Rack),
    /// second amp branch (None: off), crossfaded in
    SetDual(Option<Box<Branch>>),
    /// its knobs, mixer and which side is audible
    EditDual(Settings, [bool; 2]),
    EditRackBlock(Block),
    /// Replace the user IR (slot 3) or a built-in slot.
    SetIr(usize, Box<IrSpectrum>),
    /// Replace the DI loop (built-in riff or a loaded .wav).
    SetDi(Box<Vec<f32>>),
    /// Restart the DI loop from the top.
    RewindDi,
    /// Memory for the looper: interleaved [base L, base R, layer L, layer R] frames.
    SetLoopBuffer(Box<[f32]>),
    Loop(LoopAction),
    /// Looper action on track 2 or 3 (index 1 or 2): they overdub on top of track 1's loop.
    /// STOP and PLAY always move every track together.
    LoopTrack(usize, LoopAction),
    /// Memory for track 2 or 3 (index 1 or 2), same layout as `SetLoopBuffer`.
    SetTrackBuffer(usize, Box<[f32]>),
    /// A finished loop to play (buffer in the looper layout, frames used); replaces the current one.
    LoadLoop(Box<[f32]>, usize),
    /// Destination (interleaved L, R, 2 × frames) for a copy of the current loop; it comes back
    /// through the trash ring as `Trash::LoopExport`.
    ExportLoop(Box<[f32]>),
    /// Drum machine back to bar start (on start / tempo tap).
    DrumsRestart,
    /// A NAM capture for the AMP stage (built, prewarmed and levelled off this thread), or none.
    SetNam(Option<Box<NamAmp>>),
}

/// Objects the audio thread hands back to be dropped elsewhere.
pub enum Trash {
    Rack(Rack),
    Dual(Box<Branch>),
    Ir(Box<IrSpectrum>),
    Di(Box<Vec<f32>>),
    Loop(Box<[f32]>),
    /// A looper export: the copy and its length in frames (0: there was nothing to copy).
    LoopExport(Box<[f32]>, usize),
    Nam(Box<NamAmp>),
}

// Each side of the amp needs its own filter history. Moving a live EQ fades
// out the old side while the other fades in at its own signal level.
struct RoutedEq {
    filter: EqSlot,
    fade: Fade,
    target: bool,
}

impl RoutedEq {
    fn new(fs: f32, target: bool) -> Self {
        Self {
            filter: EqSlot::new(fs),
            fade: Fade::new(fs, target),
            target,
        }
    }

    fn tick(&mut self, x: f32) -> f32 {
        // Ease in both sides to avoid compounding boosts midway through a move.
        let blend = self.fade.next(self.target);
        x + blend * blend * (self.filter.tick(x) - x)
    }
}

pub struct Chain {
    pub fs: f32,
    params: Arc<Params>,
    meters: Arc<Meters>,
    cmds: rtrb::Consumer<Cmd>,
    trash: rtrb::Producer<Trash>,
    tuner: Option<rtrb::Producer<f32>>,
    hum: HumFilter,
    gate: Gate,
    drive: Drive,
    amp: Amp,
    /// NAM capture played in place of `amp` while `P::NamOn` (nam.rs)
    nam: Option<Box<NamAmp>>,
    cabinet: Cabinet,
    comp: Comp,
    eqs: [[RoutedEq; EQ_SLOTS]; 2],
    /// the MOD and FX slots' wah / pitch / slicer / ... types
    units: [FxUnit; FX_SLOTS],
    /// PC-only effects after the patch's chain
    pc: PcFx,
    rack: Rack,
    previous_rack: Option<Rack>,
    rack_fade: Fade,
    dual: Option<Box<Branch>>,
    previous_dual: Option<Box<Branch>>,
    dual_fade: Fade,
    /// holds the main path back when branch B is the later one
    align_a: DelayLine,
    modu: Modulation,
    delay: Echo,
    delay2: Echo,
    reverb: Verb,
    limiter: Limiter,
    looper: Looper,
    /// tracks 2 and 3: follow the length of `looper`
    tracks: [Looper; 2],
    drums: Drums,
    drums_were_on: bool,
    /// looper request held for the next bar line (sync) or the end of the count-in
    loop_wait: Option<LoopAction>,
    count_in: bool,
    /// bars played at the current speed-trainer tempo
    trainer_bars: u32,
    di: Box<Vec<f32>>,
    di_pos: usize,
    in_gain: Smooth,
    trim: Trim,
    out_gain: Smooth,
    /// practice mixer faders: monitored guitar, drum bus, looper playback
    gtr_fader: Smooth,
    drum_fader: Smooth,
    loop_fader: Smooth,
    master: Smooth,
    amp_gain: Smooth,
    /// bypass crossfades: gate, comp, drive, cab, mod, delay, delay 2, reverb, EQ slots, units
    fades: Fades,
    /// knobs that would step once per buffer otherwise: drive amount / tone / level, amp bass /
    /// mid / treble / presence / resonance, mod depth / mix, delay mix / direct ×2, reverb
    /// mix / direct
    knobs: [Smooth; KNOBS],
    /// delay, delay 2, reverb still ringing after being switched off (trails)
    ring: [usize; 3],
    /// start-up fade-in (0..1): filters, cab and amp settle without a click on engine start
    fade: f32,
    fade_step: f32,
}

struct Fades {
    gate: Fade,
    comp: Fade,
    drive: Fade,
    cab: Fade,
    modu: Fade,
    delay: Fade,
    delay2: Fade,
    reverb: Fade,
    unit: [Fade; FX_SLOTS],
}

/// Indices into `Chain::knobs`.
const K_DAMT: usize = 0;
const K_DTONE: usize = 1;
const K_DLVL: usize = 2;
const K_TONE: usize = 3; // 5 amp tone knobs
const K_MDEPTH: usize = 8;
const K_MMIX: usize = 9;
const K_D1: usize = 10; // mix, direct
const K_D2: usize = 12;
const K_RV: usize = 14;
const KNOBS: usize = 16;
/// A peak above −100 dBFS restarts the silence countdown.
const TAIL_END: f32 = 1e-5;

pub struct ChainHandles {
    pub cmds: rtrb::Producer<Cmd>,
    pub trash: rtrb::Consumer<Trash>,
}

impl Chain {
    /// Builds everything the callback will ever touch (IR spectra, delay lines, DI loop).
    pub fn new(
        fs: f32,
        params: Arc<Params>,
        meters: Arc<Meters>,
        tuner: Option<rtrb::Producer<f32>>,
    ) -> (Chain, ChainHandles) {
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(16);
        let (trash_tx, trash_rx) = rtrb::RingBuffer::new(16);
        // smoothers start at the current settings: starting at 0 dB and gliding down to the
        // real output gain blasted the first 20 ms at full level on every engine start
        let (in_g, out_g) = (db(params.get(P::InputGainDb)), db(params.get(P::OutGainDb)));
        let (master, amp_gain) = (params.get(P::AmpMaster), params.get(P::AmpGain));
        let faders = (
            params.get(P::GuitarLevel),
            params.get(P::DrumLevel),
            params.get(P::LoopLevel),
        );
        let pr = params.clone();
        let params = &*pr;
        let chain = Chain {
            fs,
            params: pr.clone(),
            meters,
            cmds: cmd_rx,
            trash: trash_tx,
            tuner,
            hum: HumFilter::new(fs),
            gate: Gate::new(fs),
            drive: Drive::new(fs),
            amp: Amp::new(fs),
            nam: None,
            cabinet: Cabinet::new(fs, (params.get(P::CabIr) as usize).min(3)),
            comp: Comp::new(fs),
            eqs: std::array::from_fn(|side| {
                std::array::from_fn(|i| {
                    let on = params.get_i(Params::eq(i, EqKey::On)) >= 0.5;
                    let pre = params.get_i(Params::eq(i, EqKey::Pre)) >= 0.5;
                    RoutedEq::new(fs, on && side == pre as usize)
                })
            }),
            units: std::array::from_fn(|_| FxUnit::new(fs)),
            pc: PcFx::new(fs),
            rack: Rack::default(),
            previous_rack: None,
            rack_fade: Fade::new(fs, true),
            dual: None,
            previous_dual: None,
            dual_fade: Fade::new(fs, true),
            align_a: DelayLine::new(MAX_ALIGN),
            modu: Modulation::new(fs),
            delay: Echo::new(fs),
            delay2: Echo::new(fs),
            reverb: Verb::new(fs),
            limiter: Limiter::new(fs),
            looper: Looper::new(),
            tracks: [Looper::new(), Looper::new()],
            drums: Drums::new(fs),
            drums_were_on: false,
            loop_wait: None,
            count_in: false,
            trainer_bars: 0,
            di: Box::new(crate::di::builtin_riff(fs)),
            di_pos: 0,
            in_gain: Smooth::new(in_g, 20.0, fs),
            trim: Trim::new(fs),
            out_gain: Smooth::new(out_g, 20.0, fs),
            gtr_fader: Smooth::new(faders.0, 20.0, fs),
            drum_fader: Smooth::new(faders.1, 20.0, fs),
            loop_fader: Smooth::new(faders.2, 20.0, fs),
            master: Smooth::new(master, 20.0, fs),
            amp_gain: Smooth::new(amp_gain, 20.0, fs),
            fades: {
                let f = |k: P| Fade::new(fs, params.on(k));
                Fades {
                    gate: f(P::GateOn),
                    comp: f(P::CompOn),
                    drive: f(P::DriveOn),
                    cab: f(P::CabOn),
                    modu: f(P::ModOn),
                    delay: f(P::DelayOn),
                    delay2: f(P::Delay2On),
                    reverb: f(P::ReverbOn),
                    unit: std::array::from_fn(|i| {
                        Fade::new(fs, params.get_i(Params::fx(i, EqKey::On)) >= 0.5)
                    }),
                }
            },
            knobs: {
                let at = [
                    P::DriveAmt,
                    P::DriveTone,
                    P::DriveLevel,
                    P::AmpBass,
                    P::AmpMid,
                    P::AmpTreble,
                    P::AmpPresence,
                    P::AmpResonance,
                    P::ModDepth,
                    P::ModMix,
                    P::DelayMix,
                    P::DelayDirect,
                    P::Delay2Mix,
                    P::Delay2Direct,
                    P::ReverbMix,
                    P::ReverbDirect,
                ];
                std::array::from_fn(|i| Smooth::new(params.get(at[i]), 20.0, fs))
            },
            ring: [0; 3],
            fade: 0.0,
            fade_step: 1.0 / (0.03 * fs),
        };
        (
            chain,
            ChainHandles {
                cmds: cmd_tx,
                trash: trash_rx,
            },
        )
    }

    fn poll_cmds(&mut self) {
        // The outgoing graph lives until its crossfade ends and the control
        // thread can reclaim it. Never drop a delay line in the callback.
        if self.rack_fade.v >= 1.0 {
            if let Some(old) = self.previous_rack.take() {
                if let Err(rtrb::PushError::Full(Trash::Rack(old))) =
                    self.trash.push(Trash::Rack(old))
                {
                    self.previous_rack = Some(old);
                }
            }
        }
        if self.dual_fade.v >= 1.0 {
            if let Some(old) = self.previous_dual.take() {
                if let Err(rtrb::PushError::Full(Trash::Dual(old))) =
                    self.trash.push(Trash::Dual(old))
                {
                    self.previous_dual = Some(old);
                }
            }
        }
        while !self.cmds.is_empty() {
            if self.previous_dual.is_some() && matches!(self.cmds.peek(), Ok(Cmd::SetDual(_))) {
                break;
            }
            if self.previous_rack.is_some() && matches!(self.cmds.peek(), Ok(Cmd::SetRack(_))) {
                break;
            }
            let Ok(c) = self.cmds.pop() else { break };
            match c {
                Cmd::SetRack(next) => {
                    self.previous_rack = Some(std::mem::replace(&mut self.rack, next));
                    self.rack_fade.v = 0.0;
                }
                Cmd::EditRackBlock(value) => self.rack.edit(value),
                Cmd::SetDual(next) => {
                    self.previous_dual = std::mem::replace(&mut self.dual, next);
                    self.dual_fade.v = 0.0;
                }
                Cmd::EditDual(settings, audible) => {
                    if let Some(d) = self.dual.as_mut() {
                        d.edit(settings, audible);
                    }
                }
                Cmd::SetIr(slot, ir) => {
                    let old = self.cabinet.replace(slot.min(3), ir);
                    // ring full: keep it rather than free here (leaks one IR at worst)
                    if let Err(rtrb::PushError::Full(t)) = self.trash.push(Trash::Ir(old)) {
                        std::mem::forget(t);
                    }
                }
                Cmd::SetDi(d) => {
                    let old = std::mem::replace(&mut self.di, d);
                    self.di_pos = 0;
                    if let Err(rtrb::PushError::Full(t)) = self.trash.push(Trash::Di(old)) {
                        std::mem::forget(t);
                    }
                }
                Cmd::RewindDi => self.di_pos = 0,
                Cmd::SetLoopBuffer(b) => {
                    let old = self.looper.set_buffer(b);
                    if let Err(rtrb::PushError::Full(t)) = self.trash.push(Trash::Loop(old)) {
                        std::mem::forget(t);
                    }
                }
                Cmd::Loop(a) => self.loop_request(a),
                Cmd::LoopTrack(t, a) => self.track_action(t, a),
                Cmd::SetTrackBuffer(t, b) => {
                    let old = self.tracks[t.clamp(1, 2) - 1].set_buffer(b);
                    if let Err(rtrb::PushError::Full(t)) = self.trash.push(Trash::Loop(old)) {
                        std::mem::forget(t);
                    }
                }
                Cmd::LoadLoop(b, frames) => {
                    self.loop_wait = None;
                    self.count_in = false;
                    self.tracks.iter_mut().for_each(|t| {
                        t.action(LoopAction::Clear);
                        t.len = 0;
                    });
                    // an export in flight would read the new loop: report it cancelled instead
                    if let Some(dst) = self.looper.cancel_export() {
                        if let Err(rtrb::PushError::Full(t)) =
                            self.trash.push(Trash::LoopExport(dst, 0))
                        {
                            std::mem::forget(t);
                        }
                    }
                    let old = self.looper.load(b, frames);
                    if let Err(rtrb::PushError::Full(t)) = self.trash.push(Trash::Loop(old)) {
                        std::mem::forget(t);
                    }
                }
                Cmd::ExportLoop(dst) => {
                    if let Err(dst) = self.looper.begin_export(dst) {
                        if let Err(rtrb::PushError::Full(t)) =
                            self.trash.push(Trash::LoopExport(dst, 0))
                        {
                            std::mem::forget(t);
                        }
                    }
                }
                Cmd::DrumsRestart => self.drums.reset(),
                Cmd::SetNam(n) => {
                    if let Some(old) = std::mem::replace(&mut self.nam, n) {
                        if let Err(rtrb::PushError::Full(t)) = self.trash.push(Trash::Nam(old)) {
                            std::mem::forget(t);
                        }
                    }
                }
            }
        }
    }

    /// A looper action on track 2 / 3 (`t` 1 or 2). They need track 1's loop to exist.
    fn track_action(&mut self, t: usize, a: LoopAction) {
        let t = t.clamp(1, 2) - 1;
        let master = (self.looper.len, self.looper.pos, self.looper.state);
        match a {
            LoopAction::Stop | LoopAction::Play => {
                self.loop_request(a);
                return;
            }
            _ => {}
        }
        if master.0 == 0 || matches!(master.2, LoopState::Recording | LoopState::Empty) {
            return;
        }
        if a == LoopAction::Cycle {
            // one track records at a time
            if self.looper.state == LoopState::Overdubbing {
                self.looper.action(LoopAction::Cycle);
            }
            for (i, o) in self.tracks.iter_mut().enumerate() {
                if i != t && o.state == LoopState::Overdubbing {
                    o.action(LoopAction::Cycle);
                }
            }
            if self.tracks[t].len == 0 && !self.tracks[t].follow(master.0, master.1) {
                return;
            }
        }
        self.tracks[t].action(a);
        if a == LoopAction::Clear {
            self.tracks[t].len = 0;
        }
    }

    /// Looper button: immediate, or held for the bar line (drums + sync) / a count-in bar.
    fn loop_request(&mut self, a: LoopAction) {
        let p = &*self.params;
        let st = self.looper.state;
        if self.loop_wait.is_some() {
            // a second press while waiting cancels; CLEAR / STOP always cancel
            self.loop_wait = None;
            self.count_in = false;
            if matches!(a, LoopAction::Clear | LoopAction::Stop) {
                self.master_action(a);
            }
            return;
        }
        let starts = a == LoopAction::Cycle && st == LoopState::Empty;
        let closes = st == LoopState::Recording
            && matches!(a, LoopAction::Cycle | LoopAction::Play | LoopAction::Stop);
        if p.on(P::DrumOn) && p.on(P::LoopSync) && (starts || closes) {
            self.loop_wait = Some(a);
        } else if !p.on(P::DrumOn) && p.on(P::CountIn) && starts {
            self.drums.reset();
            self.count_in = true;
            self.loop_wait = Some(a);
        } else {
            self.master_action(a);
        }
    }

    /// Track 1's action; the other tracks follow CLEAR, STOP and PLAY, and a cycle on track 1
    /// takes the recording away from them.
    fn master_action(&mut self, a: LoopAction) {
        match a {
            LoopAction::Clear | LoopAction::Stop | LoopAction::Play => {
                for t in self.tracks.iter_mut() {
                    t.action(a);
                    if a == LoopAction::Clear {
                        t.len = 0;
                    }
                }
            }
            LoopAction::Cycle => {
                for t in self
                    .tracks
                    .iter_mut()
                    .filter(|t| t.state == LoopState::Overdubbing)
                {
                    t.action(LoopAction::Cycle);
                }
            }
            _ => {}
        }
        self.looper.action(a);
    }

    /// `input`: mono interface input (ignored when the DI player is the source).
    /// Outputs are overwritten. All three slices have the same length.
    pub fn process(&mut self, input: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let _ftz = NoDenormals::new();
        self.poll_cmds();
        if let Some((b, n)) = self.looper.pump_export(4096, &self.tracks) {
            if let Err(rtrb::PushError::Full(t)) = self.trash.push(Trash::LoopExport(b, n)) {
                std::mem::forget(t);
            }
        }
        let params = std::sync::Arc::clone(&self.params);
        let p = &*params;
        let use_di = p.on(P::Source) && !self.di.is_empty();
        let in_g = db(p.get(P::InputGainDb));
        let auto_trim = p.on(P::InputAuto);
        let out_g = if p.on(P::Mute) {
            0.0
        } else {
            db(p.get(P::OutGainDb))
        };
        // the DI loop is clean: the hum filter is for the interface input only
        let hum_hz = if use_di { 0.0 } else { p.get(P::HumHz) };
        let gate_on = p.on(P::GateOn);
        let gate_t = p.get(P::GateThreshDb);
        let drive_on = p.on(P::DriveOn);
        let dm = p.get(P::DriveModel) as i32;
        let (da, dt, dl) = (
            p.get(P::DriveAmt),
            p.get(P::DriveTone),
            p.get(P::DriveLevel),
        );
        let voicing = p.get(P::AmpVoicing) as i32;
        let (gain, master, sag) = (p.get(P::AmpGain), p.get(P::AmpMaster), p.get(P::AmpSag));
        let tone = [
            p.get(P::AmpBass),
            p.get(P::AmpMid),
            p.get(P::AmpTreble),
            p.get(P::AmpPresence),
            p.get(P::AmpResonance),
        ];
        let mut cab_on = p.on(P::CabOn);
        // ---- NAM capture (nam.rs) as the AMP stage: a full-rig capture brings its own cab
        let nam_on = p.on(P::NamOn) && self.nam.is_some();
        if nam_on && self.nam.as_ref().is_some_and(|n| n.full_rig()) {
            cab_on = false;
        }
        let cab = (p.get(P::CabIr) as usize).min(3);
        let comp_on = p.on(P::CompOn);
        let comp_pre = p.on(P::CompPre);
        let run_comp = self.fades.comp.live(comp_on);
        if run_comp {
            self.comp.set(
                p.get(P::CompThreshDb),
                p.get(P::CompRatio),
                p.get(P::CompAttackMs),
                p.get(P::CompReleaseMs),
                p.get(P::CompMakeupDb),
                p.get(P::CompToneDb),
            );
        }
        let mut eq_masks = [0u8; 2];
        for i in 0..EQ_SLOTS {
            let on = p.get_i(Params::eq(i, EqKey::On)) >= 0.5;
            let pre = p.get_i(Params::eq(i, EqKey::Pre)) >= 0.5;
            for (side, bank) in self.eqs.iter_mut().enumerate() {
                let e = &mut bank[i];
                e.target = on && side == pre as usize;
                if e.target {
                    if e.fade.v == 0.0 {
                        e.filter = EqSlot::new(self.fs);
                    }
                    let v = std::array::from_fn(|k| p.get_i(Params::eq(i, EqKey::V(k))));
                    e.filter.set(p.get_i(Params::eq(i, EqKey::Kind)) as i32, &v);
                }
                if e.fade.live(e.target) {
                    eq_masks[side] |= 1 << i;
                }
            }
        }
        let [eq_post, eq_pre] = eq_masks;
        // effect units: kind and values per slot, 0 = off (or faded out)
        let mut unit_kind = [0i32; FX_SLOTS];
        let mut unit_on = [false; FX_SLOTS];
        let mut unit_pre = [false; FX_SLOTS];
        let mut unit_v = [[0f32; 10]; FX_SLOTS];
        for s in 0..FX_SLOTS {
            unit_on[s] = p.get_i(Params::fx(s, EqKey::On)) >= 0.5;
            unit_pre[s] = p.get_i(Params::fx(s, EqKey::Pre)) >= 0.5;
            if self.fades.unit[s].live(unit_on[s]) {
                unit_kind[s] = p.get_i(Params::fx(s, EqKey::Kind)) as i32;
                unit_v[s] = std::array::from_fn(|k| p.get_i(Params::fx(s, EqKey::V(k))));
            }
        }
        let midi = p.get(P::PitchMidi);
        let pcv = PcVals::read(p);
        self.pc.prepare(&pcv, p);
        let mod_on = p.on(P::ModOn);
        let mod_pre = p.on(P::ModPre);
        let (mt, mr, md, mm) = (
            p.get(P::ModType) as i32,
            p.get(P::ModRate),
            p.get(P::ModDepth),
            p.get(P::ModMix),
        );
        let delay_on = p.on(P::DelayOn);
        self.delay
            .set(p.get(P::DelayType) as i32, p.get(P::DelayHiCut));
        let d1 = (
            p.get(P::DelayMs),
            p.get(P::DelayFeedback),
            p.get(P::DelayMix),
            p.get(P::DelayDirect),
            p.get(P::DelayModRate),
            p.get(P::DelayModDepth),
        );
        let delay2_on = p.on(P::Delay2On);
        self.delay2
            .set(p.get(P::Delay2Type) as i32, p.get(P::Delay2HiCut));
        let d2 = (
            p.get(P::Delay2Ms),
            p.get(P::Delay2Feedback),
            p.get(P::Delay2Mix),
            p.get(P::Delay2Direct),
            p.get(P::Delay2ModRate),
            p.get(P::Delay2ModDepth),
        );
        let (rpre, rwet0, rdir0) = (
            p.get(P::ReverbPreMs),
            p.get(P::ReverbMix),
            p.get(P::ReverbDirect),
        );
        let rev_on = p.on(P::ReverbOn);
        // delay / reverb keep running after they are switched off until their tail has died
        let run_d1 = delay_on || self.ring[0] > 0 || self.fades.delay.v > 0.0;
        let run_d2 = delay2_on || self.ring[1] > 0 || self.fades.delay2.v > 0.0;
        let run_rv = rev_on || self.ring[2] > 0 || self.fades.reverb.v > 0.0;
        let run_gate = self.fades.gate.live(gate_on);
        let run_drive = self.fades.drive.live(drive_on);
        let run_cab = self.fades.cab.live(cab_on);
        self.cabinet.select(cab, run_cab);
        let run_mod = self.fades.modu.live(mod_on);
        // knob targets; a block that is not running jumps straight to them
        let targets = [
            da, dt, dl, tone[0], tone[1], tone[2], tone[3], tone[4], md, mm, d1.2, d1.3, d2.2,
            d2.3, rwet0, rdir0,
        ];
        let running = [
            run_drive, run_drive, run_drive, true, true, true, true, true, run_mod, run_mod,
            run_d1, run_d1, run_d2, run_d2, run_rv, run_rv,
        ];
        for ((k, t), r) in self.knobs.iter_mut().zip(targets).zip(running) {
            if !r {
                k.v = t;
            }
        }
        let (mut d1_peak, mut d2_peak, mut rv_peak) = (0f32, 0f32, 0f32);
        if run_rv {
            self.reverb.set(
                p.get(P::ReverbType) as i32,
                p.get(P::ReverbTime),
                p.get(P::ReverbDensity),
                p.get(P::ReverbLowCut),
                p.get(P::ReverbHighCut),
            );
        }
        let lim_on = p.on(P::Limiter);
        let drums_on = p.on(P::DrumOn);
        if drums_on && !self.drums_were_on {
            self.drums.reset();
        }
        self.drums_were_on = drums_on;
        let (bpm, pat, dlev, llev) = (
            p.get(P::Bpm),
            p.get(P::DrumPattern) as usize,
            p.get(P::DrumLevel),
            p.get(P::LoopLevel),
        );
        let sig = (p.get(P::TimeSig) as usize).min(2);
        let glev = p.get(P::GuitarLevel);
        self.drums.set_kit(&Kit {
            tune: p.get(P::DrumTune),
            decay: p.get(P::DrumDecay),
            human: p.get(P::DrumHuman),
            fills: p.get(P::DrumFills).max(0.0) as u32,
            swing: p.get(P::DrumSwing),
            levels: std::array::from_fn(|k| p.get_i(P::DrumKickLv as usize + k)),
        });
        if pat >= crate::practice::USER {
            self.drums.set_user(
                std::array::from_fn(|r| p.get_raw(P::DrumUser0, r)),
                p.get(P::DrumUserLen) as usize,
            );
        }
        let trainer = drums_on && p.on(P::TrainerOn);
        let (t_step, t_bars, t_target) = (
            p.get(P::TrainerStep),
            p.get(P::TrainerBars).max(1.0) as u32,
            p.get(P::TrainerTarget),
        );
        if !trainer {
            self.trainer_bars = 0;
        }
        // the clock stops with the drums; a sync request then has no bar line to wait for
        if !drums_on && !self.count_in && self.loop_wait.is_some() {
            if let Some(a) = self.loop_wait.take() {
                self.master_action(a);
            }
        }

        let mut in_peak = 0f32;
        let mut out_peak = 0f32;
        let (mut g_peak, mut d_peak, mut l_peak) = (0f32, 0f32, 0f32);
        let (mut pa, mut pb) = (0f32, 0f32);
        for i in 0..out_l.len() {
            let src = if use_di {
                let s = self.di[self.di_pos];
                self.di_pos += 1;
                if self.di_pos >= self.di.len() {
                    self.di_pos = 0;
                }
                s
            } else {
                input.get(i).copied().unwrap_or(0.0)
            };
            let mut x = src * self.in_gain.next(in_g);
            in_peak = in_peak.max(x.abs());
            // before the tuner too: hum drags the pitch estimate
            x = self.hum.tick(x, hum_hz);
            // after the hum notch: hum must not count as playing. The DI loop is already at
            // the voicing level
            if auto_trim && !use_di {
                x = self.trim.tick(x);
            }
            if let Some(t) = self.tuner.as_mut() {
                let _ = t.push(x);
            }
            if run_gate {
                self.fades.gate.next(gate_on);
                x = self.fades.gate.mix(x, self.gate.tick(x, gate_t));
            }
            if auto_trim && !use_di {
                x *= TRIM_MAKEUP;
            }
            if run_comp && comp_pre {
                self.fades.comp.next(comp_on);
                x = self.fades.comp.mix(x, self.comp.tick(x));
            }
            for (i, e) in self.eqs[1].iter_mut().enumerate() {
                if eq_pre & (1 << i) != 0 {
                    x = e.tick(x);
                }
            }
            for (s, u) in self.units.iter_mut().enumerate() {
                if unit_kind[s] > 0 && unit_pre[s] {
                    let f = &mut self.fades.unit[s];
                    f.next(unit_on[s]);
                    x = f.mix(x, u.tick(x, unit_kind[s], &unit_v[s], midi));
                } else if unit_pre[s] {
                    u.feed(x);
                }
            }
            let (md, mm) = if run_mod {
                (self.knobs[K_MDEPTH].next(md), self.knobs[K_MMIX].next(mm))
            } else {
                (md, mm)
            };
            if run_mod && mod_pre {
                // ahead of the mono amp: one side of the stereo modulation
                self.fades.modu.next(mod_on);
                x = self.fades.modu.mix(x, self.modu.tick(x, mt, mr, md, mm).0);
            } else if !run_mod && mod_pre {
                self.modu.feed(x);
            }
            if run_drive {
                self.fades.drive.next(drive_on);
                let [da, dt, dl] =
                    [K_DAMT, K_DTONE, K_DLVL].map(|k| self.knobs[k].next(targets[k]));
                x = self.fades.drive.mix(x, self.drive.tick(x, dm, da, dt, dl));
            }
            x = if self.rack_fade.v < 1.0 {
                let a = self.previous_rack.as_mut().unwrap().tick_pre(x);
                let b = self.rack.tick_pre(x);
                // advanced once per sample, at the post-amp point
                a + self.rack_fade.v * (b - a)
            } else {
                self.rack.tick_pre(x)
            };
            // both branches hear the same pedals
            let split = x;
            let [bass, mid, treble, pres, res]: [f32; 5] =
                std::array::from_fn(|k| self.knobs[K_TONE + k].next(tone[k]));
            let ag = self.amp_gain.next(gain);
            let mg = self.master.next(master);
            x = match self.nam.as_mut().filter(|_| nam_on) {
                // ---- NAM capture: GAIN drives it ±12 dB, VOLUME sets its level (noon = matched)
                Some(n) => n.tick(x * (4.0 * ag - 2.0).exp2()) * n.trim * (4.0 * mg * mg),
                None => self
                    .amp
                    .tick(x, voicing, ag, bass, mid, treble, pres, res, mg, sag),
            };
            let speaker = self.cabinet.tick(x);
            if run_cab {
                self.fades.cab.next(cab_on);
                x = self.fades.cab.mix(x, speaker);
            }
            // whichever branch computes later sets the time; the other one waits
            let late_a = self
                .nam
                .as_ref()
                .filter(|_| nam_on)
                .map_or(0.0, |n| n.latency())
                + if cab_on { crate::conv::B as f32 } else { 0.0 };
            let late_b = self.dual.as_ref().map_or(late_a, |d| d.latency());
            self.align_a.push(x);
            if late_b > late_a {
                x = self.align_a.read(late_b - late_a);
            }
            // after the amp the signal runs ~20 dB above the guitar level the compressor and
            // the envelope-driven units (touch wah, slow gear, humanizer) are calibrated for:
            // they work on it scaled down into that range and hand it back
            if run_comp && !comp_pre {
                self.fades.comp.next(comp_on);
                x = self
                    .fades
                    .comp
                    .mix(x, self.comp.tick(x * POST_IN) * POST_OUT);
            }
            for (i, e) in self.eqs[0].iter_mut().enumerate() {
                if eq_post & (1 << i) != 0 {
                    x = e.tick(x);
                }
            }
            for (s, u) in self.units.iter_mut().enumerate() {
                if unit_kind[s] > 0 && !unit_pre[s] {
                    let f = &mut self.fades.unit[s];
                    f.next(unit_on[s]);
                    x = f.mix(
                        x,
                        u.tick(x * POST_IN, unit_kind[s], &unit_v[s], midi) * POST_OUT,
                    );
                } else if !unit_pre[s] {
                    u.feed(x * POST_IN);
                }
            }
            x = self.pc.mono(x, &pcv, midi);
            let (mut l, mut r) = if run_mod && !mod_pre {
                let f = self.fades.modu.next(mod_on);
                let (a, b) = self.modu.tick(x, mt, mr, md, mm);
                (x + (a - x) * f, x + (b - x) * f)
            } else {
                if !run_mod && !mod_pre {
                    self.modu.feed(x);
                }
                (x, x)
            };
            if self.dual.is_some() || self.previous_dual.is_some() {
                let side = |d: &mut Option<Box<Branch>>| match d {
                    Some(d) => {
                        let extra = (late_a - d.latency()).max(0.0);
                        let y = d.tick(split, extra);
                        d.mix(l, r, y)
                    }
                    None => (l, r, 0.0, 0.0),
                };
                let new = side(&mut self.dual);
                let (nl, nr) = if self.dual_fade.v < 1.0 {
                    let old = side(&mut self.previous_dual);
                    let f = self.dual_fade.next(true);
                    (old.0 + f * (new.0 - old.0), old.1 + f * (new.1 - old.1))
                } else {
                    (new.0, new.1)
                };
                (l, r) = (nl, nr);
                (pa, pb) = (pa.max(new.2), pb.max(new.3));
            }
            // delays and reverb: the input fades with the switch, the tail rings on (trails);
            // DIRECT applies only while the block is on
            if run_d1 {
                let f = self.fades.delay.next(delay_on);
                let (wet, dir) = (self.knobs[K_D1].next(d1.2), self.knobs[K_D1 + 1].next(d1.3));
                let (a, b) = self
                    .delay
                    .tick(l * f, r * f, d1.0, d1.1, wet, 0.0, d1.4, d1.5);
                d1_peak = d1_peak.max(a.abs()).max(b.abs());
                let g = 1.0 + (dir - 1.0) * f;
                (l, r) = (l * g + a, r * g + b);
            }
            if run_d2 {
                let f = self.fades.delay2.next(delay2_on);
                let (wet, dir) = (self.knobs[K_D2].next(d2.2), self.knobs[K_D2 + 1].next(d2.3));
                let (a, b) = self
                    .delay2
                    .tick(l * f, r * f, d2.0, d2.1, wet, 0.0, d2.4, d2.5);
                d2_peak = d2_peak.max(a.abs()).max(b.abs());
                let g = 1.0 + (dir - 1.0) * f;
                (l, r) = (l * g + a, r * g + b);
            }
            if run_rv {
                let f = self.fades.reverb.next(rev_on);
                let (wet, dir) = (
                    self.knobs[K_RV].next(rwet0),
                    self.knobs[K_RV + 1].next(rdir0),
                );
                let (a, b) = self.reverb.tick(l * f, r * f, rpre, wet, 0.0);
                rv_peak = rv_peak.max(a.abs()).max(b.abs());
                let g = 1.0 + (dir - 1.0) * f;
                (l, r) = (l * g + a, r * g + b);
            }
            if self.rack_fade.v < 1.0 {
                let (a, b) = self.previous_rack.as_mut().unwrap().tick(l, r);
                let (x, y) = self.rack.tick(l, r);
                let f = self.rack_fade.next(true);
                (l, r) = (a + f * (x - a), b + f * (y - b));
            } else {
                (l, r) = self.rack.tick(l, r);
            }
            (l, r) = self.pc.stereo(l, r, &pcv);
            // a feedback block that went non-finite would otherwise ring NaN/inf for ever:
            // wipe the recirculating state and drop this sample
            if !(l.is_finite() && r.is_finite()) {
                self.reverb.reset();
                self.delay.reset();
                self.delay2.reset();
                self.rack.reset();
                if let Some(old) = &mut self.previous_rack {
                    old.reset();
                }
                self.units.iter_mut().for_each(FxUnit::reset);
                self.pc.reset();
                (l, r) = (0.0, 0.0);
            }
            // drums first: a looper action held for the bar line lands on its first sample
            let (mut dl, mut dr) = (0.0, 0.0);
            if drums_on || self.count_in {
                (dl, dr) = self
                    .drums
                    .tick(bpm, if self.count_in { 0 } else { pat }, sig);
                if self.drums.bar_started() {
                    self.pc.bar();
                    // count-in: the first bar line opens the count bar, the second ends it
                    if !self.count_in || self.drums.bar >= 2 {
                        self.count_in = false;
                        if let Some(a) = self.loop_wait.take() {
                            self.master_action(a);
                        }
                    }
                    if trainer && self.drums.bar > 1 {
                        self.trainer_bars += 1;
                        if self.trainer_bars >= t_bars {
                            self.trainer_bars = 0;
                            let now = p.get(P::Bpm);
                            if now < t_target {
                                p.set(P::Bpm, (now + t_step).min(t_target));
                            }
                        }
                    }
                }
            }
            // looper records the processed guitar (not the drums), plays back alongside it
            // (pre-fader: the guitar fader is a monitor level, the loop keeps what was played)
            let (mut pl, mut pr) = self.looper.tick(l, r);
            for t in self.tracks.iter_mut() {
                let (a, b) = t.tick(l, r);
                pl += a;
                pr += b;
            }
            let og = self.out_gain.next(out_g) * self.fade;
            self.fade = (self.fade + self.fade_step).min(1.0);
            let gg = self.gtr_fader.next(glev) * og;
            let dg = self.drum_fader.next(dlev) * DRUM_MAKEUP * og;
            let lg = self.loop_fader.next(llev) * og;
            let (gl, gr, ll, lr, xl, xr) = (l * gg, r * gg, pl * lg, pr * lg, dl * dg, dr * dg);
            g_peak = g_peak.max(gl.abs()).max(gr.abs());
            l_peak = l_peak.max(ll.abs()).max(lr.abs());
            d_peak = d_peak.max(xl.abs()).max(xr.abs());
            l = gl + ll + xl;
            r = gr + lr + xr;
            if lim_on {
                (l, r) = self.limiter.tick(l, r);
            }
            out_peak = out_peak.max(l.abs()).max(r.abs());
            out_l[i] = l.clamp(-1.0, 1.0);
            out_r[i] = r.clamp(-1.0, 1.0);
        }
        // A quiet buffer can fall between repeats. Drain the longest possible read
        // (reverse reads twice 2 s), even if the user changes time/type during decay.
        // Reverb has up to 500 ms pre-delay plus the diffusers and tank.
        let tails = [
            (delay_on, d1_peak, 4.1),
            (delay2_on, d2_peak, 4.1),
            (rev_on, rv_peak, 0.8),
        ];
        for (ring, (on, pk, seconds)) in self.ring.iter_mut().zip(tails) {
            *ring = if on || pk > TAIL_END {
                (seconds * self.fs) as usize
            } else {
                ring.saturating_sub(out_l.len())
            };
        }
        self.meters
            .loop_state
            .store(self.looper.state as u32, Ordering::Relaxed);
        self.meters
            .loop_pos
            .store(self.looper.pos as u32, Ordering::Relaxed);
        self.meters
            .loop_len
            .store(self.looper.len as u32, Ordering::Relaxed);
        // 4 bits per track: LoopState of tracks 1..3
        let packed = self.looper.state as u32
            | (self.tracks[0].state as u32) << 4
            | (self.tracks[1].state as u32) << 8;
        self.meters.loop_tracks.store(packed, Ordering::Relaxed);
        self.meters
            .drum_step
            .store(self.drums.step as u32, Ordering::Relaxed);
        let wait = if self.count_in {
            2
        } else if self.loop_wait.is_some() {
            1
        } else {
            0
        };
        self.meters.loop_wait.store(wait, Ordering::Relaxed);
        Meters::raise(&self.meters.in_peak, in_peak);
        Meters::raise(&self.meters.gtr_peak, g_peak);
        Meters::raise(&self.meters.drum_peak, d_peak);
        Meters::raise(&self.meters.loop_peak, l_peak);
        Meters::raise(&self.meters.out_peak, out_peak);
        Meters::raise(&self.meters.a_peak, pa);
        Meters::raise(&self.meters.b_peak, pb);
        if in_peak >= 0.99 {
            self.meters
                .in_clip
                .store(1, std::sync::atomic::Ordering::Relaxed);
        }
        if out_peak >= 1.0 {
            self.meters
                .out_clip
                .store(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Render `seconds` of the chain offline (DI source forced on): interleaved stereo.
pub fn render_offline(params: Arc<Params>, fs: f32, seconds: f32) -> Vec<f32> {
    params.set(P::Source, 1.0);
    let (mut chain, _h) = Chain::new(fs, params, Arc::new(Meters::default()), None);
    let n = (seconds * fs) as usize;
    let mut out = Vec::with_capacity(n * 2);
    let block = 256;
    let silence = vec![0f32; block];
    let mut l = vec![0f32; block];
    let mut r = vec![0f32; block];
    let mut done = 0;
    while done < n {
        let k = block.min(n - done);
        chain.process(&silence[..k], &mut l[..k], &mut r[..k]);
        for i in 0..k {
            out.push(l[i]);
            out.push(r[i]);
        }
        done += k;
    }
    out
}

pub fn write_wav(path: &std::path::Path, fs: u32, interleaved: &[f32]) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: fs,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for s in interleaved {
        w.write_sample(*s).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())
}
