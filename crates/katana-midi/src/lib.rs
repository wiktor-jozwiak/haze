//! KATANA device actor (MkII and Gen 3: the Identity Reply picks the model).
//!
//! One thread owns the MIDI ports (ALSA on Linux, WinMM on Windows). The UI sends [`Cmd`]s, the actor emits [`Event`]s through
//! a callback. Incoming MIDI arrives on the same channel as commands, so the thread sleeps
//! in `recv()` when idle — no polling, no timers.

mod controller;
mod dump;
pub use controller::Controllers;
pub use dump::sysex_dump;

use katana_core::patch::{blk, Patch};
use katana_core::sysex::{self, Identity};
use katana_core::Model;
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum Cmd {
    Connect,
    /// Load a patch into the amp's temporary area (instant audition; nothing stored).
    Audition(Box<Patch>),
    /// Set raw bytes inside the temporary patch (relative linear address).
    Param {
        rel: u32,
        data: Vec<u8>,
    },
    /// Store a patch in a user slot (1..=8), then verify by reading it back.
    WriteSlot {
        slot: u8,
        patch: Box<Patch>,
    },
    ReadSlot(u8),
    ReadAllSlots,
    ReadTemp,
    SelectSlot(u8),
    /// A MIDI device node appeared or vanished (from the hotplug watcher).
    Hotplug,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// `identity`: the amp's Identity Reply, kept for bug reports (MkII vs Mk1 vs firmware).
    Connected {
        port: String,
        identity: Identity,
        model: Model,
    },
    Disconnected(String),
    SlotNames(Vec<String>),
    CurrentSlot(u8),
    SlotPatch(u8, Box<Patch>),
    AllSlots(Vec<Patch>),
    TempPatch(Box<Patch>),
    /// The player turned a knob on the amp (temporary area changed).
    TempEdited {
        rel: u32,
        data: Vec<u8>,
    },
    Progress {
        label: String,
        done: usize,
        total: usize,
    },
    Written {
        slot: u8,
        verified: bool,
    },
    Error(String),
    /// A MIDI port appeared or vanished (amp or controller).
    PortsChanged,
}

enum Msg {
    Cmd(Cmd),
    Midi(Vec<u8>),
}

#[derive(Clone)]
pub struct Device {
    tx: Sender<Msg>,
}

/// The sending half of an open amp connection. With [`Link`], the seam for tests and other transports.
pub trait Transport: Send {
    /// Send one complete MIDI message (a SysEx message, F0 .. F7).
    fn send(&mut self, msg: &[u8]) -> Result<(), String>;
}

/// The seam for tests and other transports: the way in for incoming MIDI. A [`Link`] hands every message the amp sends to [`Incoming::deliver`].
#[derive(Clone)]
pub struct Incoming(Sender<Msg>);

impl Incoming {
    /// Pass one complete incoming MIDI message to the device actor.
    pub fn deliver(&self, msg: &[u8]) {
        let _ = self.0.send(Msg::Midi(msg.to_vec()));
    }
}

/// Part of the seam for tests and other transports. An open connection to a KATANA: the port's name and the way to send to it.
pub struct Opened {
    pub port: String,
    pub transport: Box<dyn Transport>,
}

/// The seam for tests and other transports: finds and opens the amp's MIDI port. [`Link::open`] runs on every connect and every hotplug
/// re-scan, so it must work more than once.
pub trait Link: Send {
    /// `Ok(None)` means no KATANA was found.
    fn open(&mut self, incoming: Incoming) -> Result<Option<Opened>, String>;
}

/// The real MIDI ports, through `midir`.
struct MidirLink;

struct MidirTransport {
    out: MidiOutputConnection,
    _inp: MidiInputConnection<()>,
}

impl Transport for MidirTransport {
    fn send(&mut self, msg: &[u8]) -> Result<(), String> {
        self.out.send(msg).map_err(|e| e.to_string())
    }
}

impl Link for MidirLink {
    fn open(&mut self, incoming: Incoming) -> Result<Option<Opened>, String> {
        let mut inp = MidiInput::new("katana-studio").map_err(|e| e.to_string())?;
        inp.ignore(Ignore::None);
        let out = MidiOutput::new("katana-studio").map_err(|e| e.to_string())?;
        let pick = |name: String| name.to_uppercase().contains("KATANA");
        let in_port = inp
            .ports()
            .into_iter()
            .find(|p| inp.port_name(p).map(pick).unwrap_or(false));
        let out_port = out
            .ports()
            .into_iter()
            .find(|p| out.port_name(p).map(pick).unwrap_or(false));
        let (Some(ip), Some(op)) = (in_port, out_port) else {
            return Ok(None);
        };
        let port = out.port_name(&op).unwrap_or_default();
        let _inp = inp
            .connect(
                &ip,
                "katana-studio-in",
                move |_, m, _| incoming.deliver(m),
                (),
            )
            .map_err(|e| e.to_string())?;
        let out = out
            .connect(&op, "katana-studio-out")
            .map_err(|e| e.to_string())?;
        Ok(Some(Opened {
            port,
            transport: Box::new(MidirTransport { out, _inp }),
        }))
    }
}

impl Device {
    pub fn spawn(emit: impl Fn(Event) + Send + 'static) -> Device {
        let dev = Device::spawn_with(Box::new(MidirLink), emit);
        watch_hotplug(dev.tx.clone());
        dev
    }

    /// Like [`Device::spawn`] with a custom [`Link`] and no hotplug watcher: the seam for tests and
    /// other transports.
    pub fn spawn_with(link: Box<dyn Link>, emit: impl Fn(Event) + Send + 'static) -> Device {
        let (tx, rx) = channel();
        let tx2 = tx.clone();
        thread::Builder::new()
            .name("katana-midi".into())
            .spawn(move || {
                Actor {
                    rx,
                    tx: tx2,
                    link,
                    emit: Box::new(emit),
                    conn: None,
                    pending: VecDeque::new(),
                    quiet: Quiet::default(),
                }
                .run()
            })
            .expect("spawn midi thread");
        Device { tx }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(Msg::Cmd(c));
    }
}

struct Conn {
    out: Box<dyn Transport>,
    dev: u8,
    model: Model,
}

/// A short window after we load a preset into the amp. In editor mode the amp reports what the
/// load did to it (defaults of a changed TYPE, panel LED states) the same way it reports a knob
/// turn. The editor already holds the patch it just sent, so those reports are not edits.
#[derive(Default)]
struct Quiet(Option<Instant>);

impl Quiet {
    fn start(&mut self, d: Duration) {
        self.0 = Some(Instant::now() + d);
    }
    fn active(&self) -> bool {
        self.0.is_some_and(|t| Instant::now() < t)
    }
}

#[cfg(test)]
mod quiet_tests {
    use super::*;

    #[test]
    fn window_opens_and_closes() {
        let mut q = Quiet::default();
        assert!(!q.active(), "closed until a load has happened");
        q.start(Duration::from_secs(60));
        assert!(q.active());
        q.start(Duration::ZERO);
        assert!(!q.active());
    }
}

struct Actor {
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    link: Box<dyn Link>,
    emit: Box<dyn Fn(Event) + Send>,
    conn: Option<Conn>,
    pending: VecDeque<Cmd>,
    quiet: Quiet,
}

const EXPORT_TIMEOUT: Duration = Duration::from_secs(5);
const RQ1_TIMEOUT: Duration = Duration::from_millis(800);
/// Gap between bulk DT1 messages. BTS uses ~10 ms; the amp drops data when flooded.
const DT1_GAP: Duration = Duration::from_millis(10);
/// Time the amp needs to reload a block's defaults after a TYPE change.
const TYPE_RELOAD: Duration = Duration::from_millis(80);
/// How long after a load the amp's reports still count as its reaction to it (see [`Quiet`]).
const AUDITION_SETTLE: Duration = Duration::from_millis(600);

impl Actor {
    fn run(mut self) {
        loop {
            let msg = match self.pending.pop_front() {
                Some(c) => Msg::Cmd(c),
                None => match self.rx.recv() {
                    Ok(m) => m,
                    Err(_) => return,
                },
            };
            match msg {
                Msg::Midi(m) => self.on_unsolicited(&m),
                Msg::Cmd(Cmd::Shutdown) => {
                    if self.conn.is_some() {
                        let _ = self.dt1(sysex::EDITOR_COMMUNICATION_MODE, &[0]);
                    }
                    return;
                }
                Msg::Cmd(c) => {
                    if let Err(e) = self.handle(c) {
                        (self.emit)(Event::Error(e));
                    }
                }
            }
        }
    }

    fn handle(&mut self, c: Cmd) -> Result<(), String> {
        if !matches!(c, Cmd::Connect | Cmd::Hotplug) && self.conn.is_none() {
            return Err("Amp not connected".into());
        }
        match c {
            Cmd::Connect => self.connect(false),
            Cmd::Hotplug => {
                (self.emit)(Event::PortsChanged);
                // Re-scan: picks up a freshly plugged amp, notices a vanished one. Quiet when
                // some other MIDI device came or went and nothing changed for us.
                let was = self.conn.is_some();
                if was
                    && self.raw_send(&sysex::IDENTITY_REQUEST).is_ok()
                    && self
                        .wait_midi(Duration::from_millis(400), identify)
                        .is_some()
                {
                    return Ok(());
                }
                self.connect(!was)
            }
            Cmd::Audition(mut p) => {
                // Clicking through the library queues auditions; only the newest one matters.
                while let Ok(m) = self.rx.try_recv() {
                    match m {
                        Msg::Cmd(Cmd::Audition(q)) => p = q,
                        Msg::Cmd(other) => self.pending.push_back(other),
                        Msg::Midi(m) => self.on_unsolicited(&m),
                    }
                }
                // A new AMP / FX / delay TYPE makes the amp reload that block's defaults right
                // after the write, clobbering params that arrived in the same burst (measured on
                // hardware: DRIVE, FX rates, levels came back from the previous tone). A second
                // pass after the reload lands every value. Status carries the panel LED colours.
                self.same_model(&p)?;
                let msgs = p.dt1_messages(self.dev(), self.model().temp_patch(), true);
                self.send_bulk(&msgs, None)?;
                thread::sleep(TYPE_RELOAD);
                let sent = self.send_bulk(&msgs, None);
                // reports queued during the load are handled after this command returns: inside the window
                self.quiet.start(AUDITION_SETTLE);
                sent
            }
            Cmd::Param { rel, data } => {
                // Coalesce a burst of knob moves: keep only the latest value per address.
                let mut latest: Vec<(u32, Vec<u8>)> = vec![(rel, data)];
                while let Ok(m) = self.rx.try_recv() {
                    match m {
                        Msg::Cmd(Cmd::Param { rel, data }) => {
                            match latest.iter_mut().find(|(a, _)| *a == rel) {
                                Some(e) => e.1 = data,
                                None => latest.push((rel, data)),
                            }
                        }
                        Msg::Cmd(other) => self.pending.push_back(other),
                        Msg::Midi(m) => self.on_unsolicited(&m),
                    }
                }
                for (rel, data) in latest {
                    self.dt1(self.model().temp_patch() + rel, &data)?;
                }
                Ok(())
            }
            Cmd::WriteSlot { slot, patch } => {
                let m = self.model();
                if !(1..m.slot_count()).contains(&slot) {
                    return Err("Slot PANEL nie jest zapisywalny".into());
                }
                self.same_model(&patch)?;
                let base = m.user_patch(slot);
                let msgs = patch.dt1_messages(self.dev(), base, true);
                self.send_bulk(&msgs, Some(format!("Writing {}", m.slot_label(slot))))?;
                if m == Model::Gen3 {
                    self.commit_slot(slot)?;
                }
                let back = self.read_patch(base, None)?;
                let verified = back.same_sound(&patch);
                (self.emit)(Event::Written { slot, verified });
                self.read_names()
            }
            Cmd::ReadSlot(slot) => {
                let m = self.model();
                let p = self.read_patch(
                    m.user_patch(slot),
                    Some(format!("Reading {}", m.slot_label(slot))),
                )?;
                (self.emit)(Event::SlotPatch(slot, Box::new(p)));
                Ok(())
            }
            Cmd::ReadAllSlots => {
                let mut all = vec![];
                let m = self.model();
                for s in 0..m.slot_count() {
                    all.push(self.read_patch(
                        m.user_patch(s),
                        Some(format!("Backing up {}", m.slot_label(s))),
                    )?);
                }
                (self.emit)(Event::AllSlots(all));
                Ok(())
            }
            Cmd::ReadTemp => {
                let p = self.read_patch(self.model().temp_patch(), None)?;
                (self.emit)(Event::TempPatch(Box::new(p)));
                Ok(())
            }
            Cmd::SelectSlot(s) => {
                if self.model() == Model::Mk2 {
                    // BTS switches a MkII channel by writing the current patch number; PATCH_SELECT
                    // only picks the target of a PATCH_WRITE. The amp echoes the number, then sends
                    // the new patch: `on_unsolicited` reports the switch and reads the edit buffer.
                    return self.dt1(self.model().current_patch_number(), &[0, s]);
                }
                self.dt1(sysex::PATCH_SELECT, &[0, s])?;
                (self.emit)(Event::CurrentSlot(s));
                self.queue_read_temp();
                Ok(())
            }
            Cmd::Shutdown => Ok(()),
        }
    }

    fn dev(&self) -> u8 {
        self.conn.as_ref().map(|c| c.dev).unwrap_or(0)
    }

    fn model(&self) -> Model {
        self.conn.as_ref().map(|c| c.model).unwrap_or_default()
    }

    /// A patch only loads into the model it was made for: the address maps differ.
    fn same_model(&self, p: &Patch) -> Result<(), String> {
        let (have, amp) = (p.model(), self.model());
        if have == amp {
            Ok(())
        } else {
            Err(format!(
                "This tone is for the {}, the connected amp is a {}",
                have.label(),
                amp.label()
            ))
        }
    }

    fn raw_send(&mut self, m: &[u8]) -> Result<(), String> {
        let Some(c) = self.conn.as_mut() else {
            return Err("Amp not connected".into());
        };
        if let Err(e) = c.out.send(m) {
            self.conn = None;
            (self.emit)(Event::Disconnected(e.clone()));
            return Err(format!("Connection lost: {e}"));
        }
        Ok(())
    }

    fn dt1(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        let m = self.model().dt1(self.dev(), addr, data);
        self.raw_send(&m)
    }

    fn send_bulk(&mut self, msgs: &[Vec<u8>], label: Option<String>) -> Result<(), String> {
        for (i, m) in msgs.iter().enumerate() {
            self.raw_send(m)?;
            if let Some(l) = &label {
                (self.emit)(Event::Progress {
                    label: l.clone(),
                    done: i + 1,
                    total: msgs.len(),
                });
            }
            thread::sleep(DT1_GAP);
        }
        Ok(())
    }

    /// Wait for MIDI matching `pred`, queueing commands and dispatching unrelated MIDI meanwhile.
    fn wait_midi<T>(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&[u8]) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            match self.rx.recv_timeout(left) {
                Ok(Msg::Midi(m)) => {
                    if let Some(t) = pred(&m) {
                        return Some(t);
                    }
                    self.on_unsolicited(&m);
                }
                Ok(Msg::Cmd(c)) => self.pending.push_back(c),
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn rq1(&mut self, addr: u32, size: u32) -> Result<Vec<u8>, String> {
        let model = self.model();
        let m = model.rq1(self.dev(), addr, size);
        self.raw_send(&m)?;
        let mut buf = vec![0u8; size as usize];
        let mut got = 0usize;
        while got < size as usize {
            let chunk = self.wait_midi(RQ1_TIMEOUT, |m| {
                let d = model.parse_dt1(m)?;
                (d.addr >= addr && d.addr < addr + size).then_some(d)
            });
            let Some(d) = chunk else {
                return Err(format!("No reply from the amp ({:08X})", addr));
            };
            let off = (d.addr - addr) as usize;
            let n = d.data.len().min(buf.len() - off);
            buf[off..off + n].copy_from_slice(&d.data[..n]);
            got += n;
        }
        Ok(buf)
    }

    /// Gen 3: make the amp load a slot just written, or it keeps playing the old sound until a
    /// power cycle.
    fn commit_slot(&mut self, slot: u8) -> Result<(), String> {
        let model = self.model();
        self.dt1(sysex::GEN3_PREVIEW_MUTE, &[1])?;
        thread::sleep(DT1_GAP);
        self.dt1(sysex::GEN3_EXPORT, &[0x40, slot])?;
        let echo = |m: &[u8]| {
            model
                .parse_dt1(m)
                .filter(|d| d.addr == sysex::GEN3_EXPORT)
                .map(|_| ())
        };
        self.wait_midi(EXPORT_TIMEOUT, echo).ok_or_else(|| {
            format!(
                "{} is written, but the amp did not confirm loading it: restart the amp to hear it",
                model.slot_label(slot)
            )
        })
    }

    fn read_patch(&mut self, base: u32, label: Option<String>) -> Result<Patch, String> {
        let mut p = Patch::new(self.model());
        let blocks = self.model().blocks();
        for (i, b) in blocks.iter().enumerate() {
            let data = self.rq1(base + b.addr, b.len as u32)?;
            p.set_block(i, &data);
            if let Some(l) = &label {
                (self.emit)(Event::Progress {
                    label: l.clone(),
                    done: i + 1,
                    total: blocks.len(),
                });
            }
        }
        Ok(p)
    }

    fn read_names(&mut self) -> Result<(), String> {
        let mut names = vec![];
        let m = self.model();
        for s in 0..m.slot_count() {
            let n = self.rq1(m.user_patch(s), 16)?;
            names.push(String::from_utf8_lossy(&n).trim_end().to_string());
        }
        (self.emit)(Event::SlotNames(names));
        Ok(())
    }

    /// `quiet`: do not report "not found" (hotplug of an unrelated device).
    fn connect(&mut self, quiet: bool) -> Result<(), String> {
        self.conn = None;
        let Some(Opened { port, transport }) = self.link.open(Incoming(self.tx.clone()))? else {
            if !quiet {
                (self.emit)(Event::Disconnected("No Katana found on USB".into()));
            }
            return Ok(());
        };
        self.conn = Some(Conn {
            out: transport,
            dev: 0x10,
            model: Model::Mk2,
        });
        self.raw_send(&sysex::IDENTITY_REQUEST)?;
        let katana = |m: &[u8]| {
            sysex::parse_identity_full(m).and_then(|i| Some((i, Model::from_identity(&i)?)))
        };
        let Some((id, model)) = self.wait_midi(Duration::from_millis(1500), katana) else {
            self.conn = None;
            (self.emit)(Event::Disconnected(
                "The amp does not answer as a KATANA MkII or Gen 3. Other models are not supported yet: `haze sysex-dump` makes a report".into(),
            ));
            return Ok(());
        };
        if let Some(c) = self.conn.as_mut() {
            c.dev = id.dev;
            c.model = model;
        }
        if model == Model::Mk2 && self.lacks_mk2_blocks() {
            self.conn = None;
            (self.emit)(Event::Disconnected(format!(
                "This KATANA looks like a Mk1, which is not supported yet. `haze sysex-dump` makes a report ({})",
                id.hex()
            )));
            return Ok(());
        }
        // Editor mode: the amp reports knob turns and channel changes as DT1.
        self.dt1(sysex::EDITOR_COMMUNICATION_MODE, &[1])?;
        (self.emit)(Event::Connected {
            port,
            identity: id,
            model,
        });
        self.read_names()?;
        let cur = self.rq1(model.current_patch_number(), 2)?;
        (self.emit)(Event::CurrentSlot(
            model.decode_patch_number(&cur).unwrap_or(0),
        ));
        self.pending.push_back(Cmd::ReadTemp);
        Ok(())
    }

    /// A Mk1 identifies with the MkII's family `33` but has a shorter patch: it answers the
    /// first blocks and stays silent from `Delay(1)` on (issue #30). Checked with reads only,
    /// before any DT1. An amp that does not answer the name either is not judged here.
    fn lacks_mk2_blocks(&mut self) -> bool {
        let m = Model::Mk2;
        let blocks = m.blocks();
        let (name, delay) = (&blocks[0], &blocks[blk::DELAY1]);
        self.rq1(m.temp_patch() + name.addr, name.len as u32)
            .is_ok()
            && (0..2).all(|_| {
                self.rq1(m.temp_patch() + delay.addr, delay.len as u32)
                    .is_err()
            })
    }

    fn queue_read_temp(&mut self) {
        if !self.pending.iter().any(|c| matches!(c, Cmd::ReadTemp)) {
            self.pending.push_back(Cmd::ReadTemp);
        }
    }

    fn on_unsolicited(&mut self, m: &[u8]) {
        let model = self.model();
        let Some(d) = model.parse_dt1(m) else { return };
        let temp = model.temp_patch();
        if d.addr == model.current_patch_number() && d.data.len() >= 2 {
            (self.emit)(Event::CurrentSlot(
                model.decode_patch_number(&d.data).unwrap_or(0),
            ));
            // the amp follows a channel change with the new patch: a load, not knob turns
            self.quiet.start(AUDITION_SETTLE);
            // the Gen 3 reports a channel change twice; one read of the edit buffer is enough
            self.queue_read_temp();
        } else if d.addr >= temp && d.addr < temp + model.temp_span() && !self.quiet.active() {
            (self.emit)(Event::TempEdited {
                rel: d.addr - temp,
                data: d.data,
            });
        }
    }
}

/// A KATANA's Identity Reply (any model Haze speaks to).
fn identify(m: &[u8]) -> Option<Model> {
    sysex::parse_identity_full(m).and_then(|i| Model::from_identity(&i))
}

#[cfg(target_os = "linux")]
/// Hotplug without polling: inotify on /dev/snd wakes this thread only when a `midiC*` node is
/// created or removed; after a short settle delay (ALSA sequencer client setup) the actor
/// re-scans. Silently does nothing if inotify is unavailable.
fn watch_hotplug(tx: Sender<Msg>) {
    let _ = thread::Builder::new()
        .name("katana-hotplug".into())
        .spawn(move || unsafe {
            let fd = libc::inotify_init1(libc::IN_CLOEXEC);
            if fd < 0 {
                return;
            }
            let dir = b"/dev/snd\0";
            if libc::inotify_add_watch(fd, dir.as_ptr().cast(), libc::IN_CREATE | libc::IN_DELETE)
                < 0
            {
                libc::close(fd);
                return;
            }
            let mut buf = [0u8; 4096];
            loop {
                let n = libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
                if n <= 0 {
                    break;
                }
                // walk the event records, react to midi nodes only
                let mut off = 0usize;
                let mut midi = false;
                while off + std::mem::size_of::<libc::inotify_event>() <= n as usize {
                    let ev = &*(buf.as_ptr().add(off) as *const libc::inotify_event);
                    let name_at = off + std::mem::size_of::<libc::inotify_event>();
                    let name = &buf[name_at..name_at + ev.len as usize];
                    midi |= name.starts_with(b"midiC");
                    off = name_at + ev.len as usize;
                }
                if midi {
                    thread::sleep(Duration::from_millis(700));
                    if tx.send(Msg::Cmd(Cmd::Hotplug)).is_err() {
                        break;
                    }
                }
            }
            libc::close(fd);
        });
}

/// Hotplug without polling on Windows: Configuration Manager calls back on its own thread
/// pool when a USB device interface arrives or leaves (no window, no message loop). One plug
/// fires several interfaces, and WinMM lists the MIDI port only once the driver has loaded,
/// so events are coalesced and the actor re-scans 1.5 s after the last one.
#[cfg(windows)]
fn watch_hotplug(tx: Sender<Msg>) {
    use std::ffi::c_void;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    // GUID_DEVINTERFACE_USB_DEVICE: any USB device, whichever driver (BOSS or class) the amp uses
    const USB_DEVICE: GUID = GUID::from_u128(0xA5DCBF10_6530_11D2_901F_00C04FB951ED);

    unsafe extern "system" fn on_change(
        _h: HCMNOTIFICATION,
        ctx: *const c_void,
        action: CM_NOTIFY_ACTION,
        _data: *const CM_NOTIFY_EVENT_DATA,
        _size: u32,
    ) -> u32 {
        if action == CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL
            || action == CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL
        {
            let _ = (*(ctx as *const Sender<()>)).send(());
        }
        0
    }

    let (ev_tx, ev_rx) = channel::<()>();
    let ctx = Box::into_raw(Box::new(ev_tx));
    let ok = unsafe {
        let mut filter: CM_NOTIFY_FILTER = std::mem::zeroed();
        filter.cbSize = std::mem::size_of::<CM_NOTIFY_FILTER>() as u32;
        filter.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE;
        filter.u.DeviceInterface.ClassGuid = USB_DEVICE;
        let mut h: HCMNOTIFICATION = std::mem::zeroed();
        CM_Register_Notification(&filter, ctx as *const c_void, Some(on_change), &mut h)
            == CR_SUCCESS
    };
    if !ok {
        drop(unsafe { Box::from_raw(ctx) });
        return;
    }
    // the registration (and `ctx`) live for the rest of the process
    let _ = thread::Builder::new()
        .name("katana-hotplug".into())
        .spawn(move || {
            while ev_rx.recv().is_ok() {
                while ev_rx.recv_timeout(Duration::from_millis(1500)).is_ok() {}
                if tx.send(Msg::Cmd(Cmd::Hotplug)).is_err() {
                    break;
                }
            }
        });
}

/// Hotplug on macOS: CoreMIDI refreshes a process's endpoint list from notifications that it
/// delivers on the run loop of the thread that created the process's first MIDI client. That
/// client is made here, before the actor's, and this thread runs its run loop, so the list stays
/// current; when the KATANA's source appears or disappears, the actor re-scans. One name
/// comparison every 1.5 s, nothing else.
#[cfg(target_os = "macos")]
fn watch_hotplug(tx: Sender<Msg>) {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(
            mode: *const c_void,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
    }
    const TICK: Duration = Duration::from_millis(1500);
    let (ready_tx, ready_rx) = channel::<()>();
    let spawned = thread::Builder::new()
        .name("katana-hotplug".into())
        .spawn(move || {
            let inp = MidiInput::new("katana-studio-hotplug");
            let _ = ready_tx.send(());
            let Ok(inp) = inp else { return };
            let names = |inp: &MidiInput| -> Vec<String> {
                let mut v: Vec<String> = inp
                    .ports()
                    .iter()
                    .filter_map(|p| inp.port_name(p).ok())
                    .collect();
                v.sort();
                v
            };
            let mut last = names(&inp);
            loop {
                let t = Instant::now();
                // returns at once when the run loop has no sources yet: sleep out the rest
                unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, TICK.as_secs_f64(), 0) };
                if let Some(rest) = TICK.checked_sub(t.elapsed()) {
                    thread::sleep(rest);
                }
                let now = names(&inp);
                if now != last {
                    last = now;
                    if tx.send(Msg::Cmd(Cmd::Hotplug)).is_err() {
                        break;
                    }
                }
            }
        });
    if spawned.is_ok() {
        // the actor's own client must come second (see above)
        let _ = ready_rx.recv_timeout(Duration::from_secs(2));
    }
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn watch_hotplug(_tx: Sender<Msg>) {}
