//! Multitrack recorder of PC mode: a few stereo takes of the processed guitar, each with the dry
//! DI beside it so it can be played through the rig again (re-amp).
//!
//! The takes live in memory, shared between the UI and the audio thread: every sample and every
//! control is an atomic, so the audio thread never allocates, locks or touches a file, the UI
//! can export while the engine runs, and a restarted engine finds the takes where they were.
//! [`Studio::save`] and [`Studio::load`] move a take to a file and back; a take knows whether it
//! changed since it was last saved.
//!
//! Memory: a track is allocated when it is first recorded, [`MAX_SECONDS`] long, 3 floats per
//! frame (left, right, DI). At 48 kHz that is 172.8 MB of address space per track; the pages
//! come zeroed from the system, so only what was recorded is resident.

use crate::conv::B;
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, OnceLock};

pub const TRACKS: usize = 8;
/// Longest take; the transport stops there.
pub const MAX_SECONDS: usize = 300;
/// left, right, dry input
const CH: usize = 3;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum Transport {
    #[default]
    Stop = 0,
    Play = 1,
    Record = 2,
}

impl Transport {
    fn from_u32(v: u32) -> Self {
        match v {
            1 => Transport::Play,
            2 => Transport::Record,
            _ => Transport::Stop,
        }
    }
}

/// An `f32` shared between threads.
pub struct Shared(AtomicU32);

impl Shared {
    fn new(x: f32) -> Self {
        Shared(AtomicU32::new(x.to_bits()))
    }
    #[inline]
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    #[inline]
    pub fn set(&self, x: f32) {
        self.0.store(x.to_bits(), Relaxed);
    }
}

pub struct Track {
    buf: OnceLock<Box<[AtomicU32]>>,
    /// frames recorded; everything behind them is silent
    len: AtomicU32,
    /// linear gain of the mixer
    pub level: Shared,
    /// −1 left .. 1 right (balance of the stereo take)
    pub pan: Shared,
    pub mute: AtomicBool,
    pub solo: AtomicBool,
    pub arm: AtomicBool,
    /// the DI of this take came from the DI player, not from the interface
    pub player: AtomicBool,
    /// recorded or erased since the last [`Studio::save`]
    changed: AtomicBool,
    /// peak of what the track sent to the mix since the last read
    peak: Shared,
}

pub struct Studio {
    pub fs: u32,
    frames: usize,
    pub tracks: [Track; TRACKS],
    want: AtomicU32,
    locate: AtomicU32,
    pos: AtomicU32,
    state: AtomicU32,
    /// add to what is on the armed tracks instead of replacing it
    pub overdub: AtomicBool,
    /// track whose DI plays through the rig, `TRACKS` or more: none
    reamp: AtomicU32,
    /// frames a live take arrives late against the playback it was played to
    pub latency: AtomicU32,
    /// output gain of the chain, so the export is as loud as what was heard
    out_gain: Shared,
    /// playback speed ([`SPEED`]) and pitch in semitones ([`PITCH`]), each without the other.
    /// Recording and re-amping always run at 1 and 0.
    pub speed: Shared,
    pub pitch: Shared,
    /// PLAY goes round between the two marks instead of stopping at the end
    pub looped: AtomicBool,
    /// first frame of the loop, and the one behind its last (0: the end of the longest take)
    loop_from: AtomicU32,
    loop_to: AtomicU32,
}

pub const SPEED: (f32, f32) = (0.5, 2.0);
pub const PITCH: (f32, f32) = (-12.0, 12.0);
/// Shortest loop, seconds.
const MIN_LOOP: f32 = 0.25;

/// `vec![0u32; n]` asks the allocator for zeroed pages; building atomics one by one would
/// write (and so commit) every page of a track up front.
fn zeroed(n: usize) -> Box<[AtomicU32]> {
    const _: () = assert!(std::mem::align_of::<AtomicU32>() == std::mem::align_of::<u32>());
    let b = vec![0u32; n].into_boxed_slice();
    // SAFETY: AtomicU32 has the size and (asserted) alignment of u32, and every u32 is a valid
    // AtomicU32; the box is the only owner of the memory
    unsafe { Box::from_raw(Box::into_raw(b) as *mut [AtomicU32]) }
}

impl Studio {
    pub fn new(fs: u32) -> Studio {
        Studio {
            fs,
            frames: fs as usize * MAX_SECONDS,
            tracks: std::array::from_fn(|i| Track {
                buf: OnceLock::new(),
                len: AtomicU32::new(0),
                level: Shared::new(1.0),
                pan: Shared::new(0.0),
                mute: AtomicBool::new(false),
                solo: AtomicBool::new(false),
                arm: AtomicBool::new(i == 0),
                player: AtomicBool::new(false),
                changed: AtomicBool::new(false),
                peak: Shared::new(0.0),
            }),
            want: AtomicU32::new(0),
            locate: AtomicU32::new(NONE),
            pos: AtomicU32::new(0),
            state: AtomicU32::new(0),
            overdub: AtomicBool::new(false),
            reamp: AtomicU32::new(NONE),
            latency: AtomicU32::new(0),
            out_gain: Shared::new(1.0),
            speed: Shared::new(1.0),
            pitch: Shared::new(0.0),
            looped: AtomicBool::new(false),
            loop_from: AtomicU32::new(0),
            loop_to: AtomicU32::new(0),
        }
    }

    /// Bytes of one track's buffer.
    pub fn track_bytes(&self) -> usize {
        self.frames * CH * 4
    }

    /// Make sure track `t` has memory. UI thread.
    pub fn allocate(&self, t: usize) {
        self.tracks[t].buf.get_or_init(|| zeroed(self.frames * CH));
    }

    /// Start, stop or record. Recording allocates the tracks it is going to write; false (and
    /// nothing changes) when no track would be written.
    pub fn set_transport(&self, t: Transport) -> bool {
        if t == Transport::Record {
            let targets: Vec<usize> = match self.reamp() {
                Some(r) => vec![r],
                None => (0..TRACKS)
                    .filter(|&i| self.tracks[i].arm.load(Relaxed))
                    .collect(),
            };
            if targets.is_empty() {
                return false;
            }
            for i in targets {
                self.allocate(i);
            }
        }
        self.want.store(t as u32, Relaxed);
        true
    }

    /// What was asked for last (the audio thread drops it back to stop at the end).
    pub fn wanted(&self) -> Transport {
        Transport::from_u32(self.want.load(Relaxed))
    }

    /// What the audio thread is doing.
    pub fn state(&self) -> Transport {
        Transport::from_u32(self.state.load(Acquire))
    }

    pub fn rewind(&self) {
        if self.state() != Transport::Record {
            self.locate.store(0, Relaxed);
            if self.state() == Transport::Stop {
                self.pos.store(0, Relaxed);
            }
        }
    }

    /// Go to a frame, also while playing. Not while recording.
    pub fn seek(&self, frame: usize) {
        if self.state() != Transport::Record {
            let at = frame.min(self.length()) as u32;
            self.locate.store(at, Relaxed);
            if self.state() == Transport::Stop {
                self.pos.store(at, Relaxed);
            }
        }
    }

    /// The marks of the loop, in frames; a range too short to loop is the whole length.
    pub fn loop_range(&self) -> (usize, usize) {
        let end = self.length();
        let to = match self.loop_to.load(Relaxed) as usize {
            0 => end,
            t => t.min(end),
        };
        let from = self.loop_from.load(Relaxed) as usize;
        if to.saturating_sub(from) < (MIN_LOOP * self.fs as f32) as usize {
            (0, end)
        } else {
            (from, to)
        }
    }

    pub fn set_loop_range(&self, from: usize, to: usize) {
        self.loop_from.store(from as u32, Relaxed);
        self.loop_to.store(to as u32, Relaxed);
    }

    /// Put a sound file on track `t` in place of what is there: a backing track to play to. It
    /// has no dry signal. Only while stopped; not on the audio thread.
    pub fn import(&self, t: usize, path: &Path) -> Result<(), String> {
        let mut r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
        let spec = r.spec();
        let ch = spec.channels.max(1) as usize;
        let raw: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
            hound::SampleFormat::Int => {
                if !(1..=32).contains(&spec.bits_per_sample) {
                    return Err(format!("unsupported bit depth: {}", spec.bits_per_sample));
                }
                let k = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
                r.samples::<i32>()
                    .map(|s| s.unwrap_or(0) as f32 * k)
                    .collect()
            }
        };
        let frames = raw.len() / ch;
        if frames == 0 {
            return Err("the file is empty".into());
        }
        if !self.clear(t) {
            return Err("stop the recorder first".into());
        }
        self.allocate(t);
        let buf = self.tracks[t].buf.get().ok_or("no memory for the track")?;
        let ratio = spec.sample_rate as f64 / self.fs as f64;
        let len = ((frames as f64 / ratio) as usize).min(self.frames);
        let at = |f: usize, c: usize| raw[f.min(frames - 1) * ch + c.min(ch - 1)];
        // tracks play behind the output gain of the chain; a finished song must come out as loud
        // as it is, not that much quieter
        let g = 1.0 / self.out_gain.get().max(0.01);
        for f in 0..len {
            let p = f as f64 * ratio;
            let (j, x) = (p as usize, p.fract() as f32);
            for c in 0..2 {
                let y = at(j, c) + (at(j + 1, c) - at(j, c)) * x;
                buf[f * CH + c].store((y * g).to_bits(), Relaxed);
            }
        }
        self.tracks[t].player.store(true, Relaxed);
        self.tracks[t].changed.store(true, Relaxed);
        self.tracks[t].len.store(len as u32, Release);
        Ok(())
    }

    /// The engine is gone: nothing rolls, whatever the last block said.
    pub fn halt(&self) {
        self.want.store(0, Relaxed);
        self.state.store(0, Relaxed);
    }

    pub fn position(&self) -> usize {
        self.pos.load(Relaxed) as usize
    }

    pub fn len(&self, t: usize) -> usize {
        self.tracks[t].len.load(Relaxed) as usize
    }

    /// End of the longest take.
    pub fn length(&self) -> usize {
        (0..TRACKS).map(|t| self.len(t)).max().unwrap_or(0)
    }

    pub fn take_peak(&self, t: usize) -> f32 {
        f32::from_bits(self.tracks[t].peak.0.swap(0, Relaxed))
    }

    pub fn reamp(&self) -> Option<usize> {
        let r = self.reamp.load(Relaxed) as usize;
        (r < TRACKS).then_some(r)
    }

    /// Choose the take that plays through the rig. Only while stopped, only a recorded one.
    pub fn set_reamp(&self, t: Option<usize>) -> bool {
        if self.state() != Transport::Stop || t.is_some_and(|t| t >= TRACKS || self.len(t) == 0) {
            return false;
        }
        self.reamp.store(t.map_or(NONE, |t| t as u32), Relaxed);
        true
    }

    /// Erase a take. Only while stopped (the audio thread leaves the buffers alone then).
    pub fn clear(&self, t: usize) -> bool {
        if self.state() != Transport::Stop || self.wanted() != Transport::Stop {
            return false;
        }
        let len = self.len(t);
        self.tracks[t].len.store(0, Relaxed);
        self.tracks[t].player.store(false, Relaxed);
        self.tracks[t].changed.store(true, Relaxed);
        if let Some(b) = self.tracks[t].buf.get() {
            for x in &b[..len * CH] {
                x.store(0, Relaxed);
            }
        }
        if self.reamp() == Some(t) {
            self.reamp.store(NONE, Relaxed);
        }
        if self.length() == 0 {
            self.locate.store(0, Relaxed);
            self.pos.store(0, Relaxed);
        }
        true
    }

    /// Some take is not on disk as it is now.
    pub fn unsaved(&self) -> bool {
        self.tracks.iter().any(|t| t.changed.load(Relaxed))
    }

    /// Write take `t` as it was recorded (left, right, DI; 32-bit float) to `path`, or remove
    /// the file when the take is empty. The file is replaced in one step: a failed or
    /// interrupted save leaves the old one. False: the take was recorded over meanwhile and
    /// nothing was written. Does nothing for a take that has not changed. Not on the audio thread.
    pub fn save(&self, t: usize, path: &Path) -> Result<bool, String> {
        let track = &self.tracks[t];
        if !track.changed.swap(false, Relaxed) {
            return Ok(true);
        }
        let len = self.len(t);
        let tmp = path.with_extension("tmp");
        let write = || -> Result<bool, String> {
            let text = |e: std::io::Error| e.to_string();
            let Some(buf) = track.buf.get().filter(|_| len > 0) else {
                return match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(text(e)),
                    _ => Ok(true),
                };
            };
            let spec = hound::WavSpec {
                channels: CH as u16,
                sample_rate: self.fs,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let mut w = hound::WavWriter::create(&tmp, spec).map_err(|e| e.to_string())?;
            for second in buf[..len * CH].chunks(self.fs as usize * CH) {
                for x in second {
                    w.write_sample(f32::from_bits(x.load(Relaxed)))
                        .map_err(|e| e.to_string())?;
                }
                if track.changed.load(Relaxed) {
                    return Ok(false);
                }
            }
            w.finalize().map_err(|e| e.to_string())?;
            std::fs::OpenOptions::new()
                .write(true)
                .open(&tmp)
                .and_then(|f| f.sync_all())
                .map_err(text)?;
            std::fs::rename(&tmp, path).map_err(text)?;
            Ok(true)
        };
        let done = write();
        if done != Ok(true) {
            track.changed.store(true, Relaxed);
            let _ = std::fs::remove_file(&tmp);
        }
        done
    }

    /// Sample rate of a file written by [`Studio::save`].
    pub fn saved_rate(path: &Path) -> Result<u32, String> {
        let r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
        Ok(r.spec().sample_rate)
    }

    /// Read a take back into the empty track `t`. Before the studio is handed to an engine.
    pub fn load(&self, t: usize, path: &Path) -> Result<(), String> {
        let mut r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
        let spec = r.spec();
        if spec.channels as usize != CH || spec.sample_format != hound::SampleFormat::Float {
            return Err("not a take of the recorder".into());
        }
        if spec.sample_rate != self.fs {
            return Err(format!("recorded at {} Hz", spec.sample_rate));
        }
        let len = r.duration() as usize;
        if len > self.frames {
            return Err("longer than a track".into());
        }
        self.allocate(t);
        let buf = self.tracks[t].buf.get().ok_or("no memory")?;
        for (i, x) in r.samples::<f32>().take(len * CH).enumerate() {
            let x = x.map_err(|e| {
                // what is behind the end of a take is silent, also after a file cut short
                buf[..i].iter().for_each(|b| b.store(0, Relaxed));
                e.to_string()
            })?;
            buf[i].store(if x.is_finite() { x } else { 0.0 }.to_bits(), Relaxed);
        }
        self.tracks[t].len.store(len as u32, Relaxed);
        Ok(())
    }

    /// Stereo gain of a track in the mix, mute and solo applied.
    pub fn gains(&self, t: usize) -> (f32, f32) {
        let tr = &self.tracks[t];
        let solo = self.tracks.iter().any(|t| t.solo.load(Relaxed));
        if tr.mute.load(Relaxed) || solo && !tr.solo.load(Relaxed) {
            return (0.0, 0.0);
        }
        let (g, p) = (tr.level.get().max(0.0), tr.pan.get().clamp(-1.0, 1.0));
        (g * (1.0 - p).min(1.0), g * (1.0 + p).min(1.0))
    }

    /// Write `mix.wav` (the mixer as it is set), and per recorded track `track-N.wav` (the take
    /// as recorded, without the mixer) and `track-N-di.wav` (dry input) into `dir`, all 32-bit
    /// float and the same length. Not on the audio thread.
    pub fn export(&self, dir: &Path) -> Result<Vec<PathBuf>, String> {
        if self.state() == Transport::Record || self.wanted() == Transport::Record {
            return Err("Stop recording first".into());
        }
        let total = self.length();
        if total == 0 {
            return Err("Nothing recorded yet".into());
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let og = self.out_gain.get();
        let lens: [usize; TRACKS] = std::array::from_fn(|t| self.len(t));
        let gains: [(f32, f32); TRACKS] = std::array::from_fn(|t| self.gains(t));
        let sample = |t: usize, f: usize, c: usize| match self.tracks[t].buf.get() {
            Some(b) if f < lens[t] => f32::from_bits(b[f * CH + c].load(Relaxed)),
            _ => 0.0,
        };
        let mut files = Vec::new();
        let mut write = |name: String, channels: u16, at: &dyn Fn(usize, u16) -> f32| {
            let path = dir.join(name);
            let spec = hound::WavSpec {
                channels,
                sample_rate: self.fs,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let mut w = hound::WavWriter::create(&path, spec).map_err(|e| e.to_string())?;
            for f in 0..total {
                for c in 0..channels {
                    w.write_sample(at(f, c)).map_err(|e| e.to_string())?;
                }
            }
            w.finalize().map_err(|e| e.to_string())?;
            files.push(path);
            Ok::<(), String>(())
        };
        write("mix.wav".into(), 2, &|f, c| {
            (0..TRACKS)
                .map(|t| {
                    let g = if c == 0 { gains[t].0 } else { gains[t].1 };
                    sample(t, f, c as usize) * g
                })
                .sum::<f32>()
                * og
        })?;
        for t in (0..TRACKS).filter(|&t| lens[t] > 0) {
            write(format!("track-{}.wav", t + 1), 2, &|f, c| {
                sample(t, f, c as usize) * og
            })?;
            write(format!("track-{}-di.wav", t + 1), 1, &|f, _| {
                sample(t, f, 2)
            })?;
        }
        Ok(files)
    }
}

/// Samples of a grain (half of it overlaps the next), and how far a grain may move to line up with
/// the one before it.
const GRAIN: usize = 4096;
const SEEK: usize = 960;
/// The search compares every eighth sample of this many.
const STRIDE: usize = 8;
const MATCH: usize = 96;

/// Speed and pitch of the playback: overlapping grains, each moved to where it continues the one
/// before it best (WSOLA), read faster or slower for the pitch. Works on the mix, so the cost
/// does not grow with the search.
struct Stretch {
    /// where the grains read, and how far into them the output is
    from: [f64; 2],
    into: usize,
    /// the grain that is fading in
    newest: usize,
    running: bool,
}

impl Stretch {
    /// Start at `pos`.
    fn start(&mut self, pos: f64, pitch: f64) {
        self.from = [pos - (GRAIN / 2) as f64 * pitch; 2];
        self.into = GRAIN / 2;
        self.newest = 0;
        self.running = true;
    }

    /// One frame of `mix` (a frame of the tape to left and right) around `pos`.
    #[inline]
    fn tick(&mut self, pos: f64, pitch: f64, mut mix: impl FnMut(f64) -> (f32, f32)) -> (f32, f32) {
        const HALF: usize = GRAIN / 2;
        if self.into >= HALF {
            // the grain that was fading in now fades out; the next one starts beside it
            self.into = 0;
            let old = self.newest;
            let goes_on = self.from[old] + HALF as f64 * pitch;
            self.from[old] = goes_on;
            self.newest = 1 - old;
            let mut mono = |at: f64| {
                let (l, r) = mix(at);
                l + r
            };
            let step = STRIDE as f64;
            let want: [f32; MATCH] = std::array::from_fn(|i| mono(goes_on + i as f64 * step));
            const SPAN: usize = 2 * SEEK / STRIDE + MATCH;
            let first = pos - SEEK as f64;
            let near: [f32; SPAN] = std::array::from_fn(|i| mono(first + i as f64 * step));
            let mut best = (f32::MIN, SEEK / STRIDE);
            for k in 0..=2 * SEEK / STRIDE {
                let (mut dot, mut power) = (0.0, 1e-9);
                for (a, b) in want.iter().zip(&near[k..k + MATCH]) {
                    dot += a * b;
                    power += b * b;
                }
                let score = dot / f32::sqrt(power);
                if score > best.0 {
                    best = (score, k);
                }
            }
            self.from[self.newest] = first + (best.1 * STRIDE) as f64;
        }
        let t = self.into as f64 * pitch;
        let x = self.into as f32 / HALF as f32;
        self.into += 1;
        let rise = 0.5 - 0.5 * (std::f32::consts::PI * x).cos();
        let a = mix(self.from[1 - self.newest] + t);
        let b = mix(self.from[self.newest] + t);
        (a.0 + rise * (b.0 - a.0), a.1 + rise * (b.1 - a.1))
    }
}

/// The audio thread's side.
pub(crate) struct Recorder {
    studio: Option<Arc<Studio>>,
    state: Transport,
    pos: usize,
    len: [usize; TRACKS],
    /// gain now and where it glides to, per track
    gain: [(f32, f32); TRACKS],
    target: [(f32, f32); TRACKS],
    peak: [f32; TRACKS],
    arm: [bool; TRACKS],
    overdub: bool,
    reamp: Option<usize>,
    comp: usize,
    /// transport fade, 0..1: playback eases out instead of stopping on a sample
    fade: f32,
    step: f32,
    stretch: Stretch,
    /// the tape position while the speed is not 1
    at: f64,
    speed: f64,
    pitch: f64,
    /// PLAY goes round between these
    looped: Option<(usize, usize)>,
}

/// Frames over which the ends of a loop are faded: a take rarely ends where it began.
const SEAM: usize = 192;

impl Recorder {
    pub(crate) fn new(fs: f32) -> Self {
        Recorder {
            studio: None,
            state: Transport::Stop,
            pos: 0,
            len: [0; TRACKS],
            gain: [(0.0, 0.0); TRACKS],
            target: [(0.0, 0.0); TRACKS],
            peak: [0.0; TRACKS],
            arm: [false; TRACKS],
            overdub: false,
            reamp: None,
            comp: 0,
            fade: 0.0,
            step: 1.0 / (0.005 * fs),
            stretch: Stretch {
                from: [0.0; 2],
                into: 0,
                newest: 0,
                running: false,
            },
            at: 0.0,
            speed: 1.0,
            pitch: 1.0,
            looped: None,
        }
    }

    /// Returns the one it replaces, to be freed elsewhere.
    pub(crate) fn set(&mut self, studio: Arc<Studio>) -> Option<Arc<Studio>> {
        self.state = Transport::Stop;
        self.fade = 0.0;
        self.pos = studio.position();
        self.studio.replace(studio)
    }

    fn rolling(&self) -> bool {
        self.state != Transport::Stop || self.fade > 0.0
    }

    /// Read the controls once per block. `out_gain`: linear output gain of the chain.
    pub(crate) fn begin(&mut self, out_gain: f32) {
        let Some(s) = &self.studio else { return };
        s.out_gain.set(out_gain);
        let want = s.wanted();
        let locate = s.locate.swap(NONE, Relaxed);
        if locate != NONE && self.state != Transport::Record {
            self.pos = locate as usize;
            self.stretch.running = false;
        }
        for t in 0..TRACKS {
            self.len[t] = s.len(t);
            self.arm[t] = s.tracks[t].arm.load(Relaxed);
            self.target[t] = s.gains(t);
            let written = match s.reamp() {
                Some(r) => r == t,
                None => self.arm[t],
            };
            if want == Transport::Record && written {
                // before the first sample, so that a save under way notices
                s.tracks[t].changed.store(true, Relaxed);
            }
        }
        let longest = self.len.iter().copied().max().unwrap_or(0);
        if self.state == Transport::Stop && want != Transport::Stop {
            // PLAY at (or past) the end starts over; a full tape has nowhere to record to
            if want == Transport::Play && self.pos >= longest || self.pos >= s.frames {
                self.pos = 0;
            }
            self.gain = self.target;
        }
        self.state = want;
        if want != Transport::Stop {
            // arming and re-amp keep their last value through the fade out
            self.overdub = s.overdub.load(Relaxed);
            self.reamp = s.reamp();
        }
        if want == Transport::Play && self.reamp.is_none() {
            self.speed = s.speed.get().clamp(SPEED.0, SPEED.1) as f64;
            self.pitch = 2f64.powf(s.pitch.get().clamp(PITCH.0, PITCH.1) as f64 / 12.0);
        } else if want != Transport::Stop {
            (self.speed, self.pitch) = (1.0, 1.0);
        }
        self.looped = (want == Transport::Play && s.looped.load(Relaxed) && longest > 0)
            .then(|| s.loop_range());
        self.comp = match self.reamp {
            // the take is fed straight from memory: only the cabinet's partition is in the way
            Some(_) => B,
            None => s.latency.load(Relaxed) as usize,
        };
    }

    /// While a re-amp rolls: whether its DI came from the DI player.
    pub(crate) fn reamping(&self) -> Option<bool> {
        let s = self.studio.as_ref()?;
        let t = self.reamp.filter(|_| self.rolling())?;
        Some(s.tracks[t].player.load(Relaxed))
    }

    /// The dry sample that replaces the guitar while a re-amp rolls.
    #[inline]
    pub(crate) fn source(&self) -> Option<f32> {
        let t = self.reamp.filter(|_| self.rolling())?;
        let buf = self.studio.as_ref()?.tracks[t].buf.get()?;
        Some(if self.pos < self.len[t] {
            f32::from_bits(buf[self.pos * CH + 2].load(Relaxed))
        } else {
            0.0
        })
    }

    /// One frame: record `(l, r)` and the dry `di`, return what the tracks play.
    #[inline]
    pub(crate) fn frame(&mut self, l: f32, r: f32, di: f32, player: bool) -> (f32, f32) {
        if !self.rolling() {
            return (0.0, 0.0);
        }
        let Some(s) = self.studio.as_deref() else {
            return (0.0, 0.0);
        };
        self.fade = if self.state == Transport::Stop {
            (self.fade - self.step).max(0.0)
        } else {
            (self.fade + self.step).min(1.0)
        };
        let recording = self.state == Transport::Record;
        let (mut ol, mut or) = (0.0, 0.0);
        // the ends of the loop
        let seam = self.looped.map_or(1.0, |(from, to)| {
            let edge = to
                .saturating_sub(self.pos)
                .min(self.pos.saturating_sub(from));
            (edge as f32 / SEAM as f32).min(1.0)
        });
        let level = self.fade * seam;
        if self.speed != 1.0 || self.pitch != 1.0 {
            for (g, t) in self.gain.iter_mut().zip(&self.target) {
                g.0 += 0.005 * (t.0 - g.0);
                g.1 += 0.005 * (t.1 - g.1);
            }
            if !self.stretch.running {
                self.at = self.pos as f64;
                self.stretch.start(self.at, self.pitch);
            }
            let (gain, len, peak) = (&self.gain, &self.len, &mut self.peak);
            (ol, or) = self.stretch.tick(self.at, self.pitch, |at| {
                let mut sum = (0.0, 0.0);
                if at < 0.0 {
                    return sum;
                }
                let (i, f) = (at as usize, at.fract() as f32);
                for (t, track) in s.tracks.iter().enumerate() {
                    let Some(buf) = track.buf.get().filter(|_| i + 1 < len[t]) else {
                        continue;
                    };
                    let read = |k: usize| {
                        let a = f32::from_bits(buf[i * CH + k].load(Relaxed));
                        a + (f32::from_bits(buf[(i + 1) * CH + k].load(Relaxed)) - a) * f
                    };
                    let (a, b) = (read(0) * gain[t].0, read(1) * gain[t].1);
                    peak[t] = peak[t].max(a.abs()).max(b.abs());
                    sum = (sum.0 + a, sum.1 + b);
                }
                sum
            });
            self.at += self.speed;
            // `pos` moves on below by one frame like at normal speed
            self.pos = (self.at as usize).saturating_sub(1);
            (ol, or) = (ol * level, or * level);
            return self.advance(ol, or);
        }
        self.stretch.running = false;
        for (t, track) in s.tracks.iter().enumerate() {
            let Some(buf) = track.buf.get() else { continue };
            let target = match self.reamp {
                Some(x) => x == t,
                None => self.arm[t],
            };
            // a take that is being replaced must not be heard under the new one
            let silent = self.reamp == Some(t) || recording && target && !self.overdub;
            let g = &mut self.gain[t];
            g.0 += 0.005 * (self.target[t].0 - g.0);
            g.1 += 0.005 * (self.target[t].1 - g.1);
            if !silent && self.pos < self.len[t] {
                let i = self.pos * CH;
                let a = f32::from_bits(buf[i].load(Relaxed)) * g.0 * level;
                let b = f32::from_bits(buf[i + 1].load(Relaxed)) * g.1 * level;
                self.peak[t] = self.peak[t].max(a.abs()).max(b.abs());
                ol += a;
                or += b;
            }
            // the DI player is not late: only the cabinet's partition is
            let comp = if player { B } else { self.comp };
            if recording && target && self.pos >= comp {
                let at = self.pos - comp;
                if at < s.frames {
                    let i = at * CH;
                    let add = self.overdub && self.reamp.is_none();
                    let put = |k: usize, x: f32| {
                        let old = if add {
                            f32::from_bits(buf[i + k].load(Relaxed))
                        } else {
                            0.0
                        };
                        buf[i + k].store((old + x).to_bits(), Relaxed);
                    };
                    put(0, l);
                    put(1, r);
                    if self.reamp.is_none() {
                        put(2, di);
                        track.player.store(player, Relaxed);
                    }
                    self.len[t] = self.len[t].max(at + 1);
                }
            }
        }
        self.advance(ol, or)
    }

    /// The next frame: round the loop, or stop at the end. Passes the sound through.
    #[inline]
    fn advance(&mut self, l: f32, r: f32) -> (f32, f32) {
        let Some(s) = self.studio.as_deref() else {
            return (l, r);
        };
        self.pos += 1;
        if let Some((from, to)) = self.looped.filter(|_| self.state == Transport::Play) {
            if self.pos >= to {
                self.pos = from;
                self.stretch.running = false;
            }
            return (l, r);
        }
        let longest = self.len.iter().copied().max().unwrap_or(0);
        let ended = match self.state {
            Transport::Play => self.pos >= longest,
            Transport::Record => self.pos >= s.frames,
            Transport::Stop => false,
        };
        if ended {
            // only if the UI has not asked for something else meanwhile
            let _ = s
                .want
                .compare_exchange(self.state as u32, 0, Relaxed, Relaxed);
            self.state = Transport::Stop;
        }
        (l, r)
    }

    /// Publish position, lengths and peaks after a block.
    pub(crate) fn end(&mut self) {
        let Some(s) = &self.studio else { return };
        // a stopped recorder writes nothing: clear and rewind belong to the UI then
        let was_stopped = !self.rolling() && s.state() == Transport::Stop;
        if was_stopped {
            return;
        }
        for t in 0..TRACKS {
            s.tracks[t].len.store(self.len[t] as u32, Relaxed);
            if self.peak[t] > s.tracks[t].peak.get() {
                s.tracks[t].peak.set(self.peak[t]);
            }
            self.peak[t] = 0.0;
        }
        s.pos.store(self.pos as u32, Relaxed);
        // while fading out this side still writes lengths: not stopped for the UI yet
        let shown = match self.state {
            Transport::Stop if self.fade > 0.0 => Transport::Play,
            state => state,
        };
        s.state.store(shown as u32, Release);
    }
}
