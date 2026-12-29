//! haze-dsp — standalone guitar amp + multi-FX engine.
//!
//! IN → GATE → [COMP · EQ · MOD pre] → DRIVE → AMP → CAB/IR → [COMP · EQ post] → MOD →
//! DELAY → DELAY 2 → REVERB → LIMITER → OUT
//!
//! Real-time rules: the audio callback never allocates, never locks, never frees. Parameters
//! are atomics (`params`), large objects travel through SPSC rings (`chain::Cmd` / `Trash`).

pub mod amps;
pub mod asio;
pub mod blocks;
pub mod board;
pub mod cabfind;
pub mod chain;
pub mod conv;
pub mod desk;
pub mod di;
pub mod dual;
pub mod effects;
pub mod engine;
pub mod filters;
pub mod fx;
pub mod fxunit;
mod io;
pub mod nam;
pub mod params;
pub mod pcfx;
pub mod practice;
pub mod rack;
pub mod recorder;
pub mod room;
pub mod stock;
pub mod tonematch;
pub mod tonestack;
pub mod tuner;

pub use board::{Fork, Fx, Host, PathMix, Route, Seg, Split, Twin, Unit, SPLITS, TWINS};
pub use chain::{render_offline, write_wav, Chain, Cmd};
pub use engine::{list_devices, Config, DeviceInfo, Engine, Info};
pub use params::{EqKey, Meters, Params, P};
pub use practice::{LoopAction, LoopState};
pub use recorder::{Studio, Transport};
pub use tuner::{Pitch, Tuner};
