//! Insert chain: `pre` blocks run mono in front of the amp, the rest stereo between the
//! patch and the global stereo effects.
//! Build processors on the control thread. Live controls never rebuild a stage.
use crate::blocks::{Drive, Modulation, DRIVE_MODELS};
use crate::filters::{Fade, Smooth};
use crate::fx::{Comp, Echo, EqSlot, Verb, DELAY_TYPES, REVERB_TYPES};
use serde::{Deserialize, Serialize};

pub const LIMIT: usize = 4;
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Delay,
    Drive,
    Compressor,
    Eq,
    Modulation,
    Reverb,
}

#[derive(Clone, Copy)]
pub struct Control {
    pub label: &'static str,
    pub unit: &'static str,
    pub min: i32,
    pub max: i32,
    pub initial: i32,
}

impl Kind {
    pub fn controls(self) -> [Control; 3] {
        let c = |label, unit, min, max, initial| Control {
            label,
            unit,
            min,
            max,
            initial,
        };
        let pct = |label, initial| c(label, "%", 0, 100, initial);
        let band = |label| c(label, " dB", -12, 12, 0);
        match self {
            Self::Delay => [
                c("Time", " ms", 1, 2000, 375),
                c("Feedback", "%", 0, 95, 30),
                pct("Mix", 25),
            ],
            Self::Drive => [pct("Gain", 35), pct("Tone", 50), pct("Level", 45)],
            Self::Compressor => [
                c("Threshold", " dB", -60, 0, -18),
                c("Ratio", ":1", 1, 20, 4),
                c("Makeup", " dB", 0, 18, 3),
            ],
            Self::Eq => [band("Bass"), band("Mid"), band("Treble")],
            Self::Modulation => [
                c("Rate", " mHz", 50, 8000, 800),
                pct("Depth", 55),
                pct("Mix", 35),
            ],
            Self::Reverb => [
                c("Decay", " ms", 100, 10000, 1800),
                pct("Density", 65),
                pct("Mix", 20),
            ],
        }
    }

    pub fn models(self) -> &'static [(i32, &'static str)] {
        match self {
            Self::Delay => &DELAY_TYPES,
            Self::Drive => &[
                (0, DRIVE_MODELS[0]),
                (1, DRIVE_MODELS[1]),
                (2, DRIVE_MODELS[2]),
                (3, DRIVE_MODELS[3]),
                (4, DRIVE_MODELS[4]),
                (5, DRIVE_MODELS[5]),
                (6, DRIVE_MODELS[6]),
                (7, DRIVE_MODELS[7]),
                (8, DRIVE_MODELS[8]),
            ],
            Self::Compressor => &[(0, "Compressor")],
            Self::Eq => &[(0, "3-band EQ")],
            Self::Modulation => &[
                (0, "Chorus"),
                (1, "Flanger"),
                (2, "Phaser"),
                (3, "Tremolo"),
                (4, "Rotary"),
            ],
            Self::Reverb => &REVERB_TYPES,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub id: u32,
    pub enabled: bool,
    pub kind: Kind,
    pub model: i32,
    pub values: [i32; 3],
    /// in front of the amp instead of after the patch
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pre: bool,
}

impl Block {
    pub fn new(id: u32, kind: Kind) -> Self {
        Self {
            id,
            enabled: true,
            kind,
            model: kind.models()[0].0,
            values: kind.controls().map(|c| c.initial),
            pre: false,
        }
    }
    pub fn valid(&self) -> bool {
        self.id > 0
            && self.kind.models().iter().any(|m| m.0 == self.model)
            && self
                .kind
                .controls()
                .iter()
                .zip(self.values)
                .all(|(c, v)| (c.min..=c.max).contains(&v))
    }
}

enum Processor {
    Delay(Box<Echo>),
    Drive(Box<[Drive; 2]>),
    Compressor([Comp; 2]),
    Eq(Box<[EqSlot; 2]>),
    Modulation(Box<[Modulation; 2]>),
    Reverb(Box<Verb>),
}

struct Stage {
    config: Block,
    processor: Processor,
    fade: Fade,
    knobs: [Smooth; 3],
}

impl Stage {
    fn new(fs: f32, config: Block) -> Self {
        let processor = match config.kind {
            Kind::Delay => Processor::Delay(Box::new(Echo::new(fs))),
            Kind::Drive => Processor::Drive(Box::new(std::array::from_fn(|_| Drive::new(fs)))),
            Kind::Compressor => Processor::Compressor(std::array::from_fn(|_| Comp::new(fs))),
            Kind::Eq => Processor::Eq(Box::new(std::array::from_fn(|_| EqSlot::new(fs)))),
            Kind::Modulation => {
                Processor::Modulation(Box::new(std::array::from_fn(|_| Modulation::new(fs))))
            }
            Kind::Reverb => Processor::Reverb(Box::new(Verb::new(fs))),
        };
        let mut stage = Self {
            config,
            processor,
            fade: Fade::new(fs, config.enabled),
            knobs: config.values.map(|v| Smooth::new(v as f32, 20.0, fs)),
        };
        stage.configure(config);
        stage
    }

    fn configure(&mut self, config: Block) {
        self.config = config;
        let [a, b, c] = config.values.map(|v| v as f32);
        match &mut self.processor {
            Processor::Delay(e) => e.set(config.model, 0.0),
            Processor::Compressor(pair) => {
                for comp in pair {
                    comp.set(a, b, 10.0, 150.0, c, 0.0);
                }
            }
            Processor::Eq(pair) => {
                for eq in pair.iter_mut() {
                    eq.set(0, &[0.0, a, 850.0, 0.8, b, 2500.0, 1.0, 0.0, c, 0.0, 0.0]);
                }
            }
            Processor::Reverb(v) => v.set(config.model, a * 0.001, b * 0.01, 0.0, 0.0),
            _ => {}
        }
    }

    fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        let cfg = self.config;
        // Pedal processors expect instrument level. That is what arrives in front of the amp;
        // the post-amp bus runs about 20 dB above it.
        let (down, up) = if cfg.pre { (1.0, 1.0) } else { (0.1, 10.0) };
        let f = self.fade.next(cfg.enabled);
        let [a, b, c] = std::array::from_fn(|i| self.knobs[i].next(cfg.values[i] as f32));
        let (x, y) = match &mut self.processor {
            Processor::Delay(e) => {
                let (x, y) = e.tick(
                    l * f,
                    r * f,
                    cfg.values[0] as f32,
                    b * 0.01,
                    c * 0.01,
                    0.0,
                    1.0,
                    0.5,
                );
                return (l + x * f, r + y * f);
            }
            Processor::Reverb(v) => {
                let (x, y) = v.tick(l * f, r * f, 12.0, c * 0.01, 0.0);
                return (l + x * f, r + y * f);
            }
            Processor::Drive(pair) => {
                let run = |d: &mut Drive, x| {
                    d.tick(x * down, cfg.model, a * 0.01, b * 0.01, c * 0.01) * up
                };
                (run(&mut pair[0], l), run(&mut pair[1], r))
            }
            Processor::Compressor(pair) => {
                (pair[0].tick(l * down) * up, pair[1].tick(r * down) * up)
            }
            Processor::Eq(pair) => (pair[0].tick(l), pair[1].tick(r)),
            Processor::Modulation(pair) => {
                let x = pair[0].tick(l, cfg.model, a * 0.001, b * 0.01, c * 0.01).0;
                let y = pair[1].tick(r, cfg.model, a * 0.001, b * 0.01, c * 0.01).1;
                // Tremolo and rotary supply a fully wet output.
                if matches!(cfg.model, 3 | 4) {
                    return (l + f * c * 0.01 * (x - l), r + f * c * 0.01 * (y - r));
                }
                (x, y)
            }
        };
        (l + f * (x - l), r + f * (y - r))
    }
}

#[derive(Default)]
pub struct Rack(Vec<Stage>);

impl Rack {
    pub fn prepare(fs: f32, blocks: &[Block]) -> Self {
        assert!(blocks.len() <= LIMIT && blocks.iter().all(Block::valid));
        Self(blocks.iter().map(|&b| Stage::new(fs, b)).collect())
    }

    pub(crate) fn edit(&mut self, value: Block) {
        if let Some(s) = self.0.iter_mut().find(|s| s.config.id == value.id) {
            if value.valid()
                && value.kind == s.config.kind
                && value.model == s.config.model
                && value.pre == s.config.pre
            {
                s.configure(value);
            }
        }
    }

    /// The blocks in front of the (mono) amp.
    pub(crate) fn tick_pre(&mut self, mut x: f32) -> f32 {
        for s in self.0.iter_mut().filter(|s| s.config.pre) {
            let (l, r) = s.tick(x, x);
            x = 0.5 * (l + r);
        }
        x
    }

    pub(crate) fn tick(&mut self, mut l: f32, mut r: f32) -> (f32, f32) {
        for s in self.0.iter_mut().filter(|s| !s.config.pre) {
            (l, r) = s.tick(l, r);
        }
        (l, r)
    }

    pub(crate) fn reset(&mut self) {
        for s in &mut self.0 {
            match &mut s.processor {
                Processor::Delay(e) => e.reset(),
                Processor::Reverb(v) => v.reset(),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_delays_have_independent_repeats_and_feed_each_other() {
        let delay = |id, ms| Block {
            values: [ms, 0, 100],
            ..Block::new(id, Kind::Delay)
        };
        let mut rack = Rack::prepare(48000.0, &[delay(1, 50), delay(2, 80)]);
        let mut output = vec![0.0; 7000];
        for (i, y) in output.iter_mut().enumerate() {
            let (left, right) = rack.tick(if i == 0 { 1.0 } else { 0.0 }, 0.0);
            *y = left;
            assert_eq!(right, 0.0);
        }
        for ms in [50, 80, 130] {
            let offset = ms * 48;
            assert!(
                output[offset - 2..offset + 12]
                    .iter()
                    .any(|x| x.abs() > 0.1),
                "missing echo at {ms} ms"
            );
        }
        assert!(output[1..2398].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn a_pre_block_runs_only_in_front_of_the_amp() {
        let drive = Block {
            pre: true,
            ..Block::new(1, Kind::Drive)
        };
        let mut rack = Rack::prepare(48000.0, &[drive]);
        let mut delta = 0.0;
        for i in 0..4000 {
            let x = 0.1 * (i as f32 * 0.111).sin();
            assert_eq!(rack.tick(x, x), (x, x));
            delta += (rack.tick_pre(x) - x).abs();
        }
        assert!(delta / 4000.0 > 0.001);
    }

    #[test]
    fn every_model_is_finite_and_bypasses_both_channels() {
        for kind in [
            Kind::Delay,
            Kind::Drive,
            Kind::Compressor,
            Kind::Eq,
            Kind::Modulation,
            Kind::Reverb,
        ] {
            for &(model, name) in kind.models() {
                let mut block = Block {
                    model,
                    ..Block::new(1, kind)
                };
                let mut rack = Rack::prepare(48000.0, &[block]);
                for i in 0..6000 {
                    if i == 1000 {
                        block.values = kind.controls().map(|c| c.max);
                        rack.edit(block);
                    }
                    if i == 5000 {
                        block.enabled = false;
                        rack.edit(block);
                    }
                    let (l, r) = ((i as f32 * 0.071).sin(), (i as f32 * 0.03).cos());
                    let (a, b) = rack.tick(l, r);
                    assert!(a.is_finite() && b.is_finite(), "{name}");
                    if i > 5500 {
                        assert_eq!((a, b), (l, r), "{name}");
                    }
                }
            }
        }
    }

    #[test]
    fn eq_before_drive_and_after_drive_sound_different() {
        let eq = Block {
            values: [0, 12, 0],
            ..Block::new(1, Kind::Eq)
        };
        let drive = Block::new(2, Kind::Drive);
        let mut pre = Rack::prepare(48000.0, &[eq, drive]);
        let mut post = Rack::prepare(48000.0, &[drive, eq]);
        let mut delta = 0.0;
        for i in 0..8000 {
            let input = (i as f32 * 0.111).sin();
            let a = pre.tick(input, 0.0);
            let b = post.tick(input, 0.0);
            assert_eq!(a.1, 0.0);
            assert_eq!(b.1, 0.0);
            delta += (a.0 - b.0).abs();
        }
        assert!(delta / 8000.0 > 0.01);
    }
}
