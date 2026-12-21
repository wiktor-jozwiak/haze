//! The second amp branch: its own drive, amp (modelled, NAM capture or clean DI) and cabinet,
//! mixed with the main path where the signal turns stereo. Built off the audio thread.
use crate::blocks::{Amp, Drive};
use crate::conv::{builtin_cab, level_by_band, load_wav, Convolver, IrSpectrum};
use crate::filters::{DelayLine, Smooth};
use crate::nam::NamAmp;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Room for the longest user delay (5 ms) plus resampler latency, at 192 kHz.
pub(crate) const MAX_ALIGN: usize = 1024;
/// A clean branch carries instrument level; the amps leave theirs about 20 dB hotter.
const DI_GAIN: f32 = 10.0;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// -1: clean DI, 0..=6: modelled amp voicing (`blocks::VOICINGS`)
    pub voicing: i32,
    /// 0..=100
    pub gain: i32,
    pub bass: i32,
    pub middle: i32,
    pub treble: i32,
    pub volume: i32,
    /// drive pedal in front of amp B, 0 = off
    pub drive: i32,
    /// dB
    pub a_level: i32,
    pub b_level: i32,
    /// -100 (left) ..= 100 (right)
    pub a_pan: i32,
    pub b_pan: i32,
    /// flip B's polarity
    pub invert: bool,
    /// B's delay, hundredths of a millisecond
    pub delay: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            voicing: 3,
            gain: 50,
            bass: 50,
            middle: 50,
            treble: 50,
            volume: 50,
            drive: 0,
            a_level: -3,
            b_level: -3,
            a_pan: -50,
            b_pan: 50,
            invert: false,
            delay: 0,
        }
    }
}

impl Settings {
    pub const KNOB: (i32, i32) = (0, 100);
    pub const LEVEL: (i32, i32) = (-24, 6);
    pub const PAN: (i32, i32) = (-100, 100);
    pub const DELAY: (i32, i32) = (0, 500);
    pub const VOICING: (i32, i32) = (-1, 6);

    pub fn valid(&self) -> bool {
        let within = |v, r: (i32, i32)| (r.0..=r.1).contains(&v);
        within(self.voicing, Self::VOICING)
            && [
                self.gain,
                self.bass,
                self.middle,
                self.treble,
                self.volume,
                self.drive,
            ]
            .iter()
            .all(|&v| within(v, Self::KNOB))
            && within(self.a_level, Self::LEVEL)
            && within(self.b_level, Self::LEVEL)
            && within(self.a_pan, Self::PAN)
            && within(self.b_pan, Self::PAN)
            && within(self.delay, Self::DELAY)
    }

    /// Left and right gain of one side of the mixer. Centre is unity on both channels.
    fn gains(level: i32, pan: i32, audible: bool) -> (f32, f32) {
        let g = if audible {
            10f32.powf(level as f32 / 20.0)
        } else {
            0.0
        };
        let p = pan as f32 / 100.0;
        (g * (1.0 - p).min(1.0), g * (1.0 + p).min(1.0))
    }
}

pub struct Branch {
    fs: f32,
    settings: Settings,
    /// mute and solo, resolved by the UI: [A, B]
    audible: [bool; 2],
    amp: Amp,
    nam: Option<NamAmp>,
    drive: Drive,
    cab: Option<Convolver>,
    align: DelayLine,
    /// A left, A right, B left, B right
    gains: [Smooth; 4],
}

impl Branch {
    /// Off the audio thread. A file that cannot be read falls back to the modelled part.
    pub fn new(
        fs: f32,
        settings: Settings,
        audible: [bool; 2],
        nam: Option<NamAmp>,
        ir: Option<&Path>,
    ) -> Self {
        assert!(settings.valid());
        let user = ir.and_then(|p| {
            let mut x = load_wav(p, fs, Some(8192)).ok()?;
            level_by_band(&mut x, fs);
            Some(x)
        });
        let full_rig = nam.as_ref().is_some_and(NamAmp::full_rig);
        // the same cabinet the main path picks for this voicing
        let built_in = (nam.is_some() || settings.voicing >= 0).then(|| {
            let kind = match settings.voicing {
                0 => 0,
                1 | 2 => 1,
                _ => 2,
            };
            builtin_cab(kind, fs)
        });
        let cab = (!full_rig)
            .then(|| user.or(built_in))
            .flatten()
            .map(|x| Convolver::new(Box::new(IrSpectrum::new(&x, "B"))));
        let mut b = Self {
            fs,
            settings,
            audible,
            amp: Amp::new(fs),
            nam,
            drive: Drive::new(fs),
            cab,
            align: DelayLine::new(MAX_ALIGN),
            gains: [0.0; 4].map(|v| Smooth::new(v, 20.0, fs)),
        };
        b.gains = b.targets().map(|v| Smooth::new(v, 20.0, fs));
        b
    }

    fn targets(&self) -> [f32; 4] {
        let s = &self.settings;
        let a = Settings::gains(s.a_level, s.a_pan, self.audible[0]);
        let b = Settings::gains(s.b_level, s.b_pan, self.audible[1]);
        [a.0, a.1, b.0, b.1]
    }

    /// Knobs and mixer only: voicing, NAM and IR changes build a new branch.
    pub(crate) fn edit(&mut self, settings: Settings, audible: [bool; 2]) {
        if settings.valid() && settings.voicing == self.settings.voicing {
            self.settings = settings;
            self.audible = audible;
        }
    }

    /// Samples of computational delay, to be matched by the other branch.
    pub(crate) fn latency(&self) -> f32 {
        let cab = self.cab.as_ref().map_or(0, |_| crate::conv::B);
        self.nam.as_ref().map_or(0.0, NamAmp::latency) + cab as f32
    }

    /// One sample through branch B. `extra` is what the main path is late by.
    pub(crate) fn tick(&mut self, x: f32, extra: f32) -> f32 {
        let s = self.settings;
        let k = |v: i32| v as f32 * 0.01;
        let x = if s.drive > 0 {
            self.drive.tick(x, 0, k(s.drive), 0.5, 0.5)
        } else {
            x
        };
        let (gain, volume) = (k(s.gain), k(s.volume));
        let mut y = match self.nam.as_mut() {
            Some(n) => n.tick(x * (4.0 * gain - 2.0).exp2()) * n.trim * (4.0 * volume * volume),
            None if s.voicing < 0 => x * DI_GAIN * (4.0 * volume * volume),
            None => self.amp.tick(
                x,
                s.voicing,
                gain,
                k(s.bass),
                k(s.middle),
                k(s.treble),
                0.5,
                0.5,
                volume,
                if s.voicing >= 3 { 0.45 } else { 0.25 },
            ),
        };
        if let Some(c) = self.cab.as_mut() {
            y = c.tick(y);
        }
        if s.invert {
            y = -y;
        }
        self.align.push(y);
        let late = extra + s.delay as f32 * 1e-5 * self.fs;
        self.align.read(late.min((MAX_ALIGN - 2) as f32))
    }

    /// Mix the stereo main path with B's sample. Returns (left, right, |A|, |B|).
    pub(crate) fn mix(&mut self, l: f32, r: f32, b: f32) -> (f32, f32, f32, f32) {
        let t = self.targets();
        let [al, ar, bl, br]: [f32; 4] = std::array::from_fn(|i| self.gains[i].next(t[i]));
        let a_peak = (l * al).abs().max((r * ar).abs());
        let b_peak = (b * bl).abs().max((b * br).abs());
        (l * al + b * bl, r * ar + b * br, a_peak, b_peak)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cabinet_counts_towards_latency() {
        let latency = |voicing| {
            let s = Settings {
                voicing,
                ..Default::default()
            };
            Branch::new(48000.0, s, [true; 2], None, None).latency()
        };
        assert_eq!(latency(-1), 0.0);
        assert_eq!(latency(3), crate::conv::B as f32);
    }
}
