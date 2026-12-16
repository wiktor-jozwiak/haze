//! Conformance with a real BOSS Tone Studio session (patch data masked): the bytes Haze sends and
//! the answers the fake amp gives are compared with the recorded traffic.

mod support;

use katana_core::sysex;
use katana_core::Model;
use katana_midi::Cmd;
use std::time::{Duration, Instant};
use support::{start, test_patch, FakeAmp};

const TRACE: &str = include_str!("data/mk2_select_slot.trace");

#[derive(Debug, Clone, PartialEq)]
enum Line {
    Raw(Vec<u8>),
    /// A masked DT1: wire address, data length, and whether that is a lower bound.
    Masked {
        addr: [u8; 4],
        len: usize,
        at_least: bool,
    },
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// `(host_to_amp, line)` for every message of the trace.
fn trace() -> Vec<(bool, Line)> {
    TRACE
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let (dir, rest) = l.split_at(2);
            let host = match dir {
                "> " => true,
                "< " => false,
                _ => panic!("bad line: {l}"),
            };
            let line = match rest.strip_prefix("DT1 ") {
                Some(m) => {
                    let mut it = m.split(' ');
                    let addr: [u8; 4] = hex(it.next().unwrap()).try_into().unwrap();
                    let len = it.next().unwrap();
                    assert_eq!(it.next(), Some("masked"), "bad line: {l}");
                    let (at_least, n) = match len.strip_prefix("len>=") {
                        Some(n) => (true, n),
                        None => (false, len.strip_prefix("len=").expect("bad len")),
                    };
                    Line::Masked {
                        addr,
                        len: n.parse().unwrap(),
                        at_least,
                    }
                }
                None => Line::Raw(hex(rest)),
            };
            (host, line)
        })
        .collect()
}

/// The slot of a host DT1 that selects a channel, if `line` is one.
fn select_of(line: &Line) -> Option<u8> {
    let Line::Raw(b) = line else { return None };
    let d = Model::Mk2.parse_dt1(b)?;
    if d.addr == Model::Mk2.current_patch_number() && d.data.len() == 2 && d.data[0] == 0 {
        Some(d.data[1])
    } else {
        None
    }
}

/// Run `SelectSlot(s)` on a fresh fake amp; returns the amp and the index of the select in `sent()`.
fn select(s: u8) -> (FakeAmp, usize) {
    let amp = FakeAmp::mk2((0..9).map(test_patch).collect());
    let (dev, _rx) = start(&amp);
    let before = amp.sent().len();
    dev.send(Cmd::SelectSlot(s));
    let deadline = Instant::now() + Duration::from_secs(5);
    while amp.sent().len() <= before {
        assert!(Instant::now() < deadline, "SelectSlot({s}) sent nothing");
        std::thread::sleep(Duration::from_millis(5));
    }
    (amp, before)
}

#[test]
fn haze_sends_the_same_select_as_bts() {
    let selects: Vec<(u8, Vec<u8>)> = trace()
        .into_iter()
        .filter(|(host, _)| *host)
        .filter_map(|(_, l)| match (&l, select_of(&l)) {
            (Line::Raw(b), Some(s)) => Some((s, b.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(selects.len(), 3, "the trace selects A1, B2, A1");
    for (s, bytes) in selects {
        let (amp, before) = select(s);
        let after = amp.sent().split_off(before);
        assert!(
            after.contains(&bytes),
            "Haze did not send BTS's select for slot {s}: {after:02X?}"
        );
    }
}

/// An amp message as a trace line: a DT1 is masked, except to the current patch number.
fn as_line(b: &[u8]) -> Line {
    let addr: [u8; 4] = b[8..12].try_into().unwrap();
    if b.len() >= 14 && b[7] == sysex::DT1 && addr != [0x00, 0x01, 0x00, 0x00] {
        Line::Masked {
            addr,
            len: b.len() - 14,
            at_least: false,
        }
    } else {
        Line::Raw(b.to_vec())
    }
}

#[test]
fn fake_amp_answers_a_select_like_the_real_amp() {
    let t = trace();
    let mut checked = 0;
    for (i, (host, line)) in t.iter().enumerate() {
        let Some(s) = host.then(|| select_of(line)).flatten() else {
            continue;
        };
        let real: Vec<&Line> = t[i + 1..]
            .iter()
            .take_while(|(h, _)| !h)
            .map(|(_, l)| l)
            .collect();
        let (amp, idx) = select(s);
        let fake: Vec<Line> = amp
            .replies()
            .into_iter()
            .filter(|(n, _)| *n == idx + 1)
            .map(|(_, b)| as_line(&b))
            .collect();

        assert_eq!(real[0], &fake[0], "echo of select {s}");
        let masked = |v: Vec<&Line>| -> Vec<([u8; 4], usize, bool)> {
            v.into_iter()
                .filter_map(|l| match l {
                    Line::Masked {
                        addr,
                        len,
                        at_least,
                    } => Some((*addr, *len, *at_least)),
                    Line::Raw(_) => None,
                })
                .collect()
        };
        let real_m = masked(real[1..].to_vec());
        let fake_m = masked(fake[1..].iter().collect());
        assert!(
            !real_m.is_empty(),
            "no masked DT1 after select {s} in the trace"
        );
        assert!(
            !fake_m.is_empty(),
            "the fake sent no masked DT1 after select {s}"
        );
        assert_eq!(
            real_m.iter().map(|m| m.0).collect::<Vec<_>>(),
            fake_m.iter().map(|m| m.0).collect::<Vec<_>>(),
            "DT1 addresses after select {s}"
        );
        for (r, f) in real_m.iter().zip(&fake_m) {
            if r.2 {
                assert!(
                    f.1 >= r.1,
                    "{:02X?}: fake len {} < real len>={}",
                    r.0,
                    f.1,
                    r.1
                );
            } else {
                assert_eq!(f.1, r.1, "length of DT1 {:02X?} after select {s}", r.0);
            }
        }
        assert_eq!(
            real[1..]
                .iter()
                .filter(|l| matches!(l, Line::Raw(_)))
                .count(),
            fake[1..]
                .iter()
                .filter(|l| matches!(l, Line::Raw(_)))
                .count(),
            "unmasked extras after select {s}"
        );
        checked += 1;
    }
    assert_eq!(checked, 3);
}
