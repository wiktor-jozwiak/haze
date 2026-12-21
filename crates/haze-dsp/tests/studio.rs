mod common;

use common::*;
use haze_dsp::{blocks::VOICINGS, di::builtin_riff, EqKey, Params, P};

#[test]
fn moving_live_eq_across_amp_does_not_click() {
    let (pre, post) = toggle_with(
        "EQ position",
        &|p| {
            p.set_i(Params::eq(0, EqKey::On), 1.0);
            p.set_i(Params::eq(0, EqKey::V(4)), 9.0);
            p.set_i(Params::eq(0, EqKey::V(2)), 200.0);
        },
        &|p, pre| p.set_i(Params::eq(0, EqKey::Pre), pre as u8 as f32),
    );
    assert!(pre < -55.0 && post < -55.0, "{pre}, {post}");
}

#[test]
fn studio_di_reference() {
    let riff = builtin_riff(FS);
    // Measured on the original fixed chain at 48 kHz, with output headroom.
    for (voice, gain, level, top) in [
        (1, 0.3, -25.138, -10.677),
        (3, 0.55, -21.331, -12.250),
        (5, 0.85, -21.368, -12.205),
    ] {
        let p = clean_params();
        p.set(P::AmpVoicing, voice as f32);
        p.set(P::AmpGain, gain);
        p.set(P::CabOn, 1.0);
        p.set(P::OutGainDb, -24.0);
        let mut reference = Vec::new();
        for size in [256, 128, 64] {
            let mut c = chain(&p);
            let mut out = vec![0.0; riff.len()];
            let mut right = [0.0; 256];
            for (input, left) in riff.chunks(size).zip(out.chunks_mut(size)) {
                c.process(input, left, &mut right[..input.len()]);
                assert_eq!(left, &right[..input.len()]);
            }
            println!(
                "{} {size}: RMS {:.3} dBFS, peak {:.3} dBFS",
                VOICINGS[voice],
                db(rms(&out)),
                db(peak(&out))
            );
            assert!((db(rms(&out)) - level).abs() < 0.1);
            assert!((db(peak(&out)) - top).abs() < 0.1);
            if reference.is_empty() {
                reference = out;
            } else {
                let err = out
                    .iter()
                    .zip(&reference)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert!(err < 1e-5, "buffer {size}: {err}");
            }
        }
    }
}

#[test]
fn live_eq_move_changes_driven_sound_and_matches_static_route() {
    let riff = builtin_riff(FS);
    let render = |start_pre: bool, move_to_pre: bool| {
        let p = clean_params();
        p.set(P::AmpVoicing, 5.0);
        p.set(P::AmpGain, 0.85);
        p.set(P::OutGainDb, -24.0);
        p.set_i(Params::eq(0, EqKey::On), 1.0);
        p.set_i(Params::eq(0, EqKey::V(10)), -12.0);
        let pos = Params::eq(0, EqKey::Pre);
        p.set_i(pos, start_pre as u8 as f32);
        run(&mut chain(&p), &riff[..48000], |block| {
            if move_to_pre && block == 20 {
                p.set_i(pos, 1.0);
            }
        })
        .0
    };
    let pre = render(true, false);
    let post = render(false, false);
    let moved = render(false, true);
    assert_eq!(&moved[..20 * BLOCK], &post[..20 * BLOCK]);
    let level = |out: &[f32]| db(rms(&out[36000..]));
    assert!((level(&pre) - level(&post)).abs() > 1.0);
    assert!((level(&pre) - level(&moved)).abs() < 0.1);
}
