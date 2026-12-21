//! Neural Amp Modeler captures (`.nam`) as the AMP stage, in plain Rust.
//!
//! A `.nam` file is JSON: `architecture` ("WaveNet", "LSTM" or the A2 "SlimmableContainer"),
//! `config`, a flat `weights` array, `sample_rate`, `metadata`. The layout follows
//! NeuralAmpModelerCore (sdatkinson/NeuralAmpModelerCore, `NAM/wavenet/model.cpp`, `NAM/lstm.cpp`, `NAM/dsp.cpp`):
//!
//! * Conv1D weights are `[out][in][tap]` then the bias; tap `K-1` is the current sample, tap 0
//!   lies `(K-1)·dilation` samples back. Conv1x1 weights are `[out][in]` then the bias.
//! * WaveNet: per layer array a rechannel 1x1 (no bias), per layer the dilated conv (bias), the
//!   input mixin from the raw input (no bias), the layer 1x1 (bias, if active), the head 1x1
//!   (bias, if active); then the head rechannel conv; the last weight is the head scale.
//!   Layer: `z = conv(x) + mixin(cond)`, activation (gated: `act(top) · sigmoid(bottom)`),
//!   head += `head1x1(a)` or `a`, next layer gets `x + layer1x1(a)`. Array 0 takes the input,
//!   array i the residual output of array i-1 and starts its head sum from array i-1's head.
//! * LSTM: per layer `W` (4H × (in+H), rows i f g o, columns `[x, h]`), `b`, initial `h`, `c`;
//!   then the head weight (H) and bias.
//!
//! Supported: standard WaveNet ("A1": standard / lite / feather / nano), the generic WaveNet
//! keys of the newer core (bottleneck, per-layer kernel sizes and activations, gating modes,
//! head 1x1, head kernel) with groups = 1 and no FiLM / post-stack head, and LSTM. An A2
//! SlimmableContainer file is played by its largest submodel; `slimmable` inside a WaveNet
//! config is still refused.
//! Anything else is refused with a reason, never guessed.
//!
//! Real time: everything is allocated in [`NamAmp::load`]; [`NamAmp::tick`] only reads and
//! writes those buffers. Tanh uses NAM's own rational `fast_tanh`, as the NAM plugin does.

use serde_json::Value;

// ------------------------------------------------------------------ activations

#[inline]
pub fn fast_tanh(x: f32) -> f32 {
    let ax = x.abs();
    let x2 = x * x;
    (x * (2.455_507_5 + 2.455_507_5 * ax + (0.893_229_85 + 0.821_226_7 * ax) * x2))
        / (2.445_066_3 + (2.445_066_3 + x2) * (x + 0.814_642_73 * x * ax).abs())
}

#[inline]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Tanh,
    HardTanh,
    Relu,
    Leaky(f32),
    LeakyHardTanh {
        lo: f32,
        hi: f32,
        lo_s: f32,
        hi_s: f32,
    },
    Sigmoid,
    Silu,
    HardSwish,
    SoftSign,
    Identity,
}

impl Act {
    fn parse(v: &Value) -> Result<Act, String> {
        let (name, obj) = match v {
            Value::String(s) => (s.as_str(), None),
            Value::Object(o) => (
                o.get("type")
                    .or(o.get("name"))
                    .and_then(Value::as_str)
                    .ok_or("activation object without a type")?,
                Some(o),
            ),
            Value::Null => return Ok(Act::Identity),
            _ => return Err(format!("activation {v}")),
        };
        let f = |k: &str, d: f32| {
            obj.and_then(|o| o.get(k))
                .and_then(Value::as_f64)
                .map(|x| x as f32)
                .unwrap_or(d)
        };
        Ok(match name {
            "Tanh" | "Fasttanh" => Act::Tanh,
            "Hardtanh" => Act::HardTanh,
            "ReLU" => Act::Relu,
            "LeakyReLU" => Act::Leaky(f("negative_slope", 0.01)),
            // one slope only; per-channel slopes are not supported
            "PReLU" if obj.and_then(|o| o.get("negative_slopes")).is_none() => {
                Act::Leaky(f("negative_slope", 0.01))
            }
            "LeakyHardtanh" | "LeakyHardTanh" => Act::LeakyHardTanh {
                lo: f("min_val", -1.0),
                hi: f("max_val", 1.0),
                lo_s: f("min_slope", 0.01),
                hi_s: f("max_slope", 0.01),
            },
            "Sigmoid" => Act::Sigmoid,
            "SiLU" => Act::Silu,
            "Hardswish" => Act::HardSwish,
            "Softsign" => Act::SoftSign,
            other => return Err(format!("activation {other} not supported")),
        })
    }

    #[inline]
    fn f(self, x: f32) -> f32 {
        match self {
            Act::Tanh => fast_tanh(x),
            Act::HardTanh => x.clamp(-1.0, 1.0),
            Act::Relu => x.max(0.0),
            Act::Leaky(s) => {
                if x > 0.0 {
                    x
                } else {
                    s * x
                }
            }
            Act::LeakyHardTanh { lo, hi, lo_s, hi_s } => {
                if x < lo {
                    (x - lo) * lo_s + lo
                } else if x > hi {
                    (x - hi) * hi_s + hi
                } else {
                    x
                }
            }
            Act::Sigmoid => sigmoid(x),
            Act::Silu => x * sigmoid(x),
            Act::HardSwish => x * (x + 3.0).clamp(0.0, 6.0) / 6.0,
            Act::SoftSign => x / (1.0 + x.abs()),
            Act::Identity => x,
        }
    }

    #[inline]
    fn apply(self, v: &mut [f32]) {
        if self == Act::Tanh {
            // the common case, kept free of the match so it vectorises
            v.iter_mut().for_each(|x| *x = fast_tanh(*x));
        } else {
            v.iter_mut().for_each(|x| *x = self.f(*x));
        }
    }
}

// ------------------------------------------------------------------ weights

struct Reader<'a> {
    w: &'a [f32],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[f32], String> {
        let s = self
            .w
            .get(self.at..self.at + n)
            .ok_or_else(|| format!("weights end early ({} values)", self.w.len()))?;
        self.at += n;
        Ok(s)
    }
}

/// `y += Σ_i x[i] · w[i·N .. (i+1)·N]` with `N` known at compile time: the accumulator stays
/// in registers for the whole sum.
#[inline(always)]
fn axpy_n<const N: usize>(y: &mut [f32], x: &[f32], w: &[f32]) {
    let Ok(y) = <&mut [f32; N]>::try_from(y) else {
        return;
    };
    let mut acc = *y;
    for (&xi, col) in x.iter().zip(w.chunks_exact(N)) {
        for o in 0..N {
            acc[o] += xi * col[o];
        }
    }
    *y = acc;
}

/// `y += Wᵀx` for a `[in][out]` block; NAM widths get a fixed-size loop.
#[inline]
fn axpy(y: &mut [f32], x: &[f32], w: &[f32]) {
    match y.len() {
        1 => axpy_n::<1>(y, x, w),
        2 => axpy_n::<2>(y, x, w),
        3 => axpy_n::<3>(y, x, w),
        4 => axpy_n::<4>(y, x, w),
        6 => axpy_n::<6>(y, x, w),
        8 => axpy_n::<8>(y, x, w),
        12 => axpy_n::<12>(y, x, w),
        16 => axpy_n::<16>(y, x, w),
        24 => axpy_n::<24>(y, x, w),
        32 => axpy_n::<32>(y, x, w),
        n => {
            for (&xi, col) in x.iter().zip(w.chunks_exact(n)) {
                for (yo, &wo) in y.iter_mut().zip(col) {
                    *yo += xi * wo;
                }
            }
        }
    }
}

/// Dense map `cin → cout` over `k` taps, stored `[tap][in][out]` so one input value scales a
/// contiguous output column (`y += x[i] · w[..]`): vectorises without reordering sums.
struct Conv {
    cin: usize,
    cout: usize,
    k: usize,
    dil: usize,
    w: Vec<f32>,
    b: Vec<f32>,
}

impl Conv {
    /// Read `[out][in][tap]` (+ bias) from the file order.
    fn read(
        r: &mut Reader,
        cin: usize,
        cout: usize,
        k: usize,
        dil: usize,
        bias: bool,
    ) -> Result<Conv, String> {
        let src = r.take(cout * cin * k)?;
        let mut w = vec![0f32; cout * cin * k];
        for o in 0..cout {
            for i in 0..cin {
                for t in 0..k {
                    w[(t * cin + i) * cout + o] = src[(o * cin + i) * k + t];
                }
            }
        }
        let b = if bias {
            r.take(cout)?.to_vec()
        } else {
            vec![0.0; cout]
        };
        Ok(Conv {
            cin,
            cout,
            k,
            dil,
            w,
            b,
        })
    }

    /// History (in samples) this conv looks back.
    fn reach(&self) -> usize {
        (self.k - 1) * self.dil
    }

    /// `y = b + Σ_t W_t · hist(t)`; `hist` holds the input frames, `cin` wide, ring `mask`.
    #[inline]
    fn run(&self, hist: &[f32], pos: usize, mask: usize, y: &mut [f32]) {
        y.copy_from_slice(&self.b);
        for t in 0..self.k {
            let lag = (self.k - 1 - t) * self.dil;
            let at = ((pos.wrapping_sub(lag)) & mask) * self.cin;
            let x = &hist[at..at + self.cin];
            axpy(
                y,
                x,
                &self.w[t * self.cin * self.cout..(t + 1) * self.cin * self.cout],
            );
        }
    }

    /// 1x1 on one frame.
    #[inline]
    fn run1(&self, x: &[f32], y: &mut [f32]) {
        y.copy_from_slice(&self.b);
        axpy(y, x, &self.w);
    }
}

/// Input history of one conv: `len` frames of `width` values, len a power of two.
struct Ring {
    buf: Vec<f32>,
    width: usize,
    mask: usize,
    pos: usize,
}

impl Ring {
    fn new(width: usize, reach: usize) -> Ring {
        let len = (reach + 1).next_power_of_two();
        Ring {
            buf: vec![0.0; len * width],
            width,
            mask: len - 1,
            pos: 0,
        }
    }
    #[inline]
    fn push(&mut self, x: &[f32]) {
        self.pos = (self.pos + 1) & self.mask;
        let at = self.pos * self.width;
        self.buf[at..at + self.width].copy_from_slice(x);
    }
    fn clear(&mut self) {
        self.buf.iter_mut().for_each(|x| *x = 0.0);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Gate {
    None,
    Gated(Act),
    Blended(Act),
}

struct Layer {
    conv: Conv,
    hist: Ring,
    /// condition (raw input, 1 channel) → conv output width, no bias
    mixin: Vec<f32>,
    act: Act,
    gate: Gate,
    bott: usize,
    l1x1: Option<Conv>,
    h1x1: Option<Conv>,
}

struct Array {
    rechannel: Conv,
    layers: Vec<Layer>,
    head: Conv,
    head_hist: Ring,
    channels: usize,
    head_in: usize,
}

struct WaveNet {
    arrays: Vec<Array>,
    head_scale: f32,
    // scratch, sized at load
    x: Vec<f32>,
    nx: Vec<f32>,
    z: Vec<f32>,
    l: Vec<f32>,
    hsum: Vec<f32>,
    hout: Vec<f32>,
    hl: Vec<f32>,
}

fn usize_of(v: &Value, k: &str) -> Result<usize, String> {
    v[k].as_u64()
        .map(|x| x as usize)
        .ok_or_else(|| format!("config: {k} missing"))
}

/// A key that holds one value for all layers, or a list with one per layer.
fn per_layer(v: &Value, n: usize) -> Vec<&Value> {
    match v {
        Value::Array(a) if a.len() == n => a.iter().collect(),
        other => vec![other; n],
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Object(o) => o.get("active").and_then(Value::as_bool).unwrap_or(true),
        _ => true,
    }
}

impl WaveNet {
    fn build(cfg: &Value, w: &[f32]) -> Result<WaveNet, String> {
        for k in ["condition_dsp", "slimmable"] {
            if truthy(&cfg[k]) {
                return Err(format!("WaveNet with {k} is not supported"));
            }
        }
        if !cfg["head"].is_null() {
            return Err("WaveNet with a post-stack head is not supported".into());
        }
        if cfg["in_channels"].as_u64().unwrap_or(1) != 1 {
            return Err("WaveNet with more than one input channel".into());
        }
        let specs = cfg["layers"].as_array().ok_or("config: layers missing")?;
        let mut r = Reader { w, at: 0 };
        let mut arrays = vec![];
        let mut prev_head = 0;
        for (ai, s) in specs.iter().enumerate() {
            for k in [
                "conv_pre_film",
                "conv_post_film",
                "input_mixin_pre_film",
                "input_mixin_post_film",
                "activation_pre_film",
                "activation_post_film",
                "layer1x1_post_film",
                "head1x1_post_film",
            ] {
                if truthy(&s[k]) {
                    return Err(format!("WaveNet with FiLM ({k}) is not supported"));
                }
            }
            for k in ["groups_input", "groups_input_mixin"] {
                if s[k].as_u64().unwrap_or(1) != 1 {
                    return Err(format!(
                        "WaveNet with grouped convolutions ({k}) is not supported"
                    ));
                }
            }
            let cin = usize_of(s, "input_size")?;
            let cond = usize_of(s, "condition_size")?;
            if cond != 1 {
                return Err("WaveNet condition_size other than 1".into());
            }
            let ch = usize_of(s, "channels")?;
            let bott = s["bottleneck"].as_u64().map(|x| x as usize).unwrap_or(ch);
            let dil: Vec<usize> = s["dilations"]
                .as_array()
                .ok_or("config: dilations missing")?
                .iter()
                .filter_map(Value::as_u64)
                .map(|x| x as usize)
                .collect();
            let n = dil.len();
            let ks: Vec<usize> = match (&s["kernel_sizes"], s["kernel_size"].as_u64()) {
                (Value::Array(a), _) if a.len() == n => a
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|x| x as usize)
                    .collect(),
                (_, Some(k)) => vec![k as usize; n],
                _ => return Err("config: kernel_size missing".into()),
            };
            let acts: Vec<Act> = per_layer(&s["activation"], n)
                .into_iter()
                .map(Act::parse)
                .collect::<Result<_, _>>()?;
            let seconds: Vec<Act> = per_layer(&s["secondary_activation"], n)
                .into_iter()
                .map(|a| {
                    if a.is_null() {
                        Ok(Act::Sigmoid)
                    } else {
                        Act::parse(a)
                    }
                })
                .collect::<Result<_, _>>()?;
            let gates: Vec<Gate> = match &s["gating_mode"] {
                Value::Null => seconds
                    .iter()
                    .map(|&second| {
                        if s["gated"].as_bool().unwrap_or(false) {
                            Gate::Gated(second)
                        } else {
                            Gate::None
                        }
                    })
                    .collect(),
                g => per_layer(g, n)
                    .into_iter()
                    .zip(&seconds)
                    .map(|(m, &second)| match m.as_str().unwrap_or("none") {
                        "gated" => Ok(Gate::Gated(second)),
                        "blended" => Ok(Gate::Blended(second)),
                        "none" => Ok(Gate::None),
                        o => Err(format!("gating_mode {o}")),
                    })
                    .collect::<Result<_, _>>()?,
            };
            let l1 = &s["layer1x1"];
            let l1_on = l1.is_null() || truthy(l1);
            let h1 = &s["head1x1"];
            let h1_on = truthy(h1);
            for g in [&l1["groups"], &h1["groups"]] {
                if g.as_u64().unwrap_or(1) != 1 {
                    return Err("WaveNet with grouped 1x1 is not supported".into());
                }
            }
            let h1_out = if h1_on {
                usize_of(h1, "out_channels")?
            } else {
                bott
            };
            let (head_size, head_k, head_dil, head_bias) = match &s["head"] {
                Value::Object(_) => (
                    usize_of(&s["head"], "out_channels")?,
                    s["head"]["kernel_size"].as_u64().unwrap_or(1) as usize,
                    s["head"]["head_dilation"].as_u64().unwrap_or(1) as usize,
                    s["head"]["bias"].as_bool().unwrap_or(false),
                ),
                _ => (
                    usize_of(s, "head_size")?,
                    1,
                    1,
                    s["head_bias"].as_bool().unwrap_or(false),
                ),
            };
            if ai > 0 && prev_head != h1_out {
                return Err(format!(
                    "layer array {ai}: head width {h1_out} after a head of {prev_head}"
                ));
            }
            if (ai == 0 && cin != 1)
                || (ai > 0 && cin != arrays.last().map(|a: &Array| a.channels).unwrap_or(0))
            {
                return Err(format!("layer array {ai}: input_size {cin} does not match"));
            }
            let rechannel = Conv::read(&mut r, cin, ch, 1, 1, false)?;
            let mut layers = vec![];
            for j in 0..n {
                let zc = if gates[j] == Gate::None {
                    bott
                } else {
                    2 * bott
                };
                let conv = Conv::read(&mut r, ch, zc, ks[j].max(1), dil[j].max(1), true)?;
                let mixin = r.take(zc * cond)?.to_vec();
                let l1x1 = if l1_on {
                    Some(Conv::read(&mut r, bott, ch, 1, 1, true)?)
                } else {
                    None
                };
                let h1x1 = if h1_on {
                    Some(Conv::read(&mut r, bott, h1_out, 1, 1, true)?)
                } else {
                    None
                };
                let hist = Ring::new(ch, conv.reach());
                layers.push(Layer {
                    conv,
                    hist,
                    mixin,
                    act: acts[j],
                    gate: gates[j],
                    bott,
                    l1x1,
                    h1x1,
                });
            }
            let head = Conv::read(
                &mut r,
                h1_out,
                head_size,
                head_k.max(1),
                head_dil.max(1),
                head_bias,
            )?;
            let head_hist = Ring::new(h1_out, head.reach());
            arrays.push(Array {
                rechannel,
                layers,
                head,
                head_hist,
                channels: ch,
                head_in: h1_out,
            });
            prev_head = head_size;
        }
        if prev_head != 1 {
            return Err(format!("WaveNet ends in {prev_head} channels, expected 1"));
        }
        let head_scale = *r.take(1)?.first().unwrap_or(&1.0);
        if r.at != w.len() {
            return Err(format!("weights: {} values left over", w.len() - r.at));
        }
        let wide = arrays
            .iter()
            .flat_map(|a| [a.channels, a.head_in, a.head.cout])
            .chain(
                arrays
                    .iter()
                    .flat_map(|a| a.layers.iter().map(|l| 2 * l.bott)),
            )
            .max()
            .unwrap_or(1);
        let v = || vec![0f32; wide];
        Ok(WaveNet {
            arrays,
            head_scale,
            x: v(),
            nx: v(),
            z: v(),
            l: v(),
            hsum: v(),
            hout: v(),
            hl: v(),
        })
    }

    fn reach(&self) -> usize {
        self.arrays
            .iter()
            .map(|a| a.head.reach() + a.layers.iter().map(|l| l.conv.reach()).sum::<usize>())
            .sum()
    }

    #[inline]
    fn tick(&mut self, input: f32) -> f32 {
        let WaveNet {
            arrays,
            head_scale,
            x,
            nx,
            z,
            l,
            hsum,
            hout,
            hl,
        } = self;
        let mut head_w = 0;
        for (ai, a) in arrays.iter_mut().enumerate() {
            let ch = a.channels;
            // array input: the raw sample, or the previous array's residual stream
            if ai == 0 {
                a.rechannel.run1(&[input], &mut nx[..ch]);
            } else {
                let cin = a.rechannel.cin;
                a.rechannel.run1(&x[..cin], &mut nx[..ch]);
            }
            x[..ch].copy_from_slice(&nx[..ch]);
            // head sum: zero, or the previous array's head output
            let hw = a.head_in;
            if ai == 0 {
                hsum[..hw].iter_mut().for_each(|v| *v = 0.0);
            } else {
                hsum[..hw].copy_from_slice(&hout[..head_w]);
            }
            for ly in a.layers.iter_mut() {
                ly.hist.push(&x[..ch]);
                let zc = ly.conv.cout;
                ly.conv
                    .run(&ly.hist.buf, ly.hist.pos, ly.hist.mask, &mut z[..zc]);
                for (zi, m) in z[..zc].iter_mut().zip(&ly.mixin) {
                    *zi += m * input;
                }
                let b = ly.bott;
                match ly.gate {
                    Gate::None => ly.act.apply(&mut z[..b]),
                    Gate::Gated(g) => {
                        for c in 0..b {
                            z[c] = ly.act.f(z[c]) * g.f(z[c + b]);
                        }
                    }
                    Gate::Blended(g) => {
                        for c in 0..b {
                            let al = g.f(z[c + b]);
                            z[c] = al * ly.act.f(z[c]) + (1.0 - al) * z[c];
                        }
                    }
                }
                match &ly.h1x1 {
                    Some(h) => {
                        h.run1(&z[..b], &mut hl[..h.cout]);
                        hsum[..hw]
                            .iter_mut()
                            .zip(&hl[..hw])
                            .for_each(|(s, v)| *s += v);
                    }
                    None => hsum[..hw]
                        .iter_mut()
                        .zip(&z[..b])
                        .for_each(|(s, v)| *s += v),
                }
                if let Some(l1) = &ly.l1x1 {
                    l1.run1(&z[..b], &mut l[..ch]);
                    x[..ch].iter_mut().zip(&l[..ch]).for_each(|(s, v)| *s += v);
                }
            }
            a.head_hist.push(&hsum[..hw]);
            head_w = a.head.cout;
            a.head.run(
                &a.head_hist.buf,
                a.head_hist.pos,
                a.head_hist.mask,
                &mut hout[..head_w],
            );
        }
        *head_scale * hout[0]
    }

    fn reset(&mut self) {
        for a in &mut self.arrays {
            a.head_hist.clear();
            a.layers.iter_mut().for_each(|l| l.hist.clear());
        }
    }
}

struct LstmLayer {
    cin: usize,
    /// `[in + H][4H]` (transposed from the file's row-major `[4H][in + H]`)
    w: Vec<f32>,
    b: Vec<f32>,
    h0: Vec<f32>,
    c0: Vec<f32>,
    h: Vec<f32>,
    c: Vec<f32>,
}

struct Lstm {
    hidden: usize,
    layers: Vec<LstmLayer>,
    head_w: Vec<f32>,
    head_b: f32,
    gates: Vec<f32>,
    xin: Vec<f32>,
}

impl Lstm {
    fn build(cfg: &Value, w: &[f32]) -> Result<Lstm, String> {
        let n = usize_of(cfg, "num_layers")?;
        let hd = usize_of(cfg, "hidden_size")?;
        let input = usize_of(cfg, "input_size")?;
        if input != 1 || cfg["out_channels"].as_u64().unwrap_or(1) != 1 {
            return Err("LSTM with more than one input or output channel".into());
        }
        let mut r = Reader { w, at: 0 };
        let mut layers = vec![];
        for l in 0..n {
            let cin = if l == 0 { input } else { hd };
            let cols = cin + hd;
            let src = r.take(4 * hd * cols)?;
            let mut wt = vec![0f32; 4 * hd * cols];
            for row in 0..4 * hd {
                for col in 0..cols {
                    wt[col * 4 * hd + row] = src[row * cols + col];
                }
            }
            let b = r.take(4 * hd)?.to_vec();
            let h0 = r.take(hd)?.to_vec();
            let c0 = r.take(hd)?.to_vec();
            layers.push(LstmLayer {
                cin,
                w: wt,
                b,
                h: h0.clone(),
                c: c0.clone(),
                h0,
                c0,
            });
        }
        let head_w = r.take(hd)?.to_vec();
        let head_b = r.take(1)?[0];
        if r.at != w.len() {
            return Err(format!("weights: {} values left over", w.len() - r.at));
        }
        Ok(Lstm {
            hidden: hd,
            layers,
            head_w,
            head_b,
            gates: vec![0.0; 4 * hd],
            xin: vec![0.0; hd.max(1)],
        })
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let hd = self.hidden;
        let Lstm {
            layers, gates, xin, ..
        } = self;
        xin[0] = x;
        for ly in layers.iter_mut() {
            gates.copy_from_slice(&ly.b);
            let w4 = 4 * hd;
            axpy(gates, &xin[..ly.cin], &ly.w[..ly.cin * w4]);
            axpy(gates, &ly.h, &ly.w[ly.cin * w4..]);
            for j in 0..hd {
                let i = sigmoid(gates[j]);
                let f = sigmoid(gates[hd + j]);
                let g = fast_tanh(gates[2 * hd + j]);
                let o = sigmoid(gates[3 * hd + j]);
                ly.c[j] = f * ly.c[j] + i * g;
                ly.h[j] = o * fast_tanh(ly.c[j]);
            }
            xin[..hd].copy_from_slice(&ly.h);
        }
        let last = &layers[layers.len() - 1].h;
        self.head_b
            + last
                .iter()
                .zip(&self.head_w)
                .map(|(h, w)| h * w)
                .sum::<f32>()
    }

    fn reset(&mut self) {
        for l in &mut self.layers {
            l.h.copy_from_slice(&l.h0);
            l.c.copy_from_slice(&l.c0);
        }
    }
}

enum Net {
    WaveNet(WaveNet),
    Lstm(Lstm),
}

/// A parsed `.nam` model at its own sample rate.
pub struct NamModel {
    net: Net,
    pub sample_rate: f32,
    pub architecture: String,
    /// multiply-adds per sample (for the CPU report)
    pub macs: usize,
    /// `metadata.gear_type` contains a cabinet: the capture already has its speaker
    pub full_rig: bool,
    /// `metadata.loudness` (dB), when the trainer wrote it
    pub loudness: Option<f32>,
}

/// `metadata.gear_type` names a cabinet; `None` when the file has no gear_type.
fn gear_full_rig(meta: &Value) -> Option<bool> {
    meta["gear_type"]
        .as_str()
        .map(|g| g.contains("cab") || g == "full_rig")
}

impl NamModel {
    pub fn parse(json: &[u8]) -> Result<NamModel, String> {
        let v: Value = serde_json::from_slice(json).map_err(|e| format!(".nam: {e}"))?;
        Self::from_value(&v)
    }

    fn from_value(v: &Value) -> Result<NamModel, String> {
        let arch = v["architecture"]
            .as_str()
            .ok_or(".nam: no architecture")?
            .to_string();
        if arch == "SlimmableContainer" {
            return Self::from_container(v);
        }
        let weights: Vec<f32> = v["weights"]
            .as_array()
            .ok_or(".nam: no weights")?
            .iter()
            .map(|x| x.as_f64().unwrap_or(0.0) as f32)
            .collect();
        let cfg = &v["config"];
        let net = match arch.as_str() {
            "WaveNet" => Net::WaveNet(WaveNet::build(cfg, &weights)?),
            "LSTM" => Net::Lstm(Lstm::build(cfg, &weights)?),
            other => {
                return Err(format!(
                ".nam architecture {other} is not supported (WaveNet, LSTM, A2 SlimmableContainer)"
            ))
            }
        };
        let sample_rate = v["sample_rate"]
            .as_f64()
            .filter(|r| *r > 0.0)
            .unwrap_or(48000.0) as f32;
        let meta = &v["metadata"];
        let full_rig = gear_full_rig(meta).unwrap_or(false);
        let loudness = meta["loudness"].as_f64().map(|x| x as f32);
        let macs = match &net {
            Net::WaveNet(w) => w
                .arrays
                .iter()
                .map(|a| {
                    a.rechannel.w.len()
                        + a.head.w.len()
                        + a.layers
                            .iter()
                            .map(|l| {
                                l.conv.w.len()
                                    + l.mixin.len()
                                    + l.l1x1.as_ref().map_or(0, |c| c.w.len())
                                    + l.h1x1.as_ref().map_or(0, |c| c.w.len())
                            })
                            .sum::<usize>()
                })
                .sum(),
            Net::Lstm(l) => l.layers.iter().map(|y| y.w.len()).sum::<usize>() + l.head_w.len(),
        };
        Ok(NamModel {
            net,
            sample_rate,
            architecture: arch,
            macs,
            full_rig,
            loudness,
        })
    }

    /// A2 file: the submodel with the largest `max_value`, built like a plain `.nam`.
    fn from_container(v: &Value) -> Result<NamModel, String> {
        let sub = v["config"]["submodels"]
            .as_array()
            .into_iter()
            .flatten()
            .max_by(|a, b| {
                let key = |s: &Value| s["max_value"].as_f64().unwrap_or(f64::NEG_INFINITY);
                key(a).total_cmp(&key(b))
            })
            .ok_or(".nam SlimmableContainer has no submodels")?;
        let inner = &sub["model"];
        let mut m = Self::from_value(inner)?;
        m.architecture = format!("{} A2", m.architecture);
        if let Some(r) = v["sample_rate"].as_f64().filter(|r| *r > 0.0) {
            if !inner["sample_rate"].as_f64().is_some_and(|r| r > 0.0) {
                m.sample_rate = r as f32;
            }
        }
        if m.loudness.is_none() {
            m.loudness = v["metadata"]["loudness"].as_f64().map(|x| x as f32);
        }
        if let Some(r) = gear_full_rig(&v["metadata"]) {
            m.full_rig = r;
        }
        Ok(m)
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        match &mut self.net {
            Net::WaveNet(w) => w.tick(x),
            Net::Lstm(l) => l.tick(x),
        }
    }

    pub fn reset(&mut self) {
        match &mut self.net {
            Net::WaveNet(w) => w.reset(),
            Net::Lstm(l) => l.reset(),
        }
    }

    /// Samples until the state no longer depends on the start (WaveNet: receptive field;
    /// LSTM: half a second, as the core does).
    pub fn prewarm_len(&self) -> usize {
        match &self.net {
            Net::WaveNet(w) => w.reach() + 1,
            Net::Lstm(_) => (self.sample_rate * 0.5) as usize,
        }
    }

    pub fn prewarm(&mut self) {
        for _ in 0..self.prewarm_len() {
            self.tick(0.0);
        }
    }
}

// ------------------------------------------------------------------ rate conversion

/// 4-point, 3rd-order Hermite between `y1` and `y2` at `t` in 0..1.
#[inline]
fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + y1
}

/// Runs a model whose rate differs from the engine's: the input is interpolated onto the model
/// grid, the output back onto the engine grid (Hermite both ways, a few samples of latency).
/// Guitar amp captures are 48 kHz; at 48 kHz this is a straight pass.
struct Rate {
    /// model samples per engine sample
    r: f64,
    /// last 4 engine inputs (oldest first)
    xin: [f32; 4],
    /// next model sample, in engine-sample time (fractional), measured from `n`
    t_model: f64,
    /// model output history: last 16 values, newest at `yi`
    y: [f32; 16],
    yi: usize,
    /// model samples produced so far / engine samples consumed so far
    m: u64,
    n: u64,
    delay: f64,
}

impl Rate {
    fn new(fs_engine: f32, fs_model: f32) -> Rate {
        let r = fs_model as f64 / fs_engine as f64;
        Rate {
            r,
            xin: [0.0; 4],
            t_model: 0.0,
            y: [0.0; 16],
            yi: 0,
            m: 0,
            n: 0,
            delay: 2.0 + (3.0 / r).ceil(),
        }
    }

    #[inline]
    fn tick(&mut self, x: f32, model: &mut NamModel) -> f32 {
        self.xin = [self.xin[1], self.xin[2], self.xin[3], x];
        self.n += 1;
        // engine sample j = n-1 is in: xin holds x[j-3..=j]. Model samples whose time (in engine
        // samples, m / r) falls in (j-2, j-1] are interpolated between xin[1] and xin[2].
        let now = self.n as f64 - 2.0;
        while self.t_model <= now {
            let t = (self.t_model - (now - 1.0)) as f32;
            let u = hermite(
                self.xin[0],
                self.xin[1],
                self.xin[2],
                self.xin[3],
                t.clamp(0.0, 1.0),
            );
            let out = model.tick(u);
            self.yi = (self.yi + 1) & 15;
            self.y[self.yi] = out;
            self.m += 1;
            self.t_model = self.m as f64 / self.r;
        }
        // output for engine time j - delay: model index (j - delay) · r, whose four Hermite
        // neighbours are all computed by now (delay ≥ 1 + 3 / r)
        let te = (self.n as f64 - 1.0 - self.delay) * self.r;
        if te < 1.0 {
            return 0.0;
        }
        let k = te.floor();
        let frac = (te - k) as f32;
        let newest = self.m as f64 - 1.0;
        let back = |idx: f64| -> f32 {
            let d = (newest - idx).max(0.0) as usize;
            self.y[(self.yi + 16 - d.min(15)) & 15]
        };
        hermite(back(k - 1.0), back(k), back(k + 1.0), back(k + 2.0), frac)
    }
}

// ------------------------------------------------------------------ the AMP stage object

/// RMS the modelled amp (`blocks::Amp`: Crunch, every knob at noon) gives the first `n`
/// samples of `riff`, after built-in cab 1 when `cab`. Captures are levelled to it on load,
/// so switching between the modelled amp and a capture keeps the loudness, whatever the amp
/// model's own level becomes.
fn reference_rms(riff: &[f32], fs: f32, cab: bool) -> f32 {
    let mut amp = crate::blocks::Amp::new(fs);
    let mut c = crate::conv::Convolver::new(Box::new(crate::conv::IrSpectrum::new(
        &crate::conv::builtin_cab(1, fs),
        "ref",
    )));
    let mut sum = 0f64;
    for &x in riff {
        let mut y = amp.tick(x, 3, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.45);
        if cab {
            y = c.tick(y);
        }
        sum += (y * y) as f64;
    }
    (sum / riff.len().max(1) as f64).sqrt() as f32
}

/// A loaded capture, ready for the audio thread (`Cmd::SetNam`).
pub struct NamAmp {
    pub model: NamModel,
    rate: Option<Rate>,
    /// linear gain that matches the capture's output to the modelled amp's level
    pub trim: f32,
    pub name: String,
}

impl NamAmp {
    /// Parse, size every buffer, prewarm and level-match: all off the audio thread.
    pub fn load(path: &std::path::Path, fs: f32) -> Result<NamAmp, String> {
        NamAmp::load_with(path, fs, None)
    }

    /// `full_rig`: what the download's credit says about a cabinet in the capture, when the
    /// file's own `metadata.gear_type` is missing.
    pub fn load_with(
        path: &std::path::Path,
        fs: f32,
        full_rig: Option<bool>,
    ) -> Result<NamAmp, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut m = NamModel::parse(&bytes)?;
        if let Some(r) = full_rig {
            m.full_rig |= r;
        }
        NamAmp::from_model(m, fs, name)
    }

    pub fn from_model(model: NamModel, fs: f32, name: String) -> Result<NamAmp, String> {
        let rate = ((model.sample_rate - fs).abs() > 0.5).then(|| Rate::new(fs, model.sample_rate));
        let mut a = NamAmp {
            model,
            rate,
            trim: 1.0,
            name,
        };
        // loudness: one bar of the built-in riff through the capture and the modelled amp
        let riff = crate::di::builtin_riff(fs);
        let n = ((fs * 2.4) as usize).min(riff.len());
        a.model.prewarm();
        let mut sum = 0f64;
        for &x in riff.iter().take(n) {
            let y = a.tick(x);
            sum += (y * y) as f64;
        }
        let rms = (sum / n.max(1) as f64).sqrt() as f32;
        let target = reference_rms(&riff[..n], fs, a.model.full_rig);
        if rms.is_finite() && rms > 1e-6 {
            a.trim = (target / rms).clamp(1e-3, 1e3);
        } else if !rms.is_finite() {
            return Err("the model's output is not finite".into());
        }
        a.model.reset();
        a.model.prewarm();
        if let Some(r) = &mut a.rate {
            *r = Rate::new(fs, a.model.sample_rate);
        }
        Ok(a)
    }

    /// One sample, without the level trim (the chain applies `trim`).
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        match &mut self.rate {
            None => self.model.tick(x),
            Some(r) => r.tick(x, &mut self.model),
        }
    }

    /// Delay the resampler adds, in engine samples (0 at the capture's own rate).
    pub fn latency(&self) -> f32 {
        self.rate.as_ref().map_or(0.0, |r| r.delay as f32)
    }

    pub fn full_rig(&self) -> bool {
        self.model.full_rig
    }
}

// ------------------------------------------------------------------ benchmark

/// CPU time of the whole chain (DI riff source, default settings) for `seconds` of audio in
/// `block`-frame callbacks at `fs`, with `amp` as the AMP stage (None: the modelled amp).
/// Returns (seconds of CPU, seconds of audio).
pub fn bench_chain(amp: Option<NamAmp>, fs: f32, block: usize, seconds: f32) -> (f64, f64) {
    use crate::chain::{Chain, Cmd};
    use crate::params::{Meters, Params, P};
    use std::sync::Arc;
    let p = Arc::new(Params::default());
    p.set(P::Source, 1.0);
    p.set(P::NamOn, if amp.is_some() { 1.0 } else { 0.0 });
    let (mut chain, mut h) = Chain::new(fs, p, Arc::new(Meters::default()), None);
    if let Some(a) = amp {
        let _ = h.cmds.push(Cmd::SetNam(Some(Box::new(a))));
    }
    let silence = vec![0f32; block];
    let (mut l, mut r) = (vec![0f32; block], vec![0f32; block]);
    // one second to settle (first callback swaps the model in), then the timed run
    for _ in 0..(fs as usize / block) {
        chain.process(&silence, &mut l, &mut r);
    }
    let n = (seconds * fs) as usize / block;
    let t0 = std::time::Instant::now();
    for _ in 0..n {
        chain.process(&silence, &mut l, &mut r);
    }
    let cpu = t0.elapsed().as_secs_f64();
    std::hint::black_box(&l);
    (cpu, (n * block) as f64 / fs as f64)
}

// ------------------------------------------------------------------ test / benchmark models

/// A `.nam` JSON for a standard-shaped WaveNet ("A1") with `ch` channels in the first array
/// (second: ch / 2) and deterministic pseudo-random weights. Sizes as the NAM trainer names
/// them: standard 16, lite 12, feather 8, nano 4 (lite and smaller use 7 + 13 dilations).
pub fn synth_wavenet(ch: usize, seed: u32) -> String {
    let (d1, d2): (Vec<usize>, Vec<usize>) = if ch >= 16 {
        let d: Vec<usize> = (0..10).map(|i| 1 << i).collect();
        (d.clone(), d)
    } else {
        (
            (0..7).map(|i| 1 << i).collect(),
            [128, 256, 512, 1, 2, 4, 8, 16, 32, 64, 128, 256, 512].to_vec(),
        )
    };
    let h = ch / 2;
    let cfg = serde_json::json!({
        "layers": [
            {"input_size": 1, "condition_size": 1, "head_size": h, "channels": ch, "kernel_size": 3,
             "dilations": d1, "activation": "Tanh", "gated": false, "head_bias": false},
            {"input_size": ch, "condition_size": 1, "head_size": 1, "channels": h, "kernel_size": 3,
             "dilations": d2, "activation": "Tanh", "gated": false, "head_bias": true}
        ],
        "head": null,
        "head_scale": 0.02
    });
    let n1 = ch + d1.len() * (ch * ch * 3 + ch + ch + ch * ch + ch) + ch * h;
    let n2 = h * ch + d2.len() * (h * h * 3 + h + h + h * h + h) + h + 1;
    let mut s = seed.max(1);
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        (s as f32 / u32::MAX as f32 - 0.5) * 0.4
    };
    let mut w: Vec<f32> = (0..n1 + n2).map(|_| rnd()).collect();
    w.push(0.02);
    serde_json::json!({
        "version": "0.5.4", "architecture": "WaveNet", "config": cfg, "weights": w,
        "sample_rate": 48000, "metadata": {"gear_type": "amp", "name": format!("synthetic {ch}ch")}
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nam(arch: &str, cfg: Value, w: Vec<f32>) -> NamModel {
        let j = serde_json::json!({"version": "0.5.4", "architecture": arch, "config": cfg, "weights": w, "sample_rate": 48000});
        NamModel::parse(j.to_string().as_bytes()).unwrap()
    }

    fn container(subs: &[(f64, String)], meta: Value) -> Vec<u8> {
        let submodels: Vec<Value> = subs
            .iter()
            .map(|(mv, j)| {
                let mut m: Value = serde_json::from_str(j).unwrap();
                m["metadata"] = serde_json::json!({"loudness": -20.0 - mv});
                serde_json::json!({"max_value": mv, "model": m})
            })
            .collect();
        serde_json::json!({"version": "0.7.0", "architecture": "SlimmableContainer",
            "config": {"submodels": submodels}, "weights": [], "sample_rate": 44100, "metadata": meta})
        .to_string()
        .into_bytes()
    }

    fn run(m: &mut NamModel) -> Vec<f32> {
        (0..1500)
            .map(|i| m.tick(0.3 * (i as f32 * 0.07).sin()))
            .collect()
    }

    #[test]
    fn slimmable_container_plays_the_largest_submodel() {
        let small = synth_wavenet(4, 7);
        let big = synth_wavenet(8, 9);
        let meta = serde_json::json!({"gear_type": "full_rig", "loudness": -1.0});
        let mut want = NamModel::parse(big.as_bytes()).unwrap();
        let want = run(&mut want);
        for order in [
            vec![(0.5, small.clone()), (1.0, big.clone())],
            vec![(1.0, big.clone()), (0.5, small.clone())],
        ] {
            let mut m = NamModel::parse(&container(&order, meta.clone())).unwrap();
            assert_eq!(m.architecture, "WaveNet A2");
            assert_eq!(m.sample_rate, 48000.0);
            assert_eq!(run(&mut m), want);
        }
    }

    #[test]
    fn slimmable_container_metadata() {
        let subs = [(0.5, synth_wavenet(4, 7)), (1.0, synth_wavenet(8, 9))];
        let m = NamModel::parse(&container(
            &subs,
            serde_json::json!({"gear_type": "full_rig", "loudness": -1.0}),
        ))
        .unwrap();
        assert_eq!(m.loudness, Some(-21.0));
        assert!(m.full_rig);
        let m =
            NamModel::parse(&container(&subs, serde_json::json!({"gear_type": "amp"}))).unwrap();
        assert!(!m.full_rig);
    }

    #[test]
    fn slimmable_container_full_rig_from_submodel_gear_type() {
        let mut sub: Value = serde_json::from_str(&synth_wavenet(4, 7)).unwrap();
        sub["metadata"] = serde_json::json!({"gear_type": "amp_cab"});
        let j = serde_json::json!({"architecture": "SlimmableContainer",
            "config": {"submodels": [{"max_value": 1.0, "model": sub}]},
            "sample_rate": 48000, "metadata": {}});
        let m = NamModel::parse(j.to_string().as_bytes()).unwrap();
        assert!(m.full_rig);
        sub["metadata"] = serde_json::json!({"gear_type": "amp"});
        let j = serde_json::json!({"architecture": "SlimmableContainer",
            "config": {"submodels": [{"max_value": 1.0, "model": sub}]},
            "sample_rate": 48000, "metadata": {}});
        assert!(!NamModel::parse(j.to_string().as_bytes()).unwrap().full_rig);
    }

    #[test]
    fn slimmable_container_falls_back_to_container_fields() {
        let mut sub: Value = serde_json::from_str(&synth_wavenet(4, 7)).unwrap();
        sub.as_object_mut().unwrap().remove("sample_rate");
        sub.as_object_mut().unwrap().remove("metadata");
        let j = serde_json::json!({"architecture": "SlimmableContainer",
            "config": {"submodels": [{"max_value": 1.0, "model": sub}]},
            "sample_rate": 44100, "metadata": {"loudness": -7.5}});
        let m = NamModel::parse(j.to_string().as_bytes()).unwrap();
        assert_eq!(m.loudness, Some(-7.5));
        assert_eq!(m.sample_rate, 44100.0);
    }

    #[test]
    fn slimmable_container_without_submodels_is_an_error() {
        let e = NamModel::parse(&container(&[], serde_json::json!({})))
            .err()
            .unwrap();
        assert!(e.contains("no submodels"), "{e}");
        let j = r#"{"architecture":"SlimmableContainer","config":{},"weights":[]}"#;
        assert!(NamModel::parse(j.as_bytes()).is_err());
    }

    #[derive(Clone, Copy)]
    enum Secondary {
        Absent,
        Null,
        ListOfNulls,
        ReluOnFirstLayer,
    }

    /// The synthetic WaveNet with every layer set to `gating` and `secondary_activation` set
    /// as asked; gated layers need twice the conv and mixin outputs, so the weights are redrawn.
    fn play_gated(gating: &str, sec: Secondary) -> Vec<f32> {
        let mut v: Value = serde_json::from_str(&synth_wavenet(8, 3)).unwrap();
        let mut extra = 0;
        for l in v["config"]["layers"].as_array_mut().unwrap() {
            let n = l["dilations"].as_array().unwrap().len();
            let c = l["channels"].as_u64().unwrap() as usize;
            extra += n * c * (3 * c + 2);
            l["gating_mode"] = serde_json::json!(vec![gating; n]);
            let mut list = vec![Value::Null; n];
            list[0] = serde_json::json!("ReLU");
            match sec {
                Secondary::Absent => {}
                Secondary::Null => l["secondary_activation"] = Value::Null,
                Secondary::ListOfNulls => {
                    l["secondary_activation"] = serde_json::json!(vec![Value::Null; n])
                }
                Secondary::ReluOnFirstLayer => l["secondary_activation"] = list.into(),
            }
        }
        let len = v["weights"].as_array().unwrap().len() + extra;
        let mut w: Vec<f32> = (0..len)
            .map(|i| ((i * 7919 % 211) as f32 / 211.0 - 0.5) * 0.4)
            .collect();
        *w.last_mut().unwrap() = 0.02;
        v["weights"] = serde_json::json!(w);
        run(&mut NamModel::parse(v.to_string().as_bytes()).unwrap())
    }

    #[test]
    fn secondary_activation_per_layer_list() {
        for gating in ["gated", "blended"] {
            let none = play_gated(gating, Secondary::Null);
            assert_eq!(play_gated(gating, Secondary::Absent), none, "{gating}");
            assert_eq!(play_gated(gating, Secondary::ListOfNulls), none, "{gating}");
            let relu = play_gated(gating, Secondary::ReluOnFirstLayer);
            assert_ne!(relu, none, "{gating}: per-layer value must reach its layer");
        }
    }

    /// One array, one layer, 1 channel, kernel 2, dilation 2, Hardtanh (exact), head 1:
    /// every weight picked so the output can be worked out by hand.
    #[test]
    fn wavenet_by_hand() {
        let cfg = serde_json::json!({"layers": [{"input_size": 1, "condition_size": 1, "head_size": 1, "channels": 1,
            "kernel_size": 2, "dilations": [2], "activation": "Hardtanh", "gated": false, "head_bias": true}], "head": null, "head_scale": 0.5});
        // rechannel 2; conv taps [old 0.5, now 1.0], bias 0.1; mixin 0.25; 1x1 w 3 b 0; head w 2 b 0.05; head scale 0.5
        let w = vec![2.0, 0.5, 1.0, 0.1, 0.25, 3.0, 0.0, 2.0, 0.05, 0.5];
        let mut m = nam("WaveNet", cfg, w);
        let xs = [0.1f32, 0.2, -0.3, 0.05];
        let mut hist = vec![0f32; 8];
        for (n, &x) in xs.iter().enumerate() {
            let r = 2.0 * x;
            hist.push(r);
            let old = hist[hist.len() - 3];
            let z = (0.1 + 0.5 * old + 1.0 * r + 0.25 * x).clamp(-1.0, 1.0);
            let want = 0.5 * (2.0 * z + 0.05);
            let got = m.tick(x);
            assert!((got - want).abs() < 1e-6, "sample {n}: {got} vs {want}");
        }
    }

    /// Gated layer, two arrays with the head sum carried over, head 1x1 inactive.
    #[test]
    fn wavenet_gated_two_arrays() {
        let cfg = serde_json::json!({"layers": [
            {"input_size": 1, "condition_size": 1, "head_size": 1, "channels": 1, "kernel_size": 1,
             "dilations": [1], "activation": "Hardtanh", "gated": true, "head_bias": false},
            {"input_size": 1, "condition_size": 1, "head_size": 1, "channels": 1, "kernel_size": 1,
             "dilations": [1], "activation": "Hardtanh", "gated": false, "head_bias": false}], "head": null, "head_scale": 1.0});
        let w = vec![
            // array 0: rechannel 1; conv (2 out, 1 in, k1) [0.5, 1.0], bias [0, 0]; mixin [0, 0];
            // 1x1 w 1 b 0; head rechannel 1 (no bias)
            1.0, 0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0,
            // array 1: rechannel 1; conv 1 b 0; mixin 0; 1x1 0 0; head rechannel 1
            1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, // head scale
            1.0,
        ];
        let mut m = nam("WaveNet", cfg, w);
        let x = 0.4f32;
        let a0 = (0.5 * x).clamp(-1.0, 1.0) * sigmoid(1.0 * x);
        let r1 = x + a0; // residual into array 1
        let a1 = r1.clamp(-1.0, 1.0);
        let want = a0 + a1;
        assert!((m.tick(x) - want).abs() < 1e-6);
    }

    #[test]
    fn lstm_by_hand() {
        let cfg = serde_json::json!({"num_layers": 1, "input_size": 1, "hidden_size": 1});
        // W rows i f g o over [x, h]; b; h0; c0; head w; head b
        let w = vec![
            1.0, 0.5, -1.0, 0.0, 2.0, 1.0, 0.5, -0.5, 0.1, 0.2, 0.3, 0.4, 0.25, -0.5, 3.0, 0.1,
        ];
        let mut m = nam("LSTM", cfg, w);
        let (mut h, mut c) = (0.25f32, -0.5f32);
        for x in [0.3f32, -0.2, 0.7] {
            let i = sigmoid(x + 0.5 * h + 0.1);
            let f = sigmoid(-x + 0.2);
            let g = fast_tanh(2.0 * x + h + 0.3);
            let o = sigmoid(0.5 * x - 0.5 * h + 0.4);
            c = f * c + i * g;
            h = o * fast_tanh(c);
            let want = 3.0 * h + 0.1;
            assert!((m.tick(x) - want).abs() < 1e-5);
        }
    }

    #[test]
    fn parse_errors_and_sizes() {
        let j = synth_wavenet(16, 7);
        let m = NamModel::parse(j.as_bytes()).unwrap();
        // the "standard" shape: 13 801 weights plus the head scale
        let v: Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["weights"].as_array().unwrap().len(), 13_802);
        assert!(
            m.macs > 13_000 && m.prewarm_len() > 4000,
            "{} {}",
            m.macs,
            m.prewarm_len()
        );
        assert!(!m.full_rig);
        let mut cut = v.clone();
        cut["weights"].as_array_mut().unwrap().pop();
        assert!(NamModel::parse(cut.to_string().as_bytes())
            .err()
            .unwrap()
            .contains("weights end early"));
        let mut extra = v.clone();
        extra["weights"].as_array_mut().unwrap().push(0.0.into());
        assert!(NamModel::parse(extra.to_string().as_bytes())
            .err()
            .unwrap()
            .contains("left over"));
        let mut film = v.clone();
        film["config"]["layers"][0]["conv_pre_film"] = true.into();
        assert!(NamModel::parse(film.to_string().as_bytes())
            .err()
            .unwrap()
            .contains("FiLM"));
        let mut conv = v;
        conv["architecture"] = "ConvNet".into();
        assert!(NamModel::parse(conv.to_string().as_bytes())
            .err()
            .unwrap()
            .contains("not supported"));
        assert!(NamModel::parse(b"{\"x\":1}").is_err());
        for ch in [4, 8, 12] {
            NamModel::parse(synth_wavenet(ch, 3).as_bytes()).unwrap();
        }
    }

    /// 44.1 kHz engine, 48 kHz model: an identity model passes a sine through the two
    /// resamplers with only a small delay and error.
    #[test]
    fn resampled_identity() {
        let cfg = serde_json::json!({"layers": [{"input_size": 1, "condition_size": 1, "head_size": 1, "channels": 1,
            "kernel_size": 1, "dilations": [1], "activation": "Hardtanh", "gated": false, "head_bias": false}], "head": null, "head_scale": 1.0});
        // rechannel 1, conv 1 b 0, mixin 0, 1x1 0 0, head 1, scale 1: y = clamp(x)
        let w = vec![1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0];
        let m = nam("WaveNet", cfg, w);
        let fs = 44100.0;
        let mut a = NamAmp {
            model: m,
            rate: Some(Rate::new(fs, 48000.0)),
            trim: 1.0,
            name: String::new(),
        };
        let f = 440.0;
        let xs: Vec<f32> = (0..4410)
            .map(|n| 0.5 * (std::f32::consts::TAU * f * n as f32 / fs).sin())
            .collect();
        let ys: Vec<f32> = xs.iter().map(|&x| a.tick(x)).collect();
        // a whole-sample delay (1 + ⌈3 / r⌉ + 1 = 5 at 44.1 → 48 kHz), only interpolation error
        let d = a.rate.as_ref().unwrap().delay as usize;
        assert_eq!(d, 5);
        let err = (1000..4000)
            .map(|n| (ys[n] - xs[n - d]).abs())
            .fold(0f32, f32::max);
        assert!(err < 1e-3, "err {err}");
    }

    #[test]
    fn load_levels_to_target() {
        let m = NamModel::parse(synth_wavenet(8, 11).as_bytes()).unwrap();
        let mut a = NamAmp::from_model(m, 48000.0, "t".into()).unwrap();
        let riff = crate::di::builtin_riff(48000.0);
        let mut sum = 0f64;
        let n = 48000 * 2;
        for &x in riff.iter().take(n) {
            let y = a.tick(x) * a.trim;
            sum += (y * y) as f64;
        }
        let got = (sum / n as f64).sqrt() as f32;
        let want = reference_rms(&riff[..n], 48000.0, false);
        let db = 20.0 * (got / want).log10();
        assert!(db.abs() < 1.5, "{db} dB off the modelled amp");
    }
}
