//! The thread that owns the keyboard and the song: keys in, notes out, on time and without
//! waiting for the window. It sleeps until the next note or message.

use crate::link::{Link, DRUMS, SLOTS, SONG};
use crate::looper::{self, Looper};
use crate::rhythm;
use psr_core::voices::Address;
use psr_core::{Hand, Mode, Note, Out, Player, Report, Setup, Song};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Look for the keyboard this often while it is away, and check that it is still there.
const LOOK: Duration = Duration::from_secs(2);
const CHECK: Duration = Duration::from_secs(1);
/// The chord that shows a voice, and the key added for a left one.
const TASTE: [u8; 4] = [60, 64, 67, 41];

/// Controllers of a voice nobody has changed, as General MIDI has them.
const PLAIN: [(u8, u8); 8] = [
    (7, 100),
    (10, 64),
    (74, 64),
    (71, 64),
    (73, 64),
    (72, 64),
    (91, 40),
    (93, 0),
];

/// One voice of the app's sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voicing {
    /// 0 main, 1 dual, 2 left: each has its channel
    pub slot: usize,
    pub address: Address,
    /// (controller, value)
    pub controls: [(u8, u8); 8],
    /// half tones
    pub shift: i8,
    /// the keys that play it
    pub low: u8,
    pub high: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub voices: Vec<Voicing>,
}

/// How the whole thing sounds, whatever the voice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    /// 0 light, 1 as played, 2 heavy, 3 always the same
    pub touch: u8,
    pub transpose: i8,
    /// hundredths of a half tone
    pub cents: i8,
    /// the voice of what the app plays
    pub hand: Address,
    /// the player's sound instead, when there is one
    pub own_sound: bool,
    pub hand_volume: u8,
    pub drum_volume: u8,
    /// XG types; None: leave what the panel has
    pub reverb: Option<u8>,
    pub chorus: Option<u8>,
}

impl Default for Tone {
    fn default() -> Self {
        Tone {
            touch: 1,
            transpose: 0,
            cents: 0,
            // grand piano
            hand: Address {
                msb: 0,
                lsb: 112,
                program: 0,
            },
            own_sound: false,
            hand_volume: 100,
            drum_volume: 100,
            reverb: None,
            chorus: None,
        }
    }
}

pub enum Cmd {
    Midi(Vec<u8>),
    /// a key of the keyboard on the screen
    Press(u8),
    Release(u8),
    /// `count`: beats counted in before the first note
    Start {
        song: Arc<Song>,
        setup: Setup,
        count: u8,
        /// a click on every beat
        click: bool,
    },
    Pause,
    Resume,
    Stop,
    Speed(f64),
    /// None: the voice of the panel
    Sound(Option<Patch>),
    Tone(Tone),
    /// play a chord in the chosen sound
    Taste,
    /// the end of that chord
    Hush,
    /// index of a rhythm and beats a minute; None: stop
    Rhythm(Option<(usize, f64)>),
    Record(bool),
    /// hand over what was played in the last minutes, recorded or not
    KeepPast,
    Loop(Turn),
    /// the pedal turns the page instead of holding notes
    PedalNext(bool),
    /// everything quiet, and the keyboard its own again
    Panic,
    Quit,
}

/// The buttons of the looper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// record, then play, then one more layer, then play
    Go,
    Stop,
    Undo,
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// not judged (yet)
    None,
    Good,
    Bad,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// seconds of the song; before the section while counting in
    pub pos: f64,
    /// seconds of the song per second
    pub speed: f64,
    pub moving: bool,
    pub at: Instant,
}

#[derive(Debug)]
pub enum Event {
    Link(Option<String>),
    Key {
        key: u8,
        on: bool,
        velocity: u8,
        verdict: Verdict,
    },
    App {
        key: u8,
        on: bool,
        hand: Hand,
    },
    Place(Place),
    /// (what the song waits for, the pass so far)
    State(Vec<u8>, Report),
    Pass(Report),
    Finished,
    PanelVoice(Address),
    /// what was played while recording, from its first note
    Take(Vec<Note>),
    /// the same from the last minutes
    Past(Vec<Note>),
    /// a knob of the panel: controller and value
    Knob(u8, u8),
    /// the pedal, when it turns the page
    Pedal,
    /// what the looper does and how many layers it has
    Loop(looper::State, usize),
    /// the looper has no room for this sound
    LoopFull,
}

pub struct Engine {
    tx: Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(emit: impl Fn(Event) + Send + 'static) -> Engine {
        let (tx, rx) = channel();
        let midi = tx.clone();
        let thread = std::thread::Builder::new()
            .name("keys".into())
            .spawn(move || Desk::new(midi, Box::new(emit)).run(rx))
            .ok();
        Engine { tx, thread }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Count {
    left: u8,
    beat: f64,
    next: Instant,
    first: bool,
}

struct Beat {
    rhythm: &'static rhythm::Rhythm,
    bpm: f64,
    step: usize,
    next: Instant,
}

impl Beat {
    fn length(&self) -> Duration {
        let steps = self.rhythm.steps() as f64 / self.rhythm.beats as f64;
        Duration::from_secs_f64(60.0 / self.bpm.clamp(20.0, 400.0) / steps)
    }
}

/// How long what was played is remembered.
const PAST: f64 = 300.0;
const PAST_NOTES: usize = 20_000;

/// What the player plays, being recorded.
struct Take {
    from: Instant,
    notes: Vec<Note>,
    /// indices of notes whose key is down, and of those only the pedal holds
    held: Vec<usize>,
    lifted: Vec<usize>,
}

impl Take {
    fn new() -> Take {
        Take {
            from: Instant::now(),
            notes: vec![],
            held: vec![],
            lifted: vec![],
        }
    }

    fn down(&mut self, key: u8, velocity: u8) {
        let now = self.from.elapsed().as_secs_f64();
        self.held.push(self.notes.len());
        self.notes.push(Note {
            start: now,
            end: now,
            key,
            velocity,
            hand: Hand::Right,
        });
    }

    fn up(&mut self, key: u8, pedal: bool) {
        let Some(i) = self.held.iter().position(|i| self.notes[*i].key == key) else {
            return;
        };
        let i = self.held.remove(i);
        self.notes[i].end = self.from.elapsed().as_secs_f64();
        if pedal {
            self.lifted.push(i);
        }
    }

    fn pedal_up(&mut self) {
        let now = self.from.elapsed().as_secs_f64();
        for i in self.lifted.drain(..) {
            self.notes[i].end = now;
        }
    }

    /// Forget what is older than [`PAST`].
    fn trim(&mut self) {
        if self.held.is_empty() && self.lifted.is_empty() {
            let old = self.from.elapsed().as_secs_f64() - PAST;
            self.notes.retain(|n| n.end >= old);
        }
        if self.notes.len() > PAST_NOTES {
            *self = Take::new();
        }
    }

    /// The notes so far, from the first one.
    fn notes(&self) -> Vec<Note> {
        let now = self.from.elapsed().as_secs_f64();
        let mut notes = self.notes.clone();
        for i in self.held.iter().chain(&self.lifted) {
            notes[*i].end = now;
        }
        let first = notes.first().map_or(0.0, |n| n.start);
        for n in &mut notes {
            n.start -= first;
            n.end -= first;
        }
        notes
    }
}

struct Desk {
    tx: Sender<Cmd>,
    emit: Box<dyn Fn(Event) + Send>,
    link: Option<Link>,
    looked: Option<Instant>,
    player: Option<Player>,
    running: bool,
    count: Option<Count>,
    /// when the player was last advanced
    last: Instant,
    patch: Option<Patch>,
    tone: Tone,
    /// (key, channel, note) started by the player's keys
    sounding: Vec<(u8, u8, u8)>,
    /// the voices last sent for the song
    song: Vec<Voicing>,
    /// like `sounding`, started by the song
    singing: Vec<(u8, u8, u8)>,
    beat: Option<Beat>,
    /// times of the beats to click, seconds of the song; empty: no clicks
    clicks: Vec<f64>,
    take: Option<Take>,
    past: Take,
    looper: Looper,
    /// when the looper was last advanced
    turned: Instant,
    /// the voice of the panel, when it was told
    panel: Option<Address>,
    pedal_next: bool,
    pedal: bool,
    down: [bool; 128],
    bank: (u8, u8),
    place: Option<(f64, bool)>,
}

impl Desk {
    fn new(tx: Sender<Cmd>, emit: Box<dyn Fn(Event) + Send>) -> Desk {
        Desk {
            tx,
            emit,
            link: None,
            looked: None,
            player: None,
            running: false,
            count: None,
            last: Instant::now(),
            patch: None,
            tone: Tone::default(),
            sounding: vec![],
            song: vec![],
            singing: vec![],
            beat: None,
            clicks: vec![],
            take: None,
            past: Take::new(),
            looper: Looper::default(),
            turned: Instant::now(),
            panel: None,
            pedal_next: false,
            pedal: false,
            down: [false; 128],
            bank: (0, 0),
            place: None,
        }
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            self.watch();
            let cmd = match rx.recv_timeout(self.sleep()) {
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
            };
            // the song first: a key counts at the moment it came
            self.catch_up();
            self.drum();
            self.turn();
            if let Some(c) = cmd {
                self.handle(c);
            }
        }
        self.silence();
        self.quiet();
        if let Some(l) = &mut self.link {
            l.local_control(true);
        }
    }

    /// End every note on every channel of ours.
    fn quiet(&mut self) {
        self.sounding.clear();
        self.singing.clear();
        for ch in SLOTS
            .into_iter()
            .chain(SONG)
            .chain(looper::CHANNELS)
            .chain([DRUMS])
        {
            self.send(&[0xB0 | ch, 64, 0]);
            self.send(&[0xB0 | ch, 123, 0]);
        }
    }

    fn sleep(&self) -> Duration {
        let mut most = if self.link.is_some() { CHECK } else { LOOK };
        if let Some(b) = &self.beat {
            most = most.min(b.next.saturating_duration_since(Instant::now()));
        }
        if let Some(t) = self.looper.next_in() {
            let t = Duration::from_secs_f64(t.clamp(0.0, 10.0));
            most = most.min(t.saturating_sub(self.turned.elapsed()));
        }
        if !self.running {
            return most;
        }
        if let Some(c) = &self.count {
            return most.min(c.next.saturating_duration_since(Instant::now()));
        }
        let Some(p) = &self.player else { return most };
        let Some(mut next) = p.next_in() else {
            return most;
        };
        let pos = p.position();
        let click = self.clicks.partition_point(|t| *t <= pos + 1e-9);
        if let Some(t) = self.clicks.get(click) {
            next = next.min((t - pos) / p.speed());
        }
        let next = Duration::from_secs_f64(next.clamp(0.0, 1.0));
        most.min(next.saturating_sub(self.last.elapsed()))
    }

    /// Notices a keyboard that came or went.
    fn watch(&mut self) {
        if self.link.as_ref().is_some_and(|l| !l.alive()) {
            self.link = None;
            self.looked = None;
            for key in 0..128 {
                self.key_up(key);
            }
            (self.emit)(Event::Link(None));
        }
        if self.link.is_none() && self.looked.is_none_or(|t| t.elapsed() >= LOOK) {
            let first = self.looked.is_none();
            self.looked = Some(Instant::now());
            let tx = self.tx.clone();
            self.link = Link::open(move |m| {
                let _ = tx.send(Cmd::Midi(m));
            });
            if let Some(l) = &self.link {
                let name = l.name.clone();
                // it knows nothing of us yet
                let (patch, tone) = (self.patch.take(), self.tone);
                self.set_tone(tone, true);
                self.set_patch(patch);
                (self.emit)(Event::Link(Some(name)));
            } else if first {
                (self.emit)(Event::Link(None));
            }
        }
    }

    fn send(&mut self, m: &[u8]) {
        if let Some(l) = &mut self.link {
            l.send(m);
        }
    }

    fn silence(&mut self) {
        let mut out = vec![];
        if let Some(p) = &mut self.player {
            p.release_all(&mut out);
        }
        self.flush(out);
        self.hush_song();
    }

    fn hush_song(&mut self) {
        self.singing.clear();
        for ch in SONG {
            self.send(&[0xB0 | ch, 123, 0]);
        }
    }

    /// The voices of what the app plays.
    fn song_voices(&self) -> Vec<Voicing> {
        let mut voices = match &self.patch {
            Some(p) if self.tone.own_sound => p.voices.clone(),
            _ => vec![Voicing {
                slot: 0,
                address: self.tone.hand,
                controls: PLAIN,
                shift: 0,
                low: 0,
                high: 127,
            }],
        };
        for c in voices.iter_mut().flat_map(|v| &mut v.controls) {
            if c.0 == 7 {
                // as loud as the player's own keys at the full app volume
                let full = if self.tone.own_sound { c.1 as u32 } else { 127 };
                c.1 = (full * self.tone.hand_volume.min(127) as u32 / 127) as u8;
            }
        }
        voices
    }

    fn set_song(&mut self) {
        let new = self.song_voices();
        let old = std::mem::replace(&mut self.song, new.clone());
        self.send_voices(SONG, &old, &new);
    }

    /// Send only what is different: a knob must not cut the notes being held.
    fn set_patch(&mut self, new: Option<Patch>) {
        let old = std::mem::replace(&mut self.patch, new.clone());
        let voices = |p: &Option<Patch>| p.as_ref().map_or(vec![], |p| p.voices.clone());
        self.send_voices(SLOTS, &voices(&old), &voices(&new));
        self.set_song();
        if old.is_some() != new.is_some() {
            if let Some(l) = &mut self.link {
                l.local_control(new.is_none());
            }
        }
    }

    fn send_voices(&mut self, channels: [u8; 3], old: &[Voicing], new: &[Voicing]) {
        let voice = |v: &[Voicing], slot| v.iter().find(|v| v.slot == slot).copied();
        for (slot, ch) in channels.into_iter().enumerate() {
            let (was, is) = (voice(old, slot), voice(new, slot));
            let same = was.is_some() && was.map(|v| v.address) == is.map(|v| v.address);
            if was.is_some() && !same {
                self.send(&[0xB0 | ch, 123, 0]);
            }
            let Some(is) = is else { continue };
            if !same {
                for m in is.address.select(ch) {
                    self.send(&m);
                }
            }
            for (i, (c, v)) in is.controls.into_iter().enumerate() {
                if !same || was.is_some_and(|w| w.controls[i] != (c, v)) {
                    self.send(&[0xB0 | ch, c, v]);
                }
            }
        }
    }

    fn set_tone(&mut self, new: Tone, all: bool) {
        let old = std::mem::replace(&mut self.tone, new);
        if all {
            self.song.clear();
        }
        self.set_song();
        self.send(&[0xB0 | DRUMS, 7, new.drum_volume.min(127)]);
        if all || old.cents != new.cents {
            for ch in SLOTS.into_iter().chain(SONG).chain(looper::CHANNELS) {
                self.tune(ch);
            }
        }
        if old.transpose != new.transpose {
            // the app's notes end by the key they started with
            self.hush_song();
        }
        for (address, old, new) in [
            (0x00, old.reverb, new.reverb),
            (0x20, old.chorus, new.chorus),
        ] {
            if let Some(kind) = new.filter(|_| all || old != new) {
                self.send(&[0xF0, 0x43, 0x10, 0x4C, 2, 1, address, kind, 0, 0xF7]);
            }
        }
    }

    /// Start a key of the player in the app's sound.
    fn play(&mut self, key: u8, velocity: u8) {
        let Some(p) = &self.patch else { return };
        let velocity = touch(self.tone.touch, velocity);
        let up = self.tone.transpose as i32;
        let notes: Vec<(u8, u8, u8)> = p
            .voices
            .iter()
            .filter(|v| (v.low..=v.high).contains(&key))
            .filter_map(|v| {
                let note = u8::try_from(key as i32 + v.shift as i32 + up).ok()?;
                (note < 128).then_some((key, SLOTS[v.slot], note))
            })
            .collect();
        for (_, ch, note) in &notes {
            self.send(&[0x90 | ch, *note, velocity]);
        }
        self.sounding.extend(notes);
    }

    /// End what the key started, though the sound may have changed since.
    fn stop(&mut self, key: u8) {
        let (over, on) = std::mem::take(&mut self.sounding)
            .into_iter()
            .partition(|s| s.0 == key);
        self.sounding = on;
        let over: Vec<(u8, u8, u8)> = over;
        for (_, ch, note) in over {
            self.send(&[0x80 | ch, note, 0]);
        }
    }

    fn drum(&mut self) {
        let now = Instant::now();
        let Some(b) = &mut self.beat else { return };
        if now < b.next {
            return;
        }
        let hits: Vec<(u8, u8)> = b.rhythm.hits(b.step).collect();
        b.step = (b.step + 1) % b.rhythm.steps();
        b.next += b.length();
        if b.next < now {
            // the computer slept: no burst of what was missed
            b.next = now + b.length();
        }
        for (key, velocity) in hits {
            self.hit(key, velocity);
        }
    }

    /// Bring the loops to the present.
    fn turn(&mut self) {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.turned).as_secs_f64();
        self.turned = now;
        for m in self.looper.advance(dt) {
            self.send(&m);
        }
        if self.looper.full() {
            self.button(Turn::Go);
        }
    }

    fn button(&mut self, b: Turn) {
        use looper::State;
        match (b, self.looper.state) {
            (Turn::Go, State::First | State::Over) => {
                let bar = self.beat.as_ref().map(|b| {
                    let steps = b.rhythm.steps() as u32;
                    (b.length() * steps).as_secs_f64()
                });
                self.looper.close(bar);
            }
            (Turn::Go, State::Stopped) => self.looper.resume(),
            (Turn::Go, _) => {
                let voices = match &self.patch {
                    Some(p) => p.voices.clone(),
                    None => vec![Voicing {
                        slot: 0,
                        address: self.panel.unwrap_or(self.tone.hand),
                        controls: PLAIN,
                        shift: 0,
                        low: 0,
                        high: 127,
                    }],
                };
                let up = self.patch.as_ref().map_or(0, |_| self.tone.transpose);
                if !self.looper.record(voices, up) {
                    return (self.emit)(Event::LoopFull);
                }
                for (ch, v) in self.looper.sound() {
                    for m in v.address.select(ch) {
                        self.send(&m);
                    }
                    for (c, v) in v.controls {
                        self.send(&[0xB0 | ch, c, v]);
                    }
                    self.tune(ch);
                }
            }
            (Turn::Stop, _) => {
                self.looper.close(None);
                self.looper.stop();
                self.hush_loops(&looper::CHANNELS);
            }
            (Turn::Undo, _) => {
                let gone = self.looper.undo();
                self.hush_loops(&gone);
            }
            (Turn::Clear, _) => {
                self.looper = Looper::default();
                self.hush_loops(&looper::CHANNELS);
            }
        }
        (self.emit)(Event::Loop(self.looper.state, self.looper.layers()));
    }

    fn hush_loops(&mut self, channels: &[u8]) {
        for ch in channels {
            self.send(&[0xB0 | ch, 64, 0]);
            self.send(&[0xB0 | ch, 123, 0]);
        }
    }

    /// RPN 1, fine tuning: 64 is in tune, the ends are a half tone away.
    fn tune(&mut self, ch: u8) {
        let v = (self.tone.cents as i32 * 64 / 100 + 64).clamp(0, 127) as u8;
        for (c, v) in [(101, 0), (100, 1), (6, v), (101, 127), (100, 127)] {
            self.send(&[0xB0 | ch, c, v]);
        }
    }

    fn hit(&mut self, key: u8, velocity: u8) {
        self.send(&[0x90 | DRUMS, key, velocity]);
        self.send(&[0x80 | DRUMS, key, 0]);
    }

    /// Clicks of the song between two of its moments.
    fn click(&mut self, from: f64, to: f64) {
        let at = self.clicks.partition_point(|t| *t <= from + 1e-9);
        let due = self.clicks.get(at).is_some_and(|t| *t <= to + 1e-9);
        // a loop went back to its start
        let again = to < from - 1e-9;
        if due || again {
            self.hit(77, 90);
        }
    }

    fn handle(&mut self, c: Cmd) {
        match c {
            Cmd::Midi(m) => self.midi(&m),
            Cmd::Press(key) => {
                let key = key & 0x7F;
                if self.patch.is_none() {
                    self.send(&[0x90 | SONG[0], key, 90]);
                    self.sounding.push((key, SONG[0], key));
                }
                self.play(key, 90);
                self.key_down(key, 90);
            }
            Cmd::Release(key) => {
                self.stop(key & 0x7F);
                self.key_up(key);
            }
            Cmd::Start {
                song,
                setup,
                count,
                click,
            } => {
                self.silence();
                let (from, to) = setup.section.unwrap_or((0.0, song.length));
                self.clicks.clear();
                if click {
                    for (bar, at) in song.bars.iter().enumerate() {
                        let beats = song.beats.get(bar).copied().unwrap_or(4);
                        let beat = song.beat(bar);
                        self.clicks.extend((0..beats).map(|b| at + b as f64 * beat));
                    }
                    self.clicks.retain(|t| *t >= from - 1e-9 && *t < to - 1e-6);
                }
                let beat = song.beat(song.bar_at(from)) / setup.speed;
                self.player = Some(Player::new(song, setup));
                self.running = true;
                self.last = Instant::now();
                self.count = (count > 0).then_some(Count {
                    left: count,
                    beat,
                    next: self.last,
                    first: true,
                });
                self.place = None;
                if click && count == 0 {
                    self.hit(77, 90);
                }
                self.catch_up();
            }
            Cmd::Pause => {
                self.running = false;
                self.silence();
                self.report_place();
            }
            Cmd::Resume => {
                self.running = self.player.is_some();
                self.last = Instant::now();
                if let Some(c) = &mut self.count {
                    c.next = self.last;
                }
                self.place = None;
                self.report_place();
            }
            Cmd::Stop => {
                self.silence();
                self.player = None;
                self.running = false;
                self.count = None;
            }
            Cmd::Speed(s) => {
                if let Some(p) = &mut self.player {
                    p.set_speed(s);
                }
                self.place = None;
                self.report_place();
            }
            Cmd::Sound(p) => self.set_patch(p),
            Cmd::Tone(t) => self.set_tone(t, false),
            Cmd::Taste => {
                let left = |p: &Patch| p.voices.iter().any(|v| v.slot == 2);
                let left = self.patch.as_ref().is_some_and(left);
                for key in &TASTE[..if left { 4 } else { 3 }] {
                    self.play(*key, 80);
                }
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(700));
                    let _ = tx.send(Cmd::Hush);
                });
            }
            Cmd::Hush => {
                for key in TASTE {
                    if !self.down[key as usize] {
                        self.stop(key);
                    }
                }
            }
            Cmd::Rhythm(None) => self.beat = None,
            Cmd::Rhythm(Some((i, bpm))) => {
                let Some(rhythm) = rhythm::ALL.get(i) else {
                    return;
                };
                match &mut self.beat {
                    Some(b) if std::ptr::eq(b.rhythm, rhythm) => b.bpm = bpm,
                    _ => {
                        self.beat = Some(Beat {
                            rhythm,
                            bpm,
                            step: 0,
                            next: Instant::now(),
                        });
                        self.drum();
                    }
                }
            }
            Cmd::Record(true) => self.take = Some(Take::new()),
            Cmd::Record(false) => {
                if let Some(t) = self.take.take() {
                    (self.emit)(Event::Take(t.notes()));
                }
            }
            Cmd::KeepPast => {
                self.past.trim();
                (self.emit)(Event::Past(self.past.notes()));
            }
            Cmd::Loop(b) => self.button(b),
            Cmd::PedalNext(on) => {
                self.pedal_next = on;
                if on {
                    self.sustain(0);
                }
            }
            Cmd::Panic => {
                self.beat = None;
                self.button(Turn::Clear);
                self.running = false;
                self.quiet();
                self.set_patch(None);
                if let Some(l) = &mut self.link {
                    l.local_control(true);
                }
                self.report_place();
            }
            Cmd::Quit => {}
        }
    }

    fn midi(&mut self, m: &[u8]) {
        match *m {
            // the first layer, or the left voice of a split; the second layer repeats the first
            [0x90 | 0x92, key, v] if v > 0 => {
                self.stop(key);
                self.play(key, v);
                self.key_down(key, v);
            }
            [0x80 | 0x82 | 0x90 | 0x92, key, _] => {
                self.stop(key);
                self.key_up(key);
            }
            [0xB0, 0, v] => self.bank.0 = v,
            [0xB0, 32, v] => self.bank.1 = v,
            [0xC0, program] => {
                let address = Address {
                    msb: self.bank.0,
                    lsb: self.bank.1,
                    program,
                };
                self.panel = Some(address);
                (self.emit)(Event::PanelVoice(address));
            }
            // the knobs of the panel; the window has the same ones and sends them on
            [0xB0, c @ (71 | 74), v] => (self.emit)(Event::Knob(c, v)),
            [0xB0, 64, v] if self.pedal_next => {
                if v >= 64 && !std::mem::replace(&mut self.pedal, true) {
                    (self.emit)(Event::Pedal);
                } else if v < 64 {
                    self.pedal = false;
                }
            }
            [0xB0, 64, v] => self.sustain(v),
            // pedals and wheels go with the notes
            [0xB0, c @ (1 | 11 | 66 | 67), v] => self.everywhere(0xB0, c, v),
            [0xE0, a, b] => self.everywhere(0xE0, a, b),
            _ => {}
        }
    }

    fn sustain(&mut self, v: u8) {
        self.pedal = v >= 64;
        if let Some(p) = &mut self.player {
            p.pedal(self.pedal);
        }
        if !self.pedal {
            self.past.pedal_up();
            if let Some(t) = &mut self.take {
                t.pedal_up();
            }
        }
        self.looper.pedal(self.pedal);
        self.everywhere(0xB0, 64, v);
    }

    /// To every channel of the app's sound.
    fn everywhere(&mut self, status: u8, a: u8, b: u8) {
        if self.patch.is_some() {
            for ch in SLOTS {
                self.send(&[status | ch, a, b]);
            }
        }
    }

    fn key_down(&mut self, key: u8, velocity: u8) {
        let key = key & 0x7F;
        if std::mem::replace(&mut self.down[key as usize], true) {
            return;
        }
        if let Some(t) = &mut self.take {
            t.down(key, velocity);
        }
        self.past.trim();
        self.past.down(key, velocity);
        self.looper.press(key, velocity);
        let mut verdict = Verdict::None;
        let mut out = vec![];
        let live = self.running && self.count.is_none();
        if let Some(p) = self.player.as_mut().filter(|p| live && !p.finished()) {
            let before = p.report().total;
            p.press(key, &mut out);
            let now = p.report().total;
            if now.correct > before.correct {
                verdict = Verdict::Good;
            } else if now.wrong > before.wrong {
                verdict = Verdict::Bad;
            }
            self.last = Instant::now();
        }
        (self.emit)(Event::Key {
            key,
            on: true,
            velocity,
            verdict,
        });
        let any = live && self.player.is_some();
        self.flush(out);
        if any {
            self.report_place();
            self.report_state();
        }
    }

    fn key_up(&mut self, key: u8) {
        let key = key & 0x7F;
        if !std::mem::replace(&mut self.down[key as usize], false) {
            return;
        }
        if let Some(p) = &mut self.player {
            p.release(key);
        }
        // a pedal that turns pages holds nothing
        let pedal = self.pedal && !self.pedal_next;
        if let Some(t) = &mut self.take {
            t.up(key, pedal);
        }
        self.past.up(key, pedal);
        self.looper.release(key);
        (self.emit)(Event::Key {
            key,
            on: false,
            velocity: 0,
            verdict: Verdict::None,
        });
    }

    /// Bring the song to the present.
    fn catch_up(&mut self) {
        let now = Instant::now();
        if !self.running {
            return;
        }
        while let Some(c) = &mut self.count {
            if now < c.next {
                return self.report_place();
            }
            if c.left == 0 {
                self.last = c.next;
                self.count = None;
                self.place = None;
                if !self.clicks.is_empty() {
                    self.hit(77, 90);
                }
                break;
            }
            let key = if c.first { 76 } else { 77 };
            c.first = false;
            c.left -= 1;
            c.next += Duration::from_secs_f64(c.beat);
            self.place = None;
            self.hit(key, 100);
        }
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let mut out = vec![];
        let Some(p) = &mut self.player else { return };
        let from = p.position();
        p.advance(dt, &mut out);
        let to = p.position();
        let news = !out.is_empty();
        if p.finished() {
            self.running = false;
        }
        self.click(from, to);
        self.flush(out);
        self.report_place();
        if news {
            self.report_state();
        }
    }

    fn flush(&mut self, out: Vec<Out>) {
        // the player's hand moves with the transposition only in the app's sound
        let up = match self.patch {
            Some(_) => self.tone.transpose as i32,
            None => 0,
        };
        for o in out {
            match o {
                Out::On {
                    key,
                    velocity,
                    hand,
                } => {
                    let notes: Vec<(u8, u8, u8)> = self
                        .song
                        .iter()
                        .filter(|v| (v.low..=v.high).contains(&key))
                        .map(|v| {
                            let note = (key as i32 + v.shift as i32 + up).clamp(0, 127);
                            (key, SONG[v.slot], note as u8)
                        })
                        .collect();
                    for (_, ch, note) in &notes {
                        self.send(&[0x90 | ch, *note, velocity.clamp(1, 127)]);
                    }
                    self.singing.extend(notes);
                    (self.emit)(Event::App {
                        key,
                        on: true,
                        hand,
                    });
                }
                Out::Off { key, hand } => {
                    let (over, on) = std::mem::take(&mut self.singing)
                        .into_iter()
                        .partition(|s| s.0 == key);
                    self.singing = on;
                    let over: Vec<(u8, u8, u8)> = over;
                    for (_, ch, note) in over {
                        self.send(&[0x80 | ch, note, 0]);
                    }
                    (self.emit)(Event::App {
                        key,
                        on: false,
                        hand,
                    });
                }
                Out::Waiting => {}
                Out::Pass(r) => (self.emit)(Event::Pass(r)),
                Out::Finished => (self.emit)(Event::Finished),
            }
        }
    }

    fn report_state(&self) {
        if let Some(p) = &self.player {
            (self.emit)(Event::State(p.waiting().collect(), p.report().clone()));
        }
    }

    /// Only when the window's own reckoning would go wrong: a start, a stop or a jump.
    fn report_place(&mut self) {
        let Some(p) = &self.player else { return };
        let now = Instant::now();
        let speed = p.speed();
        let mut pos = p.position();
        if let Some(c) = &self.count {
            let left = c.next.saturating_duration_since(now).as_secs_f64();
            pos -= (left + c.left as f64 * c.beat) * speed;
        }
        let still = self.count.is_none() && p.waiting().next().is_some();
        let moving = self.running && !p.finished() && !still;
        // where the song would have been at time zero, had it moved all along: constant while it moves
        let line = pos - since_zero(now) * speed * moving as u8 as f64;
        let same = |(l, m): (f64, bool)| m == moving && (l - line).abs() < 0.02;
        if !self.place.is_some_and(same) {
            self.place = Some((line, moving));
            (self.emit)(Event::Place(Place {
                pos,
                speed,
                moving,
                at: now,
            }));
        }
    }
}

fn since_zero(now: Instant) -> f64 {
    static ZERO: OnceLock<Instant> = OnceLock::new();
    now.saturating_duration_since(*ZERO.get_or_init(|| now))
        .as_secs_f64()
}

/// How hard the voice is hit for a key played this hard.
fn touch(kind: u8, velocity: u8) -> u8 {
    let v = velocity.min(127) as f64 / 127.0;
    let v = match kind {
        0 => v.powf(0.6),
        2 => v.powf(1.6),
        3 => 0.75,
        _ => return velocity,
    };
    (v * 127.0).round().clamp(1.0, 127.0) as u8
}

/// Beats before the first note: `bars` to get ready when the song will not wait.
pub fn count_in(mode: Mode, beats: u8, bars: u8) -> u8 {
    match mode {
        Mode::Along => beats.clamp(2, 8) * bars,
        Mode::Listen | Mode::Wait => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_keeps_the_ends_and_the_order() {
        for kind in 0..4 {
            let v: Vec<u8> = (1..=127).map(|v| touch(kind, v)).collect();
            assert!(v.windows(2).all(|w| w[0] <= w[1]), "{kind}");
            assert!(v.iter().all(|v| (1..=127).contains(v)));
        }
        assert!(touch(0, 50) > 50 && touch(2, 50) < 50);
        assert_eq!((touch(1, 50), touch(3, 1), touch(3, 127)), (50, 95, 95));
    }

    fn desk() -> (Desk, Receiver<Event>) {
        let (tx, rx) = channel();
        let (cmd, _) = channel();
        let desk = Desk::new(cmd, Box::new(move |e| drop(tx.send(e))));
        (desk, rx)
    }

    #[test]
    fn a_key_ends_what_it_started_though_the_sound_changed() {
        let (mut d, _rx) = desk();
        let mut s = crate::sounds::Sound::new(2);
        s.layers[1] = Some(crate::sounds::Layer::new(108));
        s.layers[2] = Some(crate::sounds::Layer::new(90));
        d.handle(Cmd::Sound(s.patch()));
        d.midi(&[0x90, 72, 80]);
        d.midi(&[0x90, 40, 80]);
        assert_eq!(
            d.sounding,
            [(72, SLOTS[0], 72), (72, SLOTS[1], 72), (40, SLOTS[2], 40)]
        );
        d.handle(Cmd::Tone(Tone {
            transpose: 5,
            ..Tone::default()
        }));
        d.midi(&[0x80, 72, 0]);
        assert_eq!(d.sounding, [(40, SLOTS[2], 40)]);
        d.midi(&[0x90, 60, 80]);
        assert!(d.sounding.contains(&(60, SLOTS[0], 65)));
        // the second layer of the panel's own voice says the same again
        d.midi(&[0x91, 60, 80]);
        assert_eq!(d.sounding.len(), 3);
    }

    #[test]
    fn a_song_plays_in_the_players_sound_and_leaves_no_note_behind() {
        let (mut d, _rx) = desk();
        let on = |key| Out::On {
            key,
            velocity: 80,
            hand: Hand::Right,
        };
        let off = |key| Out::Off {
            key,
            hand: Hand::Right,
        };
        let own = Tone {
            own_sound: true,
            hand_volume: 127,
            ..Tone::default()
        };
        d.handle(Cmd::Tone(own));
        // no sound chosen: the voice of the settings
        d.flush(vec![on(60)]);
        assert_eq!(d.singing, [(60, SONG[0], 60)]);
        d.flush(vec![off(60)]);
        let mut s = crate::sounds::Sound::new(2);
        let mut strings = crate::sounds::Layer::new(108);
        strings.octave = 1;
        s.layers[1] = Some(strings);
        d.handle(Cmd::Sound(s.patch()));
        assert_eq!(d.song, s.patch().unwrap().voices);
        d.flush(vec![on(60)]);
        assert_eq!(d.singing, [(60, SONG[0], 60), (60, SONG[1], 72)]);
        // another sound while the key is down
        d.handle(Cmd::Sound(None));
        d.flush(vec![off(60)]);
        assert!(d.singing.is_empty());
        // a fixed voice stays whatever the player's sound is
        d.handle(Cmd::Tone(Tone::default()));
        d.handle(Cmd::Sound(s.patch()));
        assert_eq!(d.song.len(), 1);
    }

    #[test]
    fn a_recording_starts_with_its_first_note_and_the_pedal_holds() {
        let (mut d, rx) = desk();
        d.handle(Cmd::Record(true));
        std::thread::sleep(Duration::from_millis(30));
        d.midi(&[0xB0, 64, 127]);
        d.midi(&[0x90, 60, 80]);
        d.midi(&[0x80, 60, 0]);
        std::thread::sleep(Duration::from_millis(30));
        d.midi(&[0xB0, 64, 0]);
        d.midi(&[0x90, 62, 70]);
        d.handle(Cmd::Record(false));
        let take = rx.try_iter().find_map(|e| match e {
            Event::Take(n) => Some(n),
            _ => None,
        });
        let take = take.unwrap();
        assert_eq!(take.len(), 2);
        assert_eq!((take[0].start, take[0].key), (0.0, 60));
        assert!(take[0].end >= 0.03 && take[1].start >= take[0].end);
        assert_eq!(take[1].velocity, 70);
    }

    #[test]
    fn what_was_played_is_kept_without_recording_and_the_pedal_can_turn_pages() {
        let (mut d, rx) = desk();
        d.midi(&[0x90, 60, 80]);
        std::thread::sleep(Duration::from_millis(20));
        d.midi(&[0x80, 60, 0]);
        d.midi(&[0x90, 64, 80]);
        d.handle(Cmd::KeepPast);
        let past = rx.try_iter().find_map(|e| match e {
            Event::Past(n) => Some(n),
            _ => None,
        });
        let past = past.unwrap();
        assert_eq!((past.len(), past[0].start), (2, 0.0));
        assert!(past[0].end >= 0.02);
        d.handle(Cmd::PedalNext(true));
        for v in [127, 127, 0, 127] {
            d.midi(&[0xB0, 64, v]);
        }
        d.midi(&[0xB0, 74, 30]);
        let all: Vec<Event> = rx.try_iter().collect();
        let pages = all.iter().filter(|e| matches!(e, Event::Pedal)).count();
        assert_eq!(pages, 2);
        assert!(all.iter().any(|e| matches!(e, Event::Knob(74, 30))));
    }

    #[test]
    fn the_looper_takes_the_sound_with_it_and_panic_empties_it() {
        // before the desk: its first turn counts from its creation
        let started = Instant::now();
        let (mut d, _rx) = desk();
        let mut s = crate::sounds::Sound::new(2);
        s.layers[1] = Some(crate::sounds::Layer::new(108));
        d.handle(Cmd::Sound(s.patch()));
        d.handle(Cmd::Loop(Turn::Go));
        d.midi(&[0x90, 60, 80]);
        std::thread::sleep(Duration::from_millis(350));
        d.turn();
        d.midi(&[0x80, 60, 0]);
        d.handle(Cmd::Loop(Turn::Go));
        assert_eq!(d.looper.state, looper::State::Playing);
        // the loop is as long as the take, and a busy runner oversleeps
        assert!(d.sleep() <= started.elapsed());
        d.handle(Cmd::Panic);
        assert_eq!(
            (d.looper.state, d.looper.layers()),
            (looper::State::Empty, 0)
        );
    }

    /// Plays aloud on a connected PSR-E473, one part every 4 seconds; record its USB audio
    /// next to it to hear or measure each:
    /// Every ready sound for 0.8 s, to be recorded and measured: none may be silent.
    #[test]
    #[ignore = "needs the keyboard and makes sound"]
    fn every_ready_sound() {
        let (tx, rx) = channel();
        let engine = Engine::start(move |e| {
            let _ = tx.send(e);
        });
        let linked = rx.recv_timeout(Duration::from_secs(3));
        assert!(matches!(linked, Ok(Event::Link(Some(_)))), "{linked:?}");
        let zero = Instant::now();
        for (i, (_, p)) in crate::sounds::presets().iter().enumerate() {
            let at = Duration::from_millis(800 * i as u64);
            std::thread::sleep(at.saturating_sub(zero.elapsed()));
            println!("{} | {}", p.name, p.text());
            engine.send(Cmd::Sound(p.patch()));
            engine.send(Cmd::Taste);
        }
        std::thread::sleep(Duration::from_millis(800));
    }

    /// `cargo test -p haze-keys -- --ignored --nocapture on_the_real_keyboard`
    #[test]
    #[ignore = "needs the keyboard and makes sound"]
    fn on_the_real_keyboard() {
        let (tx, rx) = channel();
        let engine = Engine::start(move |e| {
            let _ = tx.send(e);
        });
        let linked = rx.recv_timeout(Duration::from_secs(3));
        assert!(matches!(linked, Ok(Event::Link(Some(_)))), "{linked:?}");
        let zero = Instant::now();
        let until = |s: u64| {
            std::thread::sleep(Duration::from_secs(s).saturating_sub(zero.elapsed()));
        };
        let lesson = &crate::lessons::built_in()[0];

        // 0 s: four clicks and nothing else
        let setup = lesson.setup(0, Mode::Along, 100);
        engine.send(Cmd::Start {
            song: lesson.song.clone(),
            setup,
            count: 4,
            click: false,
        });
        until(2);
        engine.send(Cmd::Stop);
        // 4 s: the app plays
        until(4);
        engine.send(Cmd::Start {
            song: lesson.song.clone(),
            setup: lesson.setup(2, Mode::Listen, 100),
            count: 0,
            click: true,
        });
        until(7);
        engine.send(Cmd::Stop);
        // 8 s: a chosen voice, the keyboard's own sound off
        until(8);
        let mut split = crate::sounds::Sound::new(2);
        split.layers[1] = Some(crate::sounds::Layer::new(108));
        split.layers[2] = Some(crate::sounds::Layer::new(90));
        engine.send(Cmd::Sound(split.patch()));
        engine.send(Cmd::Taste);
        // 12 s: wait mode, right keys from the screen
        until(12);
        engine.send(Cmd::Sound(None));
        let setup = lesson.setup(0, Mode::Wait, 100);
        while rx.try_recv().is_ok() {}
        engine.send(Cmd::Start {
            song: lesson.song.clone(),
            setup,
            count: 0,
            click: false,
        });
        let mut good = 0;
        for e in rx.iter() {
            match e {
                Event::State(want, _) => {
                    for k in want {
                        engine.send(Cmd::Press(k));
                        engine.send(Cmd::Release(k));
                    }
                }
                Event::Key {
                    verdict: Verdict::Good,
                    ..
                } => good += 1,
                Event::Key { verdict, .. } => assert_ne!(verdict, Verdict::Bad),
                _ => {}
            }
            if good == 4 {
                break;
            }
        }
        engine.send(Cmd::Stop);
        // 16 s: drums
        until(16);
        engine.send(Cmd::Rhythm(Some((4, 120.0))));
        until(19);
        engine.send(Cmd::Rhythm(None));
        until(20);
        drop(engine);
    }
}
