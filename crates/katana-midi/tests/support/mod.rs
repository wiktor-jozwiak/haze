//! A fake KATANA-100 MkII behind the [`Link`] seam, and a small harness to drive the actor.
//!
//! Assumptions of the fake:
//! - It replies synchronously inside `send`, so the push after a select always lands before the
//!   replies to later RQ1s. Real hardware can interleave them; rapid-select tests therefore check
//!   only the final state.
//! - It answers any RQ1 with one DT1; the real amp chunks at 241 bytes or less.
//! - The select push (chunk size, run boundaries) is inferred from `tests/data/mk2_select_slot.trace`.
#![allow(dead_code)] // shared by several test binaries, each uses a part

use katana_core::patch::{blk, Patch};
use katana_core::sysex;
use katana_core::Model;
use katana_midi::{Cmd, Device, Event, Incoming, Link, Opened, Transport};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEV: u8 = 0x00;
/// Length of the KnobAsgn block; the first run of the select push ends with it.
const KNOB_ASGN_LEN: u32 = 34;
/// Bytes the real amp sends past the last mapped block (the trace ends at 60000F44 + 4).
const UNMAPPED_TAIL: u32 = 6;
/// KATANA-100 MkII Identity Reply, device id 0x00.
const IDENTITY_REPLY: [u8; 15] = [
    0xF0, 0x7E, 0x00, 0x06, 0x02, 0x41, 0x33, 0x03, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0xF7,
];

struct State {
    slots: Vec<Patch>,
    current: u8,
    /// Byte-addressed memory, by linear address.
    mem: HashMap<u32, u8>,
    sent: Vec<Vec<u8>>,
    /// Every message the amp sent, with the number of host messages received when it was sent.
    replies: Vec<(usize, Vec<u8>)>,
    unplugged: bool,
    silent_rq1: bool,
    mk1: bool,
    incoming: Option<Incoming>,
}

/// A fake KATANA-100 MkII. Clones share one amp.
#[derive(Clone)]
pub struct FakeAmp(Arc<Mutex<State>>);

impl FakeAmp {
    /// `slots`: PANEL, A1..A4, B1..B4. The amp starts on channel 1.
    pub fn mk2(slots: Vec<Patch>) -> FakeAmp {
        let m = Model::Mk2;
        assert_eq!(slots.len(), m.slot_count() as usize);
        let mut st = State {
            slots,
            current: 1,
            mem: HashMap::new(),
            sent: vec![],
            replies: vec![],
            unplugged: false,
            silent_rq1: false,
            mk1: false,
            incoming: None,
        };
        for s in 0..m.slot_count() {
            st.store_slot(s);
        }
        st.load_temp(1);
        st.write_mem(m.current_patch_number(), &[0, 1]);
        FakeAmp(Arc::new(Mutex::new(st)))
    }

    pub fn link(&self) -> Box<dyn Link> {
        Box::new(FakeLink(self.clone()))
    }

    /// Every message Haze sent, in order.
    pub fn sent(&self) -> Vec<Vec<u8>> {
        self.0.lock().unwrap().sent.clone()
    }

    /// Every message the amp sent, as `(n, bytes)`: `n` host messages had been received by then,
    /// so the answers to host message `i` have `n == i + 1`.
    pub fn replies(&self) -> Vec<(usize, Vec<u8>)> {
        self.0.lock().unwrap().replies.clone()
    }

    pub fn set_unplugged(&self, on: bool) {
        self.0.lock().unwrap().unplugged = on;
    }

    pub fn set_silent_rq1(&self, on: bool) {
        self.0.lock().unwrap().silent_rq1 = on;
    }

    /// Behave like a Mk1 (issue #30): no reply for the edit buffer from `Delay(1)` on.
    pub fn set_mk1(&self) {
        self.0.lock().unwrap().mk1 = true;
    }

    /// The player turns a knob: a DT1 at `temp_patch + rel`.
    pub fn turn_knob(&self, rel: u32, data: &[u8]) {
        let st = self.0.lock().unwrap();
        let m = Model::Mk2.dt1(DEV, Model::Mk2.temp_patch() + rel, data);
        st.incoming.as_ref().expect("amp not opened").deliver(&m);
    }
}

impl State {
    fn write_mem(&mut self, addr: u32, data: &[u8]) {
        for (i, b) in data.iter().enumerate() {
            self.mem.insert(addr + i as u32, *b);
        }
    }

    fn read_mem(&self, addr: u32, size: u32) -> Vec<u8> {
        (0..size)
            .map(|i| self.mem.get(&(addr + i)).copied().unwrap_or(0))
            .collect()
    }

    fn store_slot(&mut self, s: u8) {
        let m = Model::Mk2;
        for (i, b) in m.blocks().iter().enumerate() {
            let data = self.slots[s as usize].block(i).to_vec();
            self.write_mem(m.user_patch(s) + b.addr, &data);
        }
    }

    fn load_temp(&mut self, s: u8) {
        let m = Model::Mk2;
        for (i, b) in m.blocks().iter().enumerate() {
            let data = self.slots[s as usize].block(i).to_vec();
            self.write_mem(m.temp_patch() + b.addr, &data);
        }
    }

    fn reply(&mut self, msg: &[u8]) {
        self.replies.push((self.sent.len(), msg.to_vec()));
        self.incoming.as_ref().expect("amp not opened").deliver(msg);
    }

    fn handle(&mut self, msg: &[u8]) {
        let m = Model::Mk2;
        if msg == sysex::IDENTITY_REQUEST {
            self.reply(&IDENTITY_REPLY);
        } else if let Some(d) = m.parse_dt1(msg) {
            self.on_dt1(d.addr, &d.data, msg);
        } else if msg.len() == 18
            && msg[0] == 0xF0
            && msg[1] == sysex::ROLAND
            && msg[3 + 4] == sysex::RQ1
        {
            // F0 41 dev <4 model> 11 <4 addr> <4 size> sum F7
            if self.silent_rq1 {
                return;
            }
            let addr = sysex::from_bytes([msg[8], msg[9], msg[10], msg[11]]);
            let size = sysex::from_bytes([msg[12], msg[13], msg[14], msg[15]]);
            assert_eq!(msg, m.rq1(DEV, addr, size), "malformed RQ1");
            let delay = m.temp_patch() + m.blocks()[blk::DELAY1].addr;
            if self.mk1 && (delay..m.temp_patch() + m.temp_span()).contains(&addr) {
                return;
            }
            let data = self.read_mem(addr, size);
            self.reply(&m.dt1(DEV, addr, &data));
        } else {
            panic!("fake amp: unexpected message {msg:02X?}");
        }
    }

    fn on_dt1(&mut self, addr: u32, data: &[u8], msg: &[u8]) {
        let m = Model::Mk2;
        self.write_mem(addr, data);
        if addr == m.current_patch_number() && data.len() == 2 {
            let s = m.decode_patch_number(data).unwrap();
            self.current = s;
            self.load_temp(s);
            self.reply(msg);
            // The real amp pushes the edit buffer as two runs of DT1s (tests/data/mk2_select_slot.trace).
            // BTS cut the logged lengths at 60 bytes, so the 241-byte chunk and the run boundaries
            // are inferred from the DT1 addresses; the one complete tail is 60000F44 len=4.
            let b = m.blocks();
            let at = |key: &str| b[m.block_index(key).unwrap()].addr;
            let end = b.iter().map(|b| b.addr + b.len as u32).max().unwrap() + UNMAPPED_TAIL;
            for (from, to) in [
                (0, at("KnobAsgn") + KNOB_ASGN_LEN),
                (at("ExpPedalAsgn"), end),
            ] {
                let mut a = from;
                while a < to {
                    let n = (to - a).min(241);
                    let data = self.read_mem(m.temp_patch() + a, n);
                    self.reply(&m.dt1(DEV, m.temp_patch() + a, &data));
                    a += n;
                }
            }
        }
    }
}

struct FakeLink(FakeAmp);

impl Link for FakeLink {
    fn open(&mut self, incoming: Incoming) -> Result<Option<Opened>, String> {
        self.0 .0.lock().unwrap().incoming = Some(incoming);
        Ok(Some(Opened {
            port: "KATANA fake".into(),
            transport: Box::new(FakeTransport(self.0.clone())),
        }))
    }
}

struct FakeTransport(FakeAmp);

impl Transport for FakeTransport {
    fn send(&mut self, msg: &[u8]) -> Result<(), String> {
        let mut st = (self.0).0.lock().unwrap();
        if st.unplugged {
            return Err("unplugged".into());
        }
        st.sent.push(msg.to_vec());
        st.handle(msg);
        Ok(())
    }
}

/// Slot `n` of a test amp: name `TEST {n}`, preamp gain `10 * n`, so every slot sounds different.
pub fn test_patch(n: u8) -> Patch {
    let m = Model::Mk2;
    let mut p = Patch::new(m);
    p.set_name(&format!("TEST {n}"));
    let mut b = p.block(blk::PATCH_0).to_vec();
    b[18] = 10 * n;
    p.set_block(blk::PATCH_0, &b);
    p
}

/// Spawn the actor on the fake amp and send `Connect`; returns at once.
pub fn spawn(amp: &FakeAmp) -> (Device, Receiver<Event>) {
    let (tx, rx) = channel();
    let dev = Device::spawn_with(amp.link(), move |e| {
        let _ = tx.send(e);
    });
    dev.send(Cmd::Connect);
    (dev, rx)
}

/// Connect and wait for the first `TempPatch`.
pub fn start(amp: &FakeAmp) -> (Device, Receiver<Event>) {
    let (dev, rx) = spawn(amp);
    wait_for(&rx, Duration::from_secs(5), |e| {
        matches!(e, Event::TempPatch(_))
    });
    (dev, rx)
}

/// The first event that matches `pred`; earlier events are dropped. Panics on timeout.
pub fn wait_for(rx: &Receiver<Event>, timeout: Duration, pred: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + timeout;
    let mut seen = vec![];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(e) if pred(&e) => return e,
            Ok(e) => seen.push(e),
            Err(_) => panic!("timed out after {timeout:?}; events seen: {seen:#?}"),
        }
    }
}
