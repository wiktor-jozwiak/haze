//! The signal strip of PC mode: every stage the PC engine runs, in the order it runs them, and
//! what the pointer does to it: moving gear, dropping gear of the browser on the chain, taking
//! gear off it.
//!
//! The order is a [`Route`]. A preset without one of its own follows the usual order of the
//! engine (`haze_dsp::chain`), which is not the KATANA layout: each kind of effect has a place on
//! its side of the amp, the delays come after the amp in every pattern, and PEDAL FX and FX LOOP
//! are not played. Moving a block to a place that a KATANA chain has edits the patch, so the amp
//! hears it too; any other place goes into the preset's Studio document, for the PC engine only.
use super::gear_look::{self, look, Family};
use super::rack_ui::{
    block_look, model_name, starts_pre, twin_blocks, twin_patch, Rig, Twin, KINDS,
};
use super::{eq2_pos_ref, eq2_switch_ref};
use super::{nice, s, App};
use crate::{ChainSlot, ChainWire, DragItem, DropSpot, GearGroup, GearLook, GearModel};
use haze_dsp::rack::{Block, Kind, LIMIT};
use haze_dsp::{Fork, Fx, Host, Route, Seg, Split, Unit, SPLITS, TWINS};
use katana_core::chain::{Node, Routing, PATTERNS};
use slint::{Color, Model, VecModel};
use std::rc::Rc;

#[path = "pc_chain/gear_find.rs"]
mod gear_find;
pub(super) use gear_find::Heard;

/// What the stage shows. `Block` is the block of the inspector (the preset's amp included).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) enum Stage {
    #[default]
    Block,
    /// a rack block by its id, so the selection follows it when it moves
    Rack(u32),
    /// a second copy of a preset block, by its id: the inspector edits the copy
    Twin(u32),
    CabA,
    AmpB,
    CabB,
    /// the mixer of this split
    Mix(u8),
}

/// Slot kinds, as the UI knows them (`ChainSlot.kind`, `stage-kind`, `DragItem.kind`).
const BLOCK: i32 = 0;
const RACK: i32 = 1;
const AMP_A: i32 = 2;
const CAB_A: i32 = 3;
const AMP_B: i32 = 4;
const CAB_B: i32 = 5;
const ADD_PRE: i32 = 6;
const ADD_POST: i32 = 7;
/// where the line of a split chain forks, and where its two paths are mixed again
const SPLIT: i32 = 8;
const MIX: i32 = 9;
const SPLITS_FULL: &str = "A chain takes three splits: move or remove one of them";
/// `ChainSlot.section` of a second copy of a preset block: its kind is `BLOCK` and its index
/// the id. (0 and 1 are the two halves of the EQ.)
const COPY: i32 = 2;
/// Kinds of `DragItem` that come from the gear browser: a rack model (`index` in `KINDS`), a
/// type of a KATANA block (`index`: 0 booster, 1 MOD or FX, 2 delay, 3 reverb), an amp, a
/// cabinet, a block that was taken off the chain (`index` in `Fx::ALL`).
const NEW_RACK: i32 = 10;
const NEW_TYPE: i32 = 11;
const NEW_AMP: i32 = 12;
const NEW_CAB: i32 = 13;
const OFF_CHAIN: i32 = 14;
/// a split that is not on the chain yet
const NEW_SPLIT: i32 = 15;

/// `DropSpot.action`
const INSERT: i32 = 1;
const REPLACE: i32 = 2;
const REMOVE: i32 = 3;
const REFUSED: i32 = 4;

/// What the engine makes of an effect type in the MOD or FX slot.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    Comp,
    Eq,
    Unit,
    Modulation,
}

/// Must agree with the type matches in `App::sync_dsp`.
fn class_of(ty: &str) -> Option<Class> {
    const UNITS: [&str; 21] = [
        "T.WAH",
        "AUTO WAH",
        "PEDAL WAH",
        "WAH 95E",
        "OCTAVE",
        "HEAVY OCTAVE",
        "HEAVY OCT",
        "PITCH SHIFTER",
        "PITCH SHIFT",
        "HARMONIST",
        "PEDAL BEND",
        "SLOW GEAR",
        "VIBRATO",
        "RING MOD",
        "HUMANIZER",
        "SLICER",
        "AC.GUITAR SIM",
        "AC.PROCESSOR",
        "AC.GTR SIM",
        "AC.PROCESS",
        "GUITAR SIM",
    ];
    const MODULATION: [&str; 9] = [
        "CHORUS", "FLANGER", "PHASER", "TREMOLO", "ROTARY", "UNI-V", "VIBE", "FLNGR", "DC-30",
    ];
    if ty == "COMP" || ty == "LIMITER" {
        Some(Class::Comp)
    } else if ty.contains(" EQ") || ty == "GEQ" || ty == "PEQ" {
        Some(Class::Eq)
    } else if UNITS.contains(&ty) {
        Some(Class::Unit)
    } else if MODULATION.iter().any(|m| ty.contains(m)) {
        Some(Class::Modulation)
    } else {
        None
    }
}

/// One preset block with everything its place depends on.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    /// None: the PC engine has nothing for it
    fx: Option<Fx>,
    node: Node,
    on: bool,
    pre: bool,
    /// effect type in the MOD and FX slots
    ty: String,
    /// not taken off the chain
    shown: bool,
    look: GearLook,
}

fn fx_of(n: Node) -> Option<Fx> {
    Some(match n {
        Node::Ns => Fx::Gate,
        Node::Eq => Fx::Eq,
        Node::Mod => Fx::Mod,
        Node::Fx => Fx::Fx,
        Node::Booster => Fx::Booster,
        Node::Delay => Fx::Delay,
        Node::Delay2 => Fx::Delay2,
        Node::Reverb => Fx::Reverb,
        _ => return None,
    })
}

pub(super) fn node_of(fx: Fx) -> Node {
    match fx {
        Fx::Gate => Node::Ns,
        Fx::Eq | Fx::Eq2 => Node::Eq,
        Fx::Mod => Node::Mod,
        Fx::Fx => Node::Fx,
        Fx::Booster => Node::Booster,
        Fx::Delay => Node::Delay,
        Fx::Delay2 => Node::Delay2,
        Fx::Reverb => Node::Reverb,
    }
}

/// Of two effects of one of these classes the engine only runs the first one that is on.
fn ousted(parts: &[Part], p: &Part) -> bool {
    let class = class_of(&p.ty);
    let first = |o: &Part| o.fx == Some(Fx::Mod) && o.on && class_of(&o.ty) == class;
    p.fx == Some(Fx::Fx) && p.on && class != Some(Class::Unit) && parts.iter().any(first)
}

/// Whether the engine has a part for the block as it is set now.
fn played(parts: &[Part], p: &Part) -> bool {
    match p.fx {
        None => false,
        Some(Fx::Mod | Fx::Fx) => class_of(&p.ty).is_some() && !ousted(parts, p),
        _ => true,
    }
}

/// The engine's own order for these settings. Must agree with `haze_dsp::chain`.
fn usual(parts: &[Part], blocks: &[Block], twins: &[Twin]) -> Route {
    let mut ranked: Vec<((i32, i32), Unit)> = Vec::new();
    for p in parts {
        let Some(fx) = p.fx else { continue };
        let side = !p.pre as i32;
        let place = match fx {
            Fx::Gate => (0, 0),
            Fx::Eq => (side, 2),
            Fx::Eq2 => (side, 3),
            Fx::Booster => (0, 8),
            Fx::Mod | Fx::Fx => (
                side,
                match class_of(&p.ty).filter(|_| !ousted(parts, p)) {
                    Some(Class::Comp) => 1,
                    Some(Class::Eq) => 4,
                    Some(Class::Modulation) => 7,
                    _ => 5 + (fx == Fx::Fx) as i32,
                },
            ),
            Fx::Delay => (2, 0),
            Fx::Delay2 => (2, 1),
            Fx::Reverb => (2, 2),
        };
        ranked.push((place, Unit::Fx(fx)));
    }
    ranked.sort_by_key(|r| r.0);
    let side = |n: i32| {
        let of = ranked.iter().filter(move |(r, _)| r.0 == n);
        of.map(|(_, u)| *u)
    };
    let racks = |pre: bool| {
        let of = blocks.iter().filter(move |b| b.pre == pre);
        of.map(|b| Unit::Rack(b.id))
    };
    Route {
        pre: side(0).chain(racks(true)).collect(),
        a2: side(1).collect(),
        // a copy has no usual place: an order of its own says where it is
        main: side(2)
            .chain(racks(false))
            .chain(twins.iter().map(|t| Unit::Rack(t.id)))
            .collect(),
        ..Default::default()
    }
}

/// A stored order brought up to date: every block of the preset is in it once, and without a
/// second amp nothing sits on a branch. The splits keep their numbers.
fn reconcile(order: &Route, usual: &Route, dual: bool) -> Route {
    let mut r = order.clone();
    let splits = r.forks().len();
    let there = |seg: &Seg| seg.fork().is_none_or(|n| n < splits);
    for seg in Seg::ALL.into_iter().filter(there) {
        r.seg_mut(seg).retain(|u| usual.find(*u).is_some());
    }
    for (seg, unit) in usual.units() {
        if r.find(unit).is_none() {
            r.seg_mut(seg).push(unit);
        }
    }
    if !dual {
        let mut front = std::mem::take(&mut r.a1);
        front.append(&mut r.b1);
        let to = end_of(&r, Host::Pre);
        r.seg_mut(to).append(&mut front);
        let mut between = std::mem::take(&mut r.loop_b);
        r.lp.append(&mut between);
        let mut back = std::mem::take(&mut r.b2);
        back.append(&mut r.main);
        r.main = back;
        let mut forks = r.forks();
        for f in &mut forks {
            f.at = match f.at {
                Host::A1 | Host::B1 => Host::Pre,
                Host::LoopB => Host::Loop,
                Host::B2 => Host::Main,
                at => at,
            };
        }
        r.set_forks(forks);
    }
    r
}

/// Whether two orders are the same as far as the blocks on the strip go.
fn alike(a: &Route, b: &Route, dual: bool, on_strip: &dyn Fn(Unit) -> bool) -> bool {
    let line = |r: &Route, segs: &[Seg]| -> Vec<Unit> {
        let all = segs.iter().flat_map(|s| r.seg(*s).iter().copied());
        all.filter(|u| on_strip(*u)).collect()
    };
    let same = |segs: &[Seg]| line(a, segs) == line(b, segs);
    if dual {
        Seg::ALL.iter().all(|s| same(&[*s]))
    } else {
        same(&[Seg::Pre, Seg::A1, Seg::B1])
            && same(&[Seg::Loop])
            && same(&[Seg::A2, Seg::B2, Seg::Main])
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Item {
    Unit(Unit),
    AmpA,
    CabA,
    AmpB,
    CabB,
    AddPre,
    AddPost,
    /// the fork of split `n` and its mixer
    Split(u8),
    Mix(u8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Placed {
    item: Item,
    /// 0 the common line, 1 the upper branch, 2 the lower one; 3 and 4 the paths of a split
    /// inside branch A, 5 and 6 inside branch B
    row: i32,
    x: f32,
    w: f32,
}

/// A piece of cable: along a row (`rows` alike) or from one row to another (`x0 == x1`, with a
/// junction on row `rows.0`). x in strip units, `IN` / `OUT` for the sockets.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wire {
    x0: f32,
    x1: f32,
    rows: (i32, i32),
}

const IN: f32 = -1.0;
const OUT: f32 = -2.0;

/// A place a block can be put: in front of the unit that is `at` in its segment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Gap {
    seg: Seg,
    at: usize,
    x: f32,
    row: i32,
}

#[derive(Default, Debug)]
struct Plan {
    slots: Vec<Placed>,
    gaps: Vec<Gap>,
    wires: Vec<Wire>,
    /// where the room for a dragged block was left, and its row
    hole: (f32, i32),
    units: f32,
    /// where the second amp's branches leave the line and come back
    split: f32,
    join: f32,
    /// a split inside a branch: the strip needs its two extra rows per branch
    deep: bool,
}

const AMP_W: f32 = 1.85;
const CAB_W: f32 = 1.42;
const ADD_W: f32 = 0.6;
const FORK: f32 = 0.4;
const SPLIT_W: f32 = 0.55;
const MIX_W: f32 = 0.7;

/// The cable along one row, broken where the line is in two.
struct Line {
    row: i32,
    from: f32,
}

impl Line {
    /// Fork to rows `a` and `b` at `x0`, and back at `x1`.
    fn fork(&mut self, wires: &mut Vec<Wire>, x0: f32, x1: f32, a: i32, b: i32) {
        let row = self.row;
        wires.push(Wire {
            x0: self.from,
            x1: x0,
            rows: (row, row),
        });
        for x in [x0, x1] {
            for to in [a, b] {
                wires.push(Wire {
                    x0: x,
                    x1: x,
                    rows: (row, to),
                });
            }
        }
        self.from = x1;
    }

    fn end(self, wires: &mut Vec<Wire>, x1: f32) {
        wires.push(Wire {
            x0: self.from,
            x1,
            rows: (self.row, self.row),
        });
    }
}

struct Layout<'a> {
    route: &'a Route,
    width: &'a dyn Fn(Unit) -> Option<f32>,
    dual: bool,
    hole: Option<(Seg, usize, f32)>,
    out: Plan,
}

impl Layout<'_> {
    fn run(&mut self, x: &mut f32, seg: Seg, row: i32) {
        let units = self.route.seg(seg);
        for at in 0..=units.len() {
            let unit = units.get(at).copied();
            let w = unit.map(self.width);
            if w == Some(None) {
                continue;
            }
            // without a second amp the line goes on: the place is the first one of `Main`
            let last_of_a2 = seg == Seg::A2 && unit.is_none();
            let a2_forks = self.route.forks().iter().any(|f| f.at == Host::A2);
            if self.dual || !last_of_a2 || a2_forks {
                self.out.gaps.push(Gap {
                    seg,
                    at,
                    x: *x,
                    row,
                });
            }
            if let Some((s, a, w)) = self.hole {
                if (s, a) == (seg, at) {
                    self.out.hole = (*x, row);
                    *x += w;
                }
            }
            if let (Some(unit), Some(Some(w))) = (unit, w) {
                self.put(x, Item::Unit(unit), w, row);
            }
        }
    }

    fn put(&mut self, x: &mut f32, item: Item, w: f32, row: i32) {
        self.out.slots.push(Placed {
            item,
            row,
            x: *x,
            w,
        });
        *x += w;
    }

    /// The segment of `host` and its splits: the two paths, their mixer and what follows it.
    fn host(&mut self, x: &mut f32, host: Host, line: &mut Line) {
        self.run(x, host.seg(), line.row);
        for (n, fork) in self.route.forks().iter().enumerate() {
            if fork.at != host {
                continue;
            }
            let n = n as u8;
            let (up, down) = match line.row {
                0 => (1, 2),
                1 => (3, 4),
                _ => (5, 6),
            };
            self.out.deep |= line.row != 0;
            self.put(x, Item::Split(n), SPLIT_W, line.row);
            let from = *x + 0.2;
            *x += FORK;
            let (mut a, mut b) = (*x, *x);
            self.run(&mut a, Seg::PathA(n), up);
            self.run(&mut b, Seg::PathB(n), down);
            // room to drop something on an empty path
            *x = a.max(b).max(*x + 1.0) + FORK;
            let to = *x - 0.2;
            line.fork(&mut self.out.wires, from, to, up, down);
            for row in [up, down] {
                Line { row, from }.end(&mut self.out.wires, to);
            }
            self.put(x, Item::Mix(n), MIX_W, line.row);
            self.run(x, Seg::Join(n), line.row);
        }
    }

    /// How much room a segment with its splits takes.
    fn length(&mut self, host: Host) -> f32 {
        let kept = std::mem::take(&mut self.out);
        let mut x = 0.0;
        self.host(&mut x, host, &mut Line { row: 1, from: 0.0 });
        self.out = kept;
        x
    }
}

/// Lay the chain out in strip units (a pedal takes one). `width`: None for a block that is not on
/// the strip. `hole`: leave room of that width at that place.
fn plan(
    route: &Route,
    width: &dyn Fn(Unit) -> Option<f32>,
    dual: bool,
    hole: Option<(Seg, usize, f32)>,
) -> Plan {
    let mut l = Layout {
        route,
        width,
        dual,
        hole,
        out: Plan::default(),
    };
    let mut line = Line { row: 0, from: IN };
    let mut x = 0.0;
    l.host(&mut x, Host::Pre, &mut line);
    l.put(&mut x, Item::AddPre, ADD_W, 0);
    l.out.split = x;
    if dual {
        x += FORK;
        // both amps stand at the same place
        let (ahead_a, ahead_b) = (l.length(Host::A1), l.length(Host::B1));
        let amps = x + ahead_a.max(ahead_b);
        let (from, mut ends) = (l.out.split + 0.2, Vec::new());
        for (row, ahead, hosts, amp, cab) in [
            (
                1,
                ahead_a,
                [Host::A1, Host::Loop, Host::A2],
                Item::AmpA,
                Item::CabA,
            ),
            (
                2,
                ahead_b,
                [Host::B1, Host::LoopB, Host::B2],
                Item::AmpB,
                Item::CabB,
            ),
        ] {
            let mut branch = Line { row, from };
            let mut x = amps - ahead;
            l.host(&mut x, hosts[0], &mut branch);
            l.put(&mut x, amp, AMP_W, row);
            l.host(&mut x, hosts[1], &mut branch);
            l.put(&mut x, cab, CAB_W, row);
            l.host(&mut x, hosts[2], &mut branch);
            ends.push((x, branch));
        }
        x = ends.iter().map(|e| e.0).fold(0.0, f32::max) + FORK;
        let to = x - 0.2;
        line.fork(&mut l.out.wires, from, to, 1, 2);
        for (_, branch) in ends {
            branch.end(&mut l.out.wires, to);
        }
    } else {
        l.put(&mut x, Item::AmpA, AMP_W, 0);
        l.host(&mut x, Host::Loop, &mut line);
        l.put(&mut x, Item::CabA, CAB_W, 0);
        l.host(&mut x, Host::A2, &mut line);
    }
    l.out.join = x;
    l.host(&mut x, Host::Main, &mut line);
    l.put(&mut x, Item::AddPost, ADD_W, 0);
    line.end(&mut l.out.wires, OUT);
    l.out.units = x;
    l.out
}

/// The cables for the strip. Where a branch leaves its line or comes back the corner is round, so
/// the two pieces that meet there have to know it.
fn wire_rows(plan: &Plan, dual: bool) -> Vec<ChainWire> {
    let bends = |x: f32, row: i32| {
        let mut up = plan.wires.iter().filter(|v| v.rows.0 != v.rows.1);
        up.any(|v| v.x0 == x && v.rows.1 == row)
    };
    let row_of = |w: &Wire| {
        let (row0, row1) = w.rows;
        let along = row0 == row1;
        // the split of the amps is the only fork of the common line that starts there
        let amp = dual && !along && row0 == 0 && w.x0 == plan.split + 0.2;
        let opens = |h: &Wire| h.rows == (row1, row1) && h.x0 == w.x0;
        ChainWire {
            x0: w.x0,
            x1: w.x1,
            row0,
            row1,
            bend0: if along {
                bends(w.x0, row0)
            } else {
                plan.wires.iter().any(opens)
            },
            bend1: along && bends(w.x1, row0),
            amp: if amp { row1 } else { 0 },
        }
    };
    plan.wires.iter().map(row_of).collect()
}

/// Whether the pointer on row `row` can mean something that stands on row `at`.
fn reaches(row: i32, at: i32) -> bool {
    let branch = |r: i32| match r {
        1 | 3 | 4 => 1,
        0 => 0,
        _ => 2,
    };
    if row == 0 || at == 0 {
        return true;
    }
    // two sub-rows of one branch are two places
    branch(row) == branch(at) && (row < 3 || at < 3 || row == at)
}

/// The place nearest to `x`. On the branches the pointer has to be on the right one (`row`).
fn nearest(gaps: &[Gap], x: f32, row: i32) -> Option<Gap> {
    let far = |g: &Gap| (g.x - x).abs() + if reaches(row, g.row) { 0.0 } else { 1000.0 };
    gaps.iter()
        .copied()
        .min_by(|a, b| far(a).total_cmp(&far(b)))
}

/// The KATANA pattern with MOD and FX on the wanted sides that changes the rest least.
fn pattern_for(now: u8, mod_pre: bool, fx_pre: bool) -> Option<u8> {
    let look = |p: u8| {
        let p = &PATTERNS[p as usize];
        let at = |n: Node| p.iter().position(|x| *x == n).unwrap();
        let amp = at(Node::Amp);
        (
            at(Node::Mod) < amp,
            at(Node::Fx) < amp,
            at(Node::Mod) < at(Node::Booster),
            at(Node::Delay) < amp,
        )
    };
    let was = look(now);
    (0..PATTERNS.len() as u8)
        .filter(|p| (look(*p).0, look(*p).1) == (mod_pre, fx_pre))
        .min_by_key(|p| {
            let l = look(*p);
            (l.2 != was.2) as u8 * 2 + (l.3 != was.3) as u8
        })
}

/// Where a unit put "at the end of" a segment goes: behind the mixer if the line splits there.
pub(super) fn end_of(route: &Route, host: Host) -> Seg {
    let forks = route.forks();
    let last = forks.iter().rposition(|f| f.at == host);
    last.map_or(host.seg(), |n| Seg::Join(n as u8))
}

/// Whether a segment is in front of the amps.
fn in_front(route: &Route, seg: Seg) -> bool {
    matches!(route.like(seg), Seg::Pre | Seg::A1 | Seg::B1)
}

/// The place split `n` of `forks` hands the line back to: behind the mixer of the split before
/// it in its segment, or the segment itself.
fn before_fork(route: &Route, n: usize) -> Seg {
    let forks = route.forks();
    let at = forks[n].at;
    let last = forks[..n].iter().rposition(|f| f.at == at);
    last.map_or(at.seg(), |i| Seg::Join(i as u8))
}

/// The order with split `n` taken out of the line: what followed its mixer goes on behind what
/// was in front of the fork. Returns it without the split, paths and all.
fn unfork(route: &Route, n: usize) -> (Route, Fork) {
    let to = before_fork(route, n);
    let mut r = route.clone();
    let mut fork = r.forks()[n].clone();
    let join = std::mem::take(&mut fork.join);
    r.seg_mut(to).extend(join);
    let mut forks = r.forks();
    forks.remove(n);
    r.set_forks(forks);
    (r, fork)
}

/// The order without split `n`: the units of both paths stay, one after the other.
fn unsplit(route: &Route, n: usize) -> Route {
    let to = before_fork(route, n);
    // where the paths go: behind what was in front of the fork, ahead of what followed it
    let at = route.seg(to).len();
    let (mut r, mut fork) = unfork(route, n);
    let mut paths = std::mem::take(&mut fork.path_a);
    paths.append(&mut fork.path_b);
    // the segment before may have been numbered above the one that went
    r.seg_mut(to).splice(at..at, paths);
    r
}

/// The order with the line forking in front of the unit that is `at` in `seg`, a place of a
/// line, not of a path. `fork` brings its paths and mix. Returns the number of the split.
fn insert_fork(route: &Route, seg: Seg, at: usize, mut fork: Fork, dual: bool) -> (Route, usize) {
    let mut r = route.clone();
    let (mut seg, mut at) = (seg, at);
    // one amp: the place behind the cabinet is the one the whole line goes on from
    if seg == Seg::A2 && !dual {
        let tail = r.a2.split_off(at.min(r.a2.len()));
        r.main.splice(0..0, tail);
        (seg, at) = (Seg::Main, 0);
    }
    let mut forks = r.forks();
    let n = match seg {
        Seg::Join(j) => {
            fork.at = forks[j as usize].at;
            j as usize + 1
        }
        _ => {
            fork.at = Host::of(seg).unwrap_or(Host::Main);
            let first = forks.iter().position(|f| f.at == fork.at);
            first.unwrap_or(forks.len())
        }
    };
    let line = r.seg_mut(seg);
    fork.join = line.split_off(at.min(line.len()));
    if let Seg::Join(j) = seg {
        forks[j as usize].join.truncate(at);
    }
    forks.insert(n, fork);
    r.set_forks(forks);
    (r, n)
}

/// A split with empty paths.
fn new_fork() -> Fork {
    Fork {
        at: Host::Main,
        mix: Default::default(),
        path_a: Vec::new(),
        path_b: Vec::new(),
        join: Vec::new(),
    }
}

/// Every place the line can fork: in every segment that is not a path. With one amp the places
/// right behind the cabinet count as the end of the line. `plan` is that of the order without
/// the split that moves.
fn split_places(plan: &Plan) -> impl Iterator<Item = Gap> + '_ {
    let ok = |g: &&Gap| !matches!(g.seg, Seg::PathA(_) | Seg::PathB(_));
    plan.gaps.iter().filter(ok).copied()
}

/// The units an amp (`amp`) or its cabinet can stand between, in signal order: the amp has the
/// pedals in front of it and the loop behind it, the cabinet the loop and what follows. The
/// second value is how many of them are in front of the piece now. `b`: the second amp's.
fn line_of(route: &Route, amp: bool, b: bool, dual: bool) -> (Vec<Unit>, usize) {
    let segs = seats(route, amp, b, dual);
    let units = segs.iter().flat_map(|s| route.seg(*s).iter().copied());
    (units.collect(), route.seg(segs[0]).len())
}

/// The segments of [`line_of`]: the one in front of the piece first.
fn seats(route: &Route, amp: bool, b: bool, dual: bool) -> Vec<Seg> {
    let (front, between, behind) = match b {
        true => (Host::B1, Host::LoopB, Host::B2),
        false => (Host::A1, Host::Loop, Host::A2),
    };
    let front = if dual { front } else { Host::Pre };
    if amp {
        return vec![end_of(route, front), between.seg()];
    }
    let mut segs = vec![end_of(route, between), behind.seg()];
    if !dual && !route.forks().iter().any(|f| f.at == behind) {
        segs.push(Seg::Main);
    }
    segs
}

/// The order with `k` units of [`line_of`] in front of the amp or the cabinet. Neither the
/// amp passes the cabinet nor the other way round, and no unit changes its place in the line.
fn reseat(route: &Route, amp: bool, b: bool, k: usize, dual: bool) -> Route {
    let segs = seats(route, amp, b, dual);
    let (line, _) = line_of(route, amp, b, dual);
    let k = k.min(line.len());
    let mut r = route.clone();
    let (front, back) = line.split_at(k);
    *r.seg_mut(segs[0]) = front.to_vec();
    let main = |u: &Unit| segs.get(2) == Some(&Seg::Main) && route.main.contains(u);
    *r.seg_mut(segs[1]) = back.iter().filter(|u| !main(u)).copied().collect();
    if segs.len() > 2 {
        r.main = back.iter().filter(|u| main(u)).copied().collect();
    }
    r
}

/// Where something goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// where it is
    Keep,
    At(Seg, usize),
    /// in the place of that block, which leaves the chain
    Onto(Unit),
}

/// Put `unit` into the route. Returns the preset block it pushed off the chain; a rack block in
/// its way is removed from the rig.
fn relocate(route: &mut Route, rig: &mut Rig, unit: Unit, place: Place) -> Option<Fx> {
    let mut place = place;
    if place == Place::Keep || place == Place::Onto(unit) {
        return None;
    }
    if let Some((seg, i)) = route.find(unit) {
        route.seg_mut(seg).remove(i);
        if let Place::At(s, at) = &mut place {
            // places count with the block itself still there
            if *s == seg && i < *at {
                *at -= 1;
            }
        }
    }
    match place {
        Place::Onto(other) => {
            let (seg, at) = route.find(other)?;
            route.seg_mut(seg)[at] = unit;
            match other {
                Unit::Rack(id) => {
                    rig.blocks.retain(|b| b.id != id);
                    rig.twins.retain(|t| t.id != id);
                    None
                }
                Unit::Fx(fx) => {
                    // it keeps a place for the day it comes back
                    route.seg_mut(seg).insert(at + 1, other);
                    if !rig.hidden.contains(&fx) {
                        rig.hidden.push(fx);
                    }
                    Some(fx)
                }
            }
        }
        Place::At(seg, at) => {
            let line = route.seg_mut(seg);
            let at = at.min(line.len());
            line.insert(at, unit);
            None
        }
        Place::Keep => None,
    }
}

fn place_text(seg: Seg, dual: bool) -> &'static str {
    match (seg, dual) {
        (Seg::LoopB, _) => "Between amp B and its cabinet",
        (Seg::Pre, false) => "Before the amp",
        (Seg::Pre, true) => "Before both amps",
        (Seg::A1, _) => "Before amp A only",
        (Seg::B1, _) => "Before amp B only",
        (Seg::Loop, false) => "Between the amp and its cabinet",
        (Seg::Loop, true) => "Between amp A and its cabinet",
        (Seg::A2, true) => "After amp A only",
        (Seg::B2, _) => "After amp B only",
        (Seg::A2 | Seg::Main, false) => "After the cabinet",
        (Seg::Main, true) => "After both amps",
        (Seg::PathA(0), _) => "Path A",
        (Seg::PathB(0), _) => "Path B",
        (Seg::PathA(1), _) => "Path A of split 2",
        (Seg::PathB(1), _) => "Path B of split 2",
        (Seg::PathA(_), _) => "Path A of split 3",
        (Seg::PathB(_), _) => "Path B of split 3",
        (Seg::Join(_), _) => "After the mixer",
    }
}

fn unit_of(rig: &Rig, parts_layout: &[Node], kind: i32, index: i32, section: i32) -> Option<Unit> {
    let i = usize::try_from(index).ok()?;
    match kind {
        RACK => rig.blocks.get(i).map(|b| Unit::Rack(b.id)),
        BLOCK if section == COPY => Some(Unit::Rack(i as u32)),
        BLOCK if section == 1 && parts_layout.get(i) == Some(&Node::Eq) => Some(Unit::Fx(Fx::Eq2)),
        BLOCK => parts_layout.get(i).and_then(|n| fx_of(*n)).map(Unit::Fx),
        _ => None,
    }
}

/// Where split `n` of `route` forks, for the hand that carries it.
fn split_text(route: &Route, n: usize, dual: bool) -> &'static str {
    match route.split_of(n).map(|s| s.at) {
        Some(Host::Pre) => "Split before the amp",
        Some(Host::A1) => "Split in front of amp A",
        Some(Host::B1) => "Split in front of amp B",
        Some(Host::Loop) if dual => "Split between amp A and its cabinet",
        Some(Host::Loop) => "Split between the amp and its cabinet",
        Some(Host::LoopB) => "Split between amp B and its cabinet",
        Some(Host::A2) if dual => "Split behind cabinet A",
        Some(Host::B2) => "Split behind cabinet B",
        _ => "Split after the cabinet",
    }
}

/// What a release of the pointer does.
#[derive(Clone, Copy, Debug)]
enum Act {
    Put(Place),
    Off,
    /// an amp (true) or its cabinet, amp B's (true), with this many units of its line in front
    Seat(bool, bool, usize),
    /// split `n` (None: a new one) in front of the unit that is at this place
    Split(Option<u8>, Seg, usize),
}

impl App {
    /// Looks of a block with the effect it is set to.
    pub(super) fn block_face(&self, d: &crate::panel::NodeDef) -> GearLook {
        let family = match d.node {
            Node::Booster => Family::Drive,
            Node::Delay | Node::Delay2 => Family::Delay,
            Node::Reverb => Family::Reverb,
            _ => Family::Other,
        };
        let ty = self.type_name(d);
        let name = match d.node {
            Node::Ns => "NOISE GATE",
            Node::Eq => "EQ",
            Node::SendReturn => "FX LOOP",
            _ => ty.as_str(),
        };
        look(family, name, self.panel.knob_count(d, &self.edit))
    }

    fn parts(&self) -> Vec<Part> {
        let layout = self.routing().layout();
        let amp = layout.iter().position(|n| *n == Node::Amp).unwrap_or(0);
        let hidden = &self.rack.rig.hidden;
        let mut parts: Vec<Part> = layout
            .iter()
            .enumerate()
            .filter(|(_, n)| **n != Node::Amp)
            .map(|(i, &node)| {
                let d = self.panel.node(node);
                let fx = fx_of(node);
                let ty = self.type_name(d).to_uppercase();
                let on = self.node_on(d);
                Part {
                    fx,
                    node,
                    on,
                    pre: i < amp,
                    shown: on || !fx.is_some_and(|f| hidden.contains(&f)),
                    look: self.block_face(d),
                    ty,
                }
            })
            .collect();
        // the second EQ has no pedal on the KATANA board: it joins the strip once it is on
        let on = eq2_switch_ref(self.edit.model()).is_some_and(|r| self.edit.get(r) != 0);
        parts.push(Part {
            fx: Some(Fx::Eq2),
            node: Node::Eq,
            on,
            pre: eq2_pos_ref(self.edit.model()).is_some_and(|r| self.edit.get(r) == 0),
            ty: String::new(),
            shown: on || (self.eq2_kept && !hidden.contains(&Fx::Eq2)),
            look: look(Family::Other, "EQ 2", 3),
        });
        parts
    }

    /// The order the engine runs: the preset's own, or the usual one.
    pub(super) fn route(&self) -> Route {
        let usual = usual(&self.parts(), &self.rack.rig.blocks, &self.rack.rig.twins);
        match &self.rack.rig.order {
            Some(o) => reconcile(o, &usual, self.rack.has_dual()),
            None => usual,
        }
    }

    /// Width of a unit on the strip, None when it is not on it.
    fn width(&self, parts: &[Part], unit: Unit) -> Option<f32> {
        match unit {
            Unit::Fx(fx) => {
                let p = parts.iter().find(|p| p.fx == Some(fx))?;
                (p.shown && played(parts, p)).then(|| gear_look::width(p.look.shape))
            }
            Unit::Rack(id) => match self.rack.rig.blocks.iter().find(|b| b.id == id) {
                Some(b) => Some(gear_look::width(block_look(b).shape)),
                None => {
                    let t = self.rack.twin(id)?;
                    Some(gear_look::width(self.twin_face(t).2.shape))
                }
            },
        }
    }

    /// Name, type and look of a second copy of a preset block.
    fn twin_face(&self, t: &Twin) -> (String, String, GearLook) {
        let patch = twin_patch(t, &self.edit);
        let d = self.panel.node(node_of(t.of));
        let ty = self.panel.ty(d, &patch);
        let label = ty.and_then(|r| r.param.label(patch.get(r)));
        let label = label.unwrap_or_default().to_string();
        let (name, family) = match t.of {
            Fx::Gate => ("NOISE GATE".into(), Family::Other),
            Fx::Eq => ("EQ".into(), Family::Other),
            Fx::Eq2 => ("EQ 2".into(), Family::Other),
            Fx::Booster => (label.clone(), Family::Drive),
            Fx::Delay | Fx::Delay2 => (label.clone(), Family::Delay),
            Fx::Reverb => (label.clone(), Family::Reverb),
            Fx::Mod | Fx::Fx => (label.clone(), Family::Other),
        };
        // the name the block's own pedal has
        let at = self.layout.iter().position(|n| *n == node_of(t.of));
        let title = match at.and_then(|i| self.pedals.row_data(i)) {
            Some(row) if t.of != Fx::Eq2 => row.title.to_string(),
            _ => "EQ 2".into(),
        };
        let knobs = match t.of {
            Fx::Eq2 => 3,
            _ => self.panel.knob_count(d, &patch),
        };
        let face = look(family, &name.to_uppercase(), knobs);
        (title, label, face)
    }

    fn twin_on(&self, t: &Twin) -> bool {
        let patch = twin_patch(t, &self.edit);
        self.twin_switch(t.of).is_some_and(|r| patch.get(r) != 0)
    }

    fn twin_slot(&self, out: &mut ChainSlot, t: &Twin) {
        let (title, ty, face) = self.twin_face(t);
        out.kind = BLOCK;
        out.section = COPY;
        out.index = t.id as i32;
        out.on = self.twin_on(t);
        out.look = face;
        out.title = s(format!("{title} 2"));
        out.detail = s(if ty.is_empty() {
            String::new()
        } else {
            format!("{ty} 2")
        });
        out.has_sw = true;
        out.led = 1;
        out.movable = true;
        out.can_remove = true;
        out.can_copy = !self.rack.twins_full();
    }

    /// Voicing of amp A as `AmpArt` numbers it, -1 a capture.
    fn amp_a_voice(&self, ui: &crate::MainWindow) -> i32 {
        let capture = self.nam_on && self.current_asset[0].is_some();
        // the voicing the KATANA type maps to (the same table as `amp-voice` in main.slint)
        match (capture, self.rack.rig.voicing, ui.get_ed_amp_family()) {
            (true, ..) => -1,
            (_, Some(v), _) => v as i32,
            (_, None, f @ 0..=5) => [0, 1, 3, 4, 5, 2][f as usize],
            _ => 1,
        }
    }

    fn slot(&self, parts: &[Part], p: Placed) -> ChainSlot {
        let ui = self.ui();
        let mut out = ChainSlot {
            row: p.row,
            x: p.x,
            w: p.w,
            on: true,
            ..Default::default()
        };
        match p.item {
            Item::Unit(Unit::Fx(fx)) => {
                if let Some(part) = parts.iter().find(|p| p.fx == Some(fx)) {
                    self.block_slot(&mut out, part);
                }
                out.movable = true;
                out.can_remove = true;
                out.can_copy = !self.rack.twins_full();
            }
            Item::Unit(Unit::Rack(id)) if self.rack.twin(id).is_some() => {
                if let Some(t) = self.rack.twin(id) {
                    self.twin_slot(&mut out, t);
                }
            }
            Item::Unit(Unit::Rack(id)) => {
                let i = self.rack.index_of(id).unwrap_or(0);
                let b = self.rack.rig.blocks[i];
                out.kind = RACK;
                out.index = i as i32;
                out.title = s(model_name(&b));
                out.look = block_look(&b);
                out.on = b.enabled;
                out.has_sw = true;
                out.movable = true;
                out.can_remove = true;
                out.can_copy = !self.rack.full();
                out.led = 1;
            }
            Item::AmpA => {
                out.kind = AMP_A;
                out.index = self
                    .layout
                    .iter()
                    .position(|n| *n == Node::Amp)
                    .unwrap_or(0) as i32;
                let capture = self
                    .nam_on
                    .then(|| self.current_asset[0].as_ref())
                    .flatten();
                out.title = s(match (capture, self.rack.rig.voicing) {
                    (Some(p), _) => crate::irlib::label(p),
                    (None, Some(v)) => nice(haze_dsp::blocks::VOICINGS[v as usize]),
                    (None, None) => nice(&self.type_name(self.panel.node(Node::Amp))),
                });
                let voice = self.amp_a_voice(&ui);
                out.movable = true;
                out.look.shape = voice;
                out.hue = if voice < 0 {
                    Color::from_rgb_u8(0xb8, 0xb2, 0xa8)
                } else {
                    crate::amp_look::look(voice).hue
                };
                out.on = !(self.dual_mute[0] && self.dual_solo == 0) && self.dual_solo != 2;
            }
            Item::CabA => {
                out.kind = CAB_A;
                let mix = ui.get_cab_mix();
                out.look = if mix.a_name.is_empty() {
                    gear_look::built_in_cabinet(self.amp_a_voice(&ui))
                } else {
                    gear_look::cabinet(&mix.a_name)
                };
                out.title = if mix.a_name.is_empty() {
                    s("Built-in")
                } else {
                    mix.a_name
                };
                out.detail = s(if mix.on { "2 mics" } else { "" });
                out.movable = true;
            }
            Item::AmpB => {
                out.movable = true;
                out.kind = AMP_B;
                let dual = ui.get_dual();
                out.title = dual.amp;
                out.look.shape = dual.voice;
                out.hue = if dual.voice < 0 {
                    Color::from_rgb_u8(0xb8, 0xb2, 0xa8)
                } else {
                    crate::amp_look::look(dual.voice).hue
                };
                out.on = !(self.dual_mute[1] && self.dual_solo == 0) && self.dual_solo != 1;
                out.can_remove = true;
            }
            Item::CabB => {
                out.kind = CAB_B;
                let name = self
                    .rack
                    .dual_ir()
                    .map(|name| crate::irlib::label(std::path::Path::new(name)));
                out.look = match &name {
                    Some(name) => gear_look::cabinet(name),
                    None => gear_look::built_in_cabinet(ui.get_dual().voice),
                };
                out.title = s(name.unwrap_or_else(|| "Built-in".into()));
                let two = self.rack.rig.dual.as_ref().is_some_and(|d| d.cab.is_some());
                out.detail = s(if two { "2 mics" } else { "" });
                out.movable = true;
            }
            Item::AddPre => out.kind = ADD_PRE,
            Item::AddPost => out.kind = ADD_POST,
            Item::Split(n) => {
                out.kind = SPLIT;
                out.index = n as i32;
                out.title = s("Split");
                out.movable = true;
                out.can_remove = true;
            }
            Item::Mix(n) => {
                out.kind = MIX;
                out.index = n as i32;
                out.title = s("Path mixer");
                out.can_remove = true;
            }
        }
        out
    }
}

fn eq2_section_for(model: katana_core::Model) -> usize {
    match model {
        katana_core::Model::Mk2 => 1,
        katana_core::Model::Gen3 => 3,
    }
}

fn is_eq2_section_for(model: katana_core::Model, section: usize) -> bool {
    match model {
        katana_core::Model::Mk2 => section == 1,
        katana_core::Model::Gen3 => (3..=5).contains(&section),
    }
}

impl App {
    /// First inspector section of EQ 2 for the open patch (`1` on MkII, `3` on Gen 3 where
    /// sections `0..=2` belong to EQ 1 and `3..=5` to EQ 2).
    fn eq2_section(&self) -> usize {
        eq2_section_for(self.edit.model())
    }

    /// Whether `section` is an EQ 2 inspector section for the open patch.
    fn is_eq2_section(&self, section: usize) -> bool {
        is_eq2_section_for(self.edit.model(), section)
    }

    /// What a slot shows of a preset block.
    fn block_slot(&self, out: &mut ChainSlot, part: &Part) {
        let at = self.layout.iter().position(|n| *n == part.node);
        let at = at.unwrap_or(0);
        out.kind = BLOCK;
        out.index = at as i32;
        out.on = part.on;
        out.look = part.look.clone();
        out.katana = true;
        if part.fx == Some(Fx::Eq2) {
            out.section = 1;
            out.title = s("EQ 2");
            out.has_sw = true;
            out.led = 1;
        } else if let Some(row) = self.pedals.row_data(at) {
            out.title = row.title;
            out.detail = row.type_name;
            out.led = row.led;
            out.glyph = row.kind;
            out.has_sw = row.has_sw;
        }
    }

    /// Why a block of the preset is not part of the PC chain.
    fn idle_text(&self, parts: &[Part], p: &Part) -> String {
        if p.fx.is_none() {
            return "Saved in the preset, heard on the KATANA amp only".into();
        }
        if ousted(parts, p) {
            return format!(
                "The PC engine plays one {} at a time, and MOD has it",
                class_name(&p.ty)
            );
        }
        format!("The PC engine has no {}", nice(&p.ty))
    }

    /// Bring the strip and the stage up to date. Rows that did not change are left alone, so a
    /// knob drag does not repaint the strip.
    pub(super) fn refresh_chain(&mut self) {
        if self.layout.is_empty() {
            return;
        }
        self.eq2_kept |=
            super::eq2_switch_ref(self.edit.model()).is_some_and(|r| self.edit.get(r) != 0);
        self.follow_route();
        let parts = self.parts();
        let plan = plan(
            &self.route(),
            &|u| self.width(&parts, u),
            self.rack.has_dual(),
            None,
        );
        let slots: Vec<ChainSlot> = plan.slots.iter().map(|p| self.slot(&parts, *p)).collect();
        self.placed = plan.slots.iter().map(|p| p.item).collect();
        let idle: Vec<ChainSlot> = parts
            .iter()
            .filter(|p| p.shown && !played(&parts, p))
            .map(|p| {
                let mut slot = ChainSlot::default();
                self.block_slot(&mut slot, p);
                slot.locked = s(self.idle_text(&parts, p));
                slot
            })
            .collect();
        // the selected gear may be gone
        let gone = match self.stage {
            Stage::Rack(id) => self.rack.index_of(id).is_none(),
            Stage::Twin(id) => self.rack.twin(id).is_none(),
            Stage::AmpB | Stage::CabB => !self.rack.has_dual(),
            Stage::Mix(n) => self.split(n).is_none(),
            _ => false,
        };
        if gone {
            self.stage = Stage::Block;
        }
        let ui = self.ui();
        let (kind, index) = match self.stage {
            Stage::Block if self.insp == Some(Node::Amp) => (AMP_A, -1),
            Stage::Block => (
                BLOCK,
                self.insp
                    .and_then(|n| self.layout.iter().position(|x| *x == n))
                    .map_or(-1, |i| i as i32),
            ),
            Stage::Rack(id) => (RACK, self.rack.index_of(id).unwrap_or(0) as i32),
            Stage::Twin(id) => (BLOCK, id as i32),
            Stage::CabA => (CAB_A, 0),
            Stage::AmpB => (AMP_B, 0),
            Stage::CabB => (CAB_B, 0),
            Stage::Mix(n) => (MIX, n as i32),
        };
        let copy = matches!(self.stage, Stage::Twin(_));
        let is_sel = |c: &ChainSlot| {
            c.kind == kind
                && (c.section == COPY) == copy
                && match kind {
                    BLOCK if copy => c.index == index,
                    BLOCK => {
                        c.index == index
                            && (self.insp != Some(Node::Eq)
                                || c.section == self.is_eq2_section(self.insp_section) as i32)
                    }
                    RACK | MIX => c.index == index,
                    _ => true,
                }
        };
        // the EQ 2 section can be open while EQ 2 is off and has no slot of its own
        let near = |c: &ChainSlot| {
            c.kind == BLOCK && kind == BLOCK && c.index == index && (c.section == COPY) == copy
        };
        let at = |v: &[ChainSlot]| {
            let i = v
                .iter()
                .position(is_sel)
                .or_else(|| v.iter().position(near));
            i.map_or(-1, |i| i as i32)
        };
        ui.set_chain_sel(at(&slots));
        ui.set_chain_idle_sel(at(&idle));
        ui.set_stage_kind(kind);
        // the stage of a copy is the one of its block
        let index = match self.stage {
            Stage::Twin(id) => {
                let of = self.rack.twin(id).map(|t| node_of(t.of));
                let at = self.layout.iter().position(|n| Some(*n) == of);
                at.map_or(-1, |i| i as i32)
            }
            _ => index,
        };
        ui.set_stage_index(index);
        // the look of the block on the stage, also while it is off the chain
        let fx = if self.insp == Some(Node::Eq) && self.is_eq2_section(self.insp_section) {
            Some(Fx::Eq2)
        } else {
            self.insp.and_then(fx_of)
        };
        let part = parts
            .iter()
            .find(|p| Some(p.node) == self.insp && p.fx == fx);
        let cabinet = [CAB_A, CAB_B].contains(&kind);
        let shown = slots.iter().find(|c| cabinet && c.kind == kind);
        let twin = match self.stage {
            Stage::Twin(id) => self.rack.twin(id).map(|t| self.twin_face(t).2),
            _ => None,
        };
        ui.set_stage_look(
            twin.or_else(|| part.map(|p| p.look.clone()))
                .or_else(|| shown.map(|c| c.look.clone()))
                .unwrap_or_default(),
        );
        let capture = self
            .nam_on
            .then(|| self.current_asset[0].as_ref())
            .flatten();
        ui.set_amp_capture(s(
            capture.map_or_else(String::new, |p| crate::irlib::label(p))
        ));
        ui.set_chain_units(plan.units);
        self.show_wires(&plan);
        self.refresh_split();
        update(&self.slots, slots);
        update(&self.idle_slots, idle);
    }

    /// A slot of the strip was clicked: put it on the stage.
    pub(super) fn slot_clicked(&mut self, kind: i32, index: i32, section: i32) {
        let stage = match kind {
            RACK => match self.rack.id_at(index as usize) {
                Some(id) => Stage::Rack(id),
                None => return,
            },
            CAB_A => Stage::CabA,
            AMP_B => Stage::AmpB,
            CAB_B => Stage::CabB,
            SPLIT | MIX => Stage::Mix(index as u8),
            BLOCK if section == COPY => {
                let id = index as u32;
                let Some(of) = self.rack.twin(id).map(|t| t.of) else {
                    return;
                };
                self.insp = Some(node_of(of));
                self.insp_section = if of == Fx::Eq2 { self.eq2_section() } else { 0 };
                Stage::Twin(id)
            }
            BLOCK | AMP_A => {
                let Some(&n) = self.layout.get(index as usize) else {
                    return;
                };
                if self.insp != Some(n) || n == Node::Eq {
                    self.insp = Some(n);
                    self.insp_section = if n == Node::Eq && section == 1 {
                        self.eq2_section()
                    } else {
                        section.max(0) as usize
                    };
                }
                Stage::Block
            }
            _ => return,
        };
        self.stage = stage;
        self.refresh_inspector();
    }

    /// Picks of the gear browser for the preset's own amp and cabinet.
    pub(super) fn gear_action(&mut self, op: &str, index: i32) {
        self.audition_end();
        if self.hw || self.sel.is_none() || self.rack.unsupported() {
            return;
        }
        let i = index.max(0) as usize;
        match op {
            // back from a capture to the modelled amp
            "modelled" => {
                self.rack.assets[0] = None;
                self.from_pin[0] = false;
                if self.nam_on {
                    self.set_nam(false);
                }
                self.stage = Stage::Block;
            }
            "capture" => {
                let Some(name) = self.captures().get(i).cloned() else {
                    return;
                };
                let path = crate::irlib::nam_dir(self.lib.root()).join(&name);
                let pinned = self.rack.assets[0].is_some();
                if pinned {
                    self.rack.assets[0] = Some(name);
                }
                self.load_nam(&path, !pinned);
                self.stage = Stage::Block;
            }
            // 0: the voicing's own cabinet, then the files of the library
            "cab" => {
                self.stage = Stage::CabA;
                if i == 0 {
                    self.rack.assets[1] = None;
                    self.from_pin[1] = false;
                    self.pr.ir.clear();
                    self.save_practice_soon();
                    self.builtin_asset(1);
                } else {
                    let library = crate::irlib::cabs(self.lib.root());
                    let Some(path) = library.get(i - 1) else {
                        return;
                    };
                    let pinned = self.rack.assets[1].is_some();
                    if pinned {
                        let dir = crate::irlib::dir(self.lib.root());
                        self.rack.assets[1] = Some(super::rack_ui::reference(path, &dir));
                    }
                    self.load_file(&path.to_string_lossy(), true, !pinned);
                }
            }
            _ => return,
        }
        if self.insp != Some(Node::Amp) && self.stage == Stage::Block {
            self.insp = Some(Node::Amp);
            self.insp_section = 0;
            self.refresh_inspector();
        }
        self.refresh_assets();
        self.refresh_rack();
    }

    /// The switch of a preset block, the second EQ included.
    fn set_part_on(&mut self, fx: Fx, on: bool) {
        if fx != Fx::Eq2 {
            return self.set_node_on(node_of(fx), on);
        }
        let sw = super::eq2_switch_ref(self.edit.model());
        if let Some(r) = sw {
            self.set_param(r, on as i16);
            self.refresh_editor();
            self.after_edit();
        }
    }

    fn part_on(&self, fx: Fx) -> bool {
        match fx {
            Fx::Eq2 => {
                super::eq2_switch_ref(self.edit.model()).is_some_and(|r| self.edit.get(r) != 0)
            }
            _ => self.node_on(self.panel.node(node_of(fx))),
        }
    }

    /// Footswitch or lamp of a slot.
    pub(super) fn slot_toggled(&mut self, kind: i32, index: i32, section: i32) {
        if kind == RACK {
            return self.rack_action("bypass", index, 0);
        }
        // the fork and the mixer have no switch
        if kind == SPLIT || kind == MIX {
            return;
        }
        if section == COPY {
            return self.toggle_twin(index as u32);
        }
        let Some(&n) = self.layout.get(index as usize) else {
            return;
        };
        let Some(fx) = fx_of(n) else {
            let on = self.node_on(self.panel.node(n));
            return self.set_node_on(n, !on);
        };
        let fx = if section == 1 { Fx::Eq2 } else { fx };
        self.jointly(|a| {
            // bypassed is not off the chain
            if a.rack.rig.hidden.contains(&fx) && !a.hw && !a.rack.unsupported() {
                let mut rig = a.rack.rig.clone();
                rig.hidden.retain(|f| *f != fx);
                a.put_rig(rig, false);
            }
            let on = a.part_on(fx);
            a.set_part_on(fx, !on);
        });
    }

    fn toggle_twin(&mut self, id: u32) {
        let mut rig = self.rack.rig.clone();
        let Some(i) = rig.twins.iter().position(|t| t.id == id) else {
            return;
        };
        let Some(sw) = self.twin_switch(rig.twins[i].of) else {
            return;
        };
        let mut patch = twin_patch(&rig.twins[i], &self.edit);
        let on = patch.get(sw) != 0;
        patch.set(sw, !on as i16);
        rig.twins[i].blocks = twin_blocks(&patch);
        self.put_rig(rig, false);
        self.refresh_inspector();
    }

    /// A second copy of a preset block or of a copy, right behind it, with its settings.
    fn duplicate(&mut self, unit: Unit) {
        if self.rack.twins_full() {
            return self.toast(
                format!("No more than {TWINS} second copies of KATANA blocks"),
                true,
            );
        }
        let (of, blocks) = match unit {
            Unit::Fx(fx) => (fx, twin_blocks(&self.edit)),
            Unit::Rack(id) => match self.rack.twin(id) {
                Some(t) => (t.of, t.blocks.clone()),
                None => return,
            },
        };
        let mut route = self.route();
        let Some((seg, at)) = route.find(unit) else {
            return;
        };
        let id = self.rack.free_id();
        let mut rig = self.rack.rig.clone();
        rig.twins.push(Twin { id, of, blocks });
        route.seg_mut(seg).insert(at + 1, Unit::Rack(id));
        self.settle(rig, route);
        self.slot_clicked(BLOCK, id as i32, COPY);
    }

    fn remove_twin(&mut self, id: u32) {
        let me = Unit::Rack(id);
        let mut route = self.route();
        if let Some((seg, at)) = route.find(me) {
            route.seg_mut(seg).remove(at);
        }
        let mut rig = self.rack.rig.clone();
        rig.twins.retain(|t| t.id != id);
        self.settle(rig, route);
        self.refresh_inspector();
    }

    /// A callback of the inspector: while a copy is on the stage, `f` works on the copy's patch,
    /// and what it changed becomes a step of the PC side. Nothing is sent to the amp.
    /// `sweep`: part of a knob being turned.
    pub(super) fn insp_edit(&mut self, sweep: bool, f: impl FnOnce(&mut App)) {
        let twin = match self.stage {
            Stage::Twin(id) if !self.hw && !self.rack.unsupported() => {
                self.rack.rig.twins.iter().position(|t| t.id == id)
            }
            _ => None,
        };
        let Some(i) = twin else {
            return f(self);
        };
        let patch = twin_patch(&self.rack.rig.twins[i], &self.edit);
        let own = std::mem::replace(&mut self.edit, patch);
        self.in_twin = true;
        f(self);
        self.in_twin = false;
        let patch = std::mem::replace(&mut self.edit, own);
        let mut rig = self.rack.rig.clone();
        rig.twins[i].blocks = twin_blocks(&patch);
        self.put_rig(rig, sweep);
        if !sweep {
            self.refresh_inspector();
        }
    }

    /// The preset block's second copy on the stage, for [`Self::refresh_inspector`].
    pub(super) fn staged_twin(&self) -> Option<Twin> {
        match self.stage {
            Stage::Twin(id) if !self.hw => self.rack.twin(id).cloned(),
            _ => None,
        }
    }

    /// A footswitch bypasses a block (`on` None: the other way round). A block taken off the
    /// chain stays off.
    pub(super) fn bypass_part(&mut self, fx: Fx, on: Option<bool>) {
        if self.rack.rig.hidden.contains(&fx) {
            return;
        }
        let now = self.part_on(fx);
        let next = on.unwrap_or(!now);
        if next != now {
            self.jointly(|a| a.set_part_on(fx, next));
        }
    }

    /// Put a preset block on the stage.
    fn show_block(&mut self, fx: Fx) {
        self.stage = Stage::Block;
        self.insp = Some(node_of(fx));
        self.insp_section = if fx == Fx::Eq2 { self.eq2_section() } else { 0 };
        self.refresh_inspector();
    }

    pub(super) fn eq_behind(&self) -> bool {
        let route = self.route();
        let at = route.find(Unit::Fx(Fx::Eq));
        at.is_some_and(|(seg, _)| !in_front(&route, seg))
    }

    /// The EQ key of the header while the preset has an order of its own.
    pub(super) fn eq_to_side(&mut self, post: bool) {
        if self.eq_behind() == post || self.rack.unsupported() {
            return;
        }
        let mut route = self.route();
        let mut rig = self.rack.rig.clone();
        let to = if post {
            Place::At(Seg::A2, 0)
        } else {
            Place::At(Seg::Pre, usize::MAX)
        };
        relocate(&mut route, &mut rig, Unit::Fx(Fx::Eq), to);
        self.settle(rig, route);
    }

    /// Make `rig` with the blocks in the order of `route` the state of the preset, as one step.
    /// The usual order is stored as none at all, and one that a KATANA chain has as that chain.
    pub(super) fn settle(&mut self, mut rig: Rig, route: Route) {
        for b in &mut rig.blocks {
            let seg = route.find(Unit::Rack(b.id)).map(|f| f.0);
            b.pre = seg.is_some_and(|seg| in_front(&route, seg));
        }
        let order: Vec<Unit> = route.units().map(|(_, u)| u).collect();
        rig.blocks
            .sort_by_key(|b| order.iter().position(|u| *u == Unit::Rack(b.id)));
        let dual = rig.dual.is_some();
        let parts = self.parts();
        // second copies and a split are never a KATANA chain
        let copies = !rig.twins.is_empty() || route.split.is_some();
        let on_strip = |u: Unit| match u {
            Unit::Rack(_) => true,
            Unit::Fx(fx) => parts
                .iter()
                .any(|p| p.fx == Some(fx) && !rig.hidden.contains(&fx) && played(&parts, p)),
        };
        let fits = |parts: &[Part]| {
            !copies && alike(&route, &usual(parts, &rig.blocks, &[]), dual, &on_strip)
        };
        let rt = self.routing();
        let pre = |fx: Fx| parts.iter().any(|p| p.fx == Some(fx) && p.pre);
        let eq2 = pre(Fx::Eq2);
        let mut chain: Option<(Routing, bool)> = None;
        for n in 0..16 {
            // bit by bit another side for EQ, EQ 2, MOD, FX; none first
            let side = |fx: Fx, bit: i32| pre(fx) != (n & bit != 0);
            let Some(pattern) = pattern_for(rt.pattern, side(Fx::Mod, 4), side(Fx::Fx, 8)) else {
                continue;
            };
            let next = Routing {
                pattern: if n < 4 { rt.pattern } else { pattern },
                eq_post: !side(Fx::Eq, 1),
                ..rt
            };
            let mut parts = parts.clone();
            for p in &mut parts {
                p.pre = match p.fx {
                    Some(fx @ Fx::Eq) => side(fx, 1),
                    Some(fx @ Fx::Eq2) => side(fx, 2),
                    Some(fx @ Fx::Mod) => side(fx, 4),
                    Some(fx @ Fx::Fx) => side(fx, 8),
                    _ => p.pre,
                };
            }
            if fits(&parts) {
                chain = Some((next, side(Fx::Eq2, 2)));
                break;
            }
        }
        rig.order = chain.is_none().then_some(route);
        self.jointly(|a| {
            if let Some((next, eq2_pre)) = chain {
                if next != rt {
                    a.set_routing(next);
                }
                if eq2_pre != eq2 {
                    let at = super::eq2_pos_ref(a.edit.model());
                    if let Some(r) = at {
                        a.set_param(r, !eq2_pre as i16);
                        a.refresh_editor();
                        a.after_edit();
                    }
                }
            }
            a.put_rig(rig, false);
        });
        self.refresh_chain();
    }

    pub(super) fn add_block(&mut self, kind: Kind, model: i32, seg: Seg, at: usize) {
        self.put_new(kind, model, Place::At(seg, at));
    }

    /// A new rack block at a place. On a rack block it takes over its slot and, when both are of
    /// one kind, its settings.
    fn put_new(&mut self, kind: Kind, model: i32, place: Place) {
        let mut rig = self.rack.rig.clone();
        let mut route = self.route();
        let onto = match place {
            Place::Onto(Unit::Rack(id)) => rig.blocks.iter_mut().find(|b| b.id == id),
            _ => None,
        };
        if let Some(b) = onto {
            let id = b.id;
            if b.kind != kind {
                *b = Block {
                    pre: b.pre,
                    ..Block::new(id, kind)
                };
            }
            b.set_model(model);
            self.stage = Stage::Rack(id);
            return self.settle(rig, route);
        }
        if self.rack.full() {
            return;
        }
        let id = self.rack.free_id();
        let mut block = Block::new(id, kind);
        block.set_model(model);
        rig.blocks.push(block);
        let off = relocate(&mut route, &mut rig, Unit::Rack(id), place);
        self.stage = Stage::Rack(id);
        self.jointly(|a| {
            if let Some(fx) = off {
                a.set_part_on(fx, false);
            }
            a.settle(rig, route);
        });
    }

    /// Switch a preset block on at a place, with that type if one is given.
    fn put_block(&mut self, fx: Fx, ty: Option<i32>, place: Place) {
        // settings change the usual order: the one on screen counts
        let mut route = self.route();
        let mut rig = self.rack.rig.clone();
        let off = relocate(&mut route, &mut rig, Unit::Fx(fx), place);
        rig.hidden.retain(|f| *f != fx);
        self.jointly(|a| {
            if let Some(ty) = ty {
                a.set_node_type(node_of(fx), ty as i16);
            }
            if !a.part_on(fx) {
                a.set_part_on(fx, true);
            }
            if let Some(fx) = off {
                a.set_part_on(fx, false);
            }
            a.settle(rig, route);
        });
        self.show_block(fx);
    }

    /// Take gear off the chain. A preset block is switched off and waits in the gear browser.
    fn take_off(&mut self, item: &DragItem) {
        if item.kind == BLOCK && item.section == COPY {
            return self.remove_twin(item.index as u32);
        }
        match item.kind {
            AMP_A => return self.toast("The amp stays on the chain: drag it to move it", true),
            CAB_A | CAB_B => return self.toast("The cabinet stays: it can only be moved", true),
            RACK => return self.rack_action("remove", item.index, 0),
            AMP_B => return self.dual_action("remove", 0),
            SPLIT | MIX => return self.remove_split(item.index as u8),
            BLOCK => {}
            _ => return,
        }
        let unit = unit_of(
            &self.rack.rig,
            &self.layout,
            item.kind,
            item.index,
            item.section,
        );
        let Some(Unit::Fx(fx)) = unit else { return };
        self.jointly(|a| {
            if a.part_on(fx) {
                a.set_part_on(fx, false);
            }
            let mut rig = a.rack.rig.clone();
            if !rig.hidden.contains(&fx) {
                rig.hidden.push(fx);
            }
            a.put_rig(rig, false);
        });
        self.stage = Stage::Block;
        self.insp = Some(Node::Amp);
        self.insp_section = 0;
        self.refresh_inspector();
    }

    /// The preset block that takes a type picked in the browser, or why none can.
    fn block_for(&self, family: i32, model: i32, onto: Option<Unit>) -> Result<Fx, String> {
        let slots: &[Fx] = match family {
            0 => &[Fx::Booster],
            1 => &[Fx::Mod, Fx::Fx],
            2 => &[Fx::Delay, Fx::Delay2],
            _ => &[Fx::Reverb],
        };
        let parts = self.parts();
        let part = |fx: Fx| parts.iter().find(|p| p.fx == Some(fx)).unwrap();
        let onto = slots.iter().find(|fx| onto == Some(Unit::Fx(**fx)));
        let fx = *onto
            .or_else(|| slots.first().filter(|_| slots.len() == 1))
            .or_else(|| slots.iter().find(|fx| !part(**fx).shown))
            .or_else(|| slots.iter().find(|fx| !part(**fx).on))
            .ok_or(if family == 1 {
                "MOD and FX are both in use: drop it on one of them, or take a rack effect"
            } else {
                "Both KATANA delays are in use: drop it on one of them, or take a rack delay"
            })?;
        if family == 1 {
            let ty = self.type_label(fx, model).to_uppercase();
            let class = class_of(&ty);
            let other = part(if fx == Fx::Mod { Fx::Fx } else { Fx::Mod });
            if other.on && class != Some(Class::Unit) && class_of(&other.ty) == class {
                return Err(format!(
                    "The KATANA blocks play one {} at a time and {} has it: take a rack effect",
                    class_name(&ty),
                    if fx == Fx::Mod { "FX" } else { "MOD" }
                ));
            }
        }
        Ok(fx)
    }

    fn type_label(&self, fx: Fx, model: i32) -> String {
        let ty = self.panel.ty(self.panel.node(node_of(fx)), &self.edit);
        ty.and_then(|r| r.param.label(model as i16))
            .unwrap_or_default()
            .to_string()
    }

    /// Whether gear of the browser can go there; the reason if it cannot.
    fn check(&self, item: &DragItem, onto: Option<Unit>) -> Result<(), String> {
        match item.kind {
            NEW_RACK
                if self.rack.full()
                    && !matches!(onto, Some(Unit::Rack(id)) if self.rack.index_of(id).is_some()) =>
            {
                Err(format!(
                    "The rack is full ({LIMIT} effects): drop it on one of them to replace it"
                ))
            }
            NEW_TYPE => self.block_for(item.index, item.model, onto).map(|_| ()),
            NEW_RACK | OFF_CHAIN => Ok(()),
            _ => Err(String::new()),
        }
    }

    /// Put gear of the browser on the chain, or say why it does not go there.
    fn bring(&mut self, item: &DragItem, place: Place) {
        let onto = match place {
            Place::Onto(u) => Some(u),
            _ => None,
        };
        if let Err(e) = self.check(item, onto) {
            return self.toast(e, true);
        }
        let i = item.index as usize;
        match item.kind {
            NEW_RACK => {
                if let Some(&(kind, _)) = KINDS.get(i) {
                    self.put_new(kind, item.model, place);
                }
            }
            NEW_TYPE => {
                if let Ok(fx) = self.block_for(item.index, item.model, onto) {
                    self.put_block(fx, Some(item.model), place);
                }
            }
            _ => {
                if let Some(&fx) = Fx::ALL.get(i) {
                    self.put_block(fx, None, place);
                }
            }
        }
    }

    /// What releasing `item` at `x` (strip units) would do. `row`: the branch under the pointer,
    /// 0 on a chain with one amp. `inside`: the pointer is over the strip.
    fn aim(&self, item: &DragItem, x: f32, row: i32, inside: bool) -> (DropSpot, Option<Act>) {
        let refuse = |text: &str| {
            let spot = DropSpot {
                action: REFUSED,
                text: s(text),
                ..Default::default()
            };
            (spot, None)
        };
        let dual = self.rack.has_dual();
        let parts = self.parts();
        let route = self.route();
        let chain = item.kind < NEW_RACK;
        if self.rack.unsupported() {
            self.lay(&plan(&route, &|u| self.width(&parts, u), dual, None), None);
            return refuse("This preset's rack was saved by a newer Haze");
        }
        let unit = unit_of(
            &self.rack.rig,
            &self.layout,
            item.kind,
            item.index,
            item.section,
        );
        let width = |u: Unit| self.width(&parts, u);
        // the chain as it stands, without the piece in the hand
        let mut rest = route.clone();
        if let Some(u) = unit {
            if let Some((seg, i)) = rest.find(u) {
                rest.seg_mut(seg).remove(i);
            }
        }
        let still = plan(&rest, &width, dual, None);
        if [AMP_A, CAB_A, AMP_B, CAB_B].contains(&item.kind) {
            let amp = item.kind == AMP_A || item.kind == AMP_B;
            let b = item.kind == AMP_B || item.kind == CAB_B;
            return self.aim_seat(amp, b, &route, &parts, x, inside);
        }
        if item.kind == SPLIT || item.kind == NEW_SPLIT {
            let moving = (item.kind == SPLIT).then_some(item.index as u8);
            return self.aim_split(moving, &route, &parts, (x, row), inside);
        }
        if chain && unit.is_none() {
            self.lay(&still, None);
            return refuse("");
        }
        if !inside {
            self.lay(&still, unit.map(Item::Unit));
            if !chain {
                return (DropSpot::default(), None);
            }
            let spot = DropSpot {
                action: REMOVE,
                text: s("Take it off the chain"),
                ..Default::default()
            };
            return (spot, Some(Act::Off));
        }
        // amps and cabinets go onto the nearest one; the window runs those picks
        if item.kind == NEW_AMP || item.kind == NEW_CAB {
            self.lay(&still, None);
            let fits = |p: &&Placed| match p.item {
                Item::AmpA | Item::AmpB => item.kind == NEW_AMP,
                Item::CabA | Item::CabB => item.kind == NEW_CAB,
                _ => false,
            };
            let far = |p: &Placed| {
                let other = !reaches(row, p.row);
                (p.x + p.w / 2.0 - x).abs() + if other { 1000.0 } else { 0.0 }
            };
            let target = still.slots.iter().filter(fits);
            let Some(p) = target.min_by(|a, b| far(a).total_cmp(&far(b))) else {
                return refuse("");
            };
            let second = matches!(p.item, Item::AmpB | Item::CabB);
            if item.kind == NEW_AMP && item.index == 0 && !second {
                return refuse("No amp at all is a voice of the second amp only");
            }
            let spot = DropSpot {
                action: REPLACE,
                x: p.x,
                w: p.w,
                row: p.row,
                text: s(match (item.kind == NEW_AMP, second, dual) {
                    (true, false, false) => "Replace the amp",
                    (true, false, true) => "Replace amp A",
                    (true, true, _) => "Replace amp B",
                    (false, false, false) => "Replace the cabinet",
                    (false, false, true) => "Replace cabinet A",
                    (false, true, _) => "Replace cabinet B",
                }),
                target: second as i32,
            };
            return (spot, None);
        }
        // gear of the browser replaces what it is dropped on the middle of
        let over = still
            .slots
            .iter()
            .find(|p| reaches(row, p.row) && (p.x + p.w / 2.0 - x).abs() < 0.22 * p.w);
        if let (false, Some((p, onto))) = (
            chain,
            over.and_then(|p| match p.item {
                Item::Unit(u) => Some((*p, u)),
                _ => None,
            }),
        ) {
            self.lay(&still, None);
            if let Err(e) = self.check(item, Some(onto)) {
                return refuse(&e);
            }
            let name = self.unit_name(onto);
            let spot = DropSpot {
                action: REPLACE,
                x: p.x,
                w: p.w,
                row: p.row,
                text: s(format!("Replace {name}")),
                target: 0,
            };
            return (spot, Some(Act::Put(Place::Onto(onto))));
        }
        let w = match (unit, item.kind) {
            (Some(u), _) => width(u).unwrap_or(1.0),
            _ => gear_look::width(self.item_look(item).shape),
        };
        // the middle of the piece in the hand is under the pointer
        let Some(gap) = nearest(&still.gaps, x - w / 2.0, row) else {
            return refuse("");
        };
        // places count with the block still in the chain
        let at = match unit.and_then(|u| route.find(u)) {
            Some((seg, i)) if seg == gap.seg && i <= gap.at => gap.at + 1,
            _ => gap.at,
        };
        let place = Place::At(gap.seg, at);
        if !chain {
            if let Err(e) = self.check(item, None) {
                self.lay(&still, None);
                return refuse(&e);
            }
        }
        let open = plan(&rest, &width, dual, Some((gap.seg, gap.at, w)));
        let spot = DropSpot {
            action: INSERT,
            x: open.hole.0,
            w,
            row: open.hole.1,
            text: s(place_text(gap.seg, dual)),
            target: 0,
        };
        self.lay(&open, unit.map(Item::Unit));
        (spot, Some(Act::Put(place)))
    }

    /// [`Self::aim`] for an amp or a cabinet in the hand: of the places it can take, the one
    /// whose middle is nearest to the pointer.
    fn aim_seat(
        &self,
        amp: bool,
        b: bool,
        route: &Route,
        parts: &[Part],
        x: f32,
        inside: bool,
    ) -> (DropSpot, Option<Act>) {
        let dual = self.rack.has_dual();
        let item = match (amp, b) {
            (true, false) => Item::AmpA,
            (false, false) => Item::CabA,
            (true, true) => Item::AmpB,
            (false, true) => Item::CabB,
        };
        let width = |u: Unit| self.width(parts, u);
        if !inside {
            self.lay(&plan(route, &width, dual, None), Some(item));
            // amp B is the one piece of these that can go
            let gone = amp && b;
            let spot = DropSpot {
                action: if gone { REMOVE } else { REFUSED },
                text: s(match (amp, b) {
                    (true, true) => "Remove amp B",
                    (true, false) => "The amp stays on the chain: drop it between the pedals",
                    _ => "The cabinet stays on the chain: drop it behind the amp",
                }),
                ..Default::default()
            };
            return (spot, gone.then_some(Act::Off));
        }
        let (line, _) = line_of(route, amp, b, dual);
        let best = (0..=line.len())
            .map(|k| {
                let p = plan(&reseat(route, amp, b, k, dual), &width, dual, None);
                let at = *p.slots.iter().find(|s| s.item == item).unwrap();
                (k, p, at)
            })
            .min_by(|a, b| {
                let far = |at: &Placed| (at.x + at.w / 2.0 - x).abs();
                far(&a.2).total_cmp(&far(&b.2))
            });
        let (k, open, at) = best.unwrap();
        let before = line[..k].iter().rev().find(|u| width(**u).is_some());
        let (amp_name, cab_name) = if b {
            ("Amp B", "Cabinet B")
        } else {
            ("Amp", "Cabinet")
        };
        let text = match (before, amp) {
            (None, true) => format!("{amp_name} first, the effects behind it"),
            (None, false) => format!(
                "{cab_name} right behind {}",
                if b { "amp B" } else { "the amp" }
            ),
            (Some(u), true) => format!("{amp_name} after {}", self.unit_name(*u)),
            (Some(u), false) => format!("{cab_name} after {}", self.unit_name(*u)),
        };
        self.lay(&open, Some(item));
        let spot = DropSpot {
            action: INSERT,
            x: at.x,
            w: at.w,
            row: at.row,
            text: s(text),
            target: 0,
        };
        (spot, Some(Act::Seat(amp, b, k)))
    }

    /// [`Self::aim`] for the fork of a split: `moving`, or a new one from the gear browser.
    fn aim_split(
        &self,
        moving: Option<u8>,
        route: &Route,
        parts: &[Part],
        (x, row): (f32, i32),
        inside: bool,
    ) -> (DropSpot, Option<Act>) {
        let dual = self.rack.has_dual();
        let width = |u: Unit| self.width(parts, u);
        let item = moving.map(Item::Split);
        let now = plan(route, &width, dual, None);
        let full = moving.is_none() && route.forks().len() >= SPLITS;
        if !inside || full {
            self.lay(&now, item);
            let (action, text) = match (moving, inside) {
                (None, false) => return (DropSpot::default(), None),
                (None, true) => (REFUSED, SPLITS_FULL),
                (Some(_), _) => (REMOVE, "Remove the split"),
            };
            let spot = DropSpot {
                action,
                text: s(text),
                ..Default::default()
            };
            return (spot, moving.map(|_| Act::Off));
        }
        let (base, fork) = match moving {
            Some(n) if (n as usize) < route.forks().len() => unfork(route, n as usize),
            _ => (route.clone(), new_fork()),
        };
        let bare = plan(&base, &width, dual, None);
        let far = |g: &Gap| {
            let other = if reaches(row, g.row) { 0.0 } else { 1000.0 };
            (g.x + SPLIT_W / 2.0 - x).abs() + other
        };
        let Some(gap) = split_places(&bare).min_by(|a, b| far(a).total_cmp(&far(b))) else {
            return (DropSpot::default(), None);
        };
        // what already is where the pointer says stays as it is, paths and all
        let (next, n) = insert_fork(&base, gap.seg, gap.at, fork, dual);
        let open = match moving {
            None => plan(&base, &width, dual, Some((gap.seg, gap.at, SPLIT_W))),
            Some(_) => plan(&next, &width, dual, None),
        };
        let at = open.slots.iter().find(|p| p.item == Item::Split(n as u8));
        let (spot_x, spot_row) = match moving {
            None => open.hole,
            Some(_) => at.map_or((gap.x, 0), |p| (p.x, p.row)),
        };
        self.lay(&open, item);
        let spot = DropSpot {
            action: INSERT,
            x: spot_x,
            w: SPLIT_W,
            row: spot_row,
            text: s(split_text(&next, n, dual)),
            target: 0,
        };
        (spot, Some(Act::Split(moving, gap.seg, gap.at)))
    }

    /// Split `n` of the order, if there is one.
    pub(super) fn split(&self, n: u8) -> Option<Split> {
        let order = self.rack.rig.order.as_ref()?;
        order.split_of(n as usize)
    }

    fn split_chain(&mut self, moving: Option<u8>, seg: Seg, at: usize) {
        let route = self.route();
        let dual = self.rack.has_dual();
        let (base, fork) = match moving {
            Some(n) if (n as usize) < route.forks().len() => unfork(&route, n as usize),
            _ if route.forks().len() >= SPLITS => return self.toast(SPLITS_FULL, true),
            _ => (route.clone(), new_fork()),
        };
        let (next, n) = insert_fork(&base, seg, at, fork, dual);
        self.stage = Stage::Mix(n as u8);
        if next != route {
            self.settle(self.rack.rig.clone(), next);
        } else {
            self.refresh_chain();
        }
    }

    pub(super) fn remove_split(&mut self, n: u8) {
        let route = self.route();
        if n as usize >= route.forks().len() {
            return;
        }
        if matches!(self.stage, Stage::Mix(_)) {
            self.stage = Stage::Block;
        }
        self.settle(self.rack.rig.clone(), unsplit(&route, n as usize));
    }

    /// The fork of split `n` one place earlier or later along its line.
    fn shift_split(&mut self, n: u8, d: i32) {
        let route = self.route();
        let dual = self.rack.has_dual();
        if n as usize >= route.forks().len() {
            return;
        }
        let parts = self.parts();
        let width = |u: Unit| self.width(&parts, u);
        let (base, fork) = unfork(&route, n as usize);
        let bare = plan(&base, &width, dual, None);
        let row = plan(&route, &width, dual, None)
            .slots
            .iter()
            .find(|p| p.item == Item::Split(n))
            .map_or(0, |p| p.row);
        // along the line it is on: a branch of the second amp, or the common line and branch A
        let places: Vec<(Route, usize)> = split_places(&bare)
            .filter(|g| g.row == 0 || (g.row == 2) == (row == 2))
            .map(|g| insert_fork(&base, g.seg, g.at, fork.clone(), dual))
            .collect();
        // places that change nothing on screen are passed over; numbers do not show
        let shown = |r: &Route| {
            let p = plan(r, &width, dual, None);
            let plain = |i| match i {
                Item::Split(_) => Item::Split(0),
                Item::Mix(_) => Item::Mix(0),
                other => other,
            };
            let slots = p.slots.iter().map(|p| (plain(p.item), p.row));
            slots.collect::<Vec<_>>()
        };
        let now = shown(&route);
        let Some(mut i) = places.iter().position(|(r, _)| shown(r) == now) else {
            return;
        };
        loop {
            let Some(j) = i
                .checked_add_signed(d as isize)
                .filter(|j| *j < places.len())
            else {
                return;
            };
            i = j;
            if shown(&places[i].0) != now {
                let (next, n) = places[i].clone();
                self.stage = Stage::Mix(n as u8);
                return self.settle(self.rack.rig.clone(), next);
            }
        }
    }

    fn unit_name(&self, u: Unit) -> String {
        match u {
            Unit::Rack(id) => match self.rack.twin(id) {
                Some(t) => format!("{} 2", self.twin_face(t).0),
                None => {
                    let b = self.rack.rig.blocks.iter().find(|b| b.id == id);
                    b.map_or("", model_name).to_string()
                }
            },
            Unit::Fx(Fx::Eq2) => "EQ 2".into(),
            Unit::Fx(fx) => nice(self.panel.node(node_of(fx)).title),
        }
    }

    fn seat(&mut self, amp: bool, b: bool, k: usize) {
        let route = self.route();
        let next = reseat(&route, amp, b, k, self.rack.has_dual());
        if next != route {
            self.settle(self.rack.rig.clone(), next);
        }
    }

    /// An amp or a cabinet past one effect of the strip, earlier or later.
    fn shift_seat(&mut self, amp: bool, b: bool, d: i32) {
        let dual = self.rack.has_dual();
        if b && !dual {
            return;
        }
        let parts = self.parts();
        let (line, mut k) = line_of(&self.route(), amp, b, dual);
        loop {
            let crossed = if d < 0 { k.checked_sub(1) } else { Some(k) };
            let Some(u) = crossed.and_then(|i| line.get(i)) else {
                return;
            };
            k = if d < 0 { k - 1 } else { k + 1 };
            // blocks that are not on the strip are passed over
            if self.width(&parts, *u).is_some() {
                return self.seat(amp, b, k);
            }
        }
    }

    /// Move the slots on screen to where `plan` has them. The piece in the hand stays: it holds
    /// the pointer.
    fn lay(&self, plan: &Plan, carried: Option<Item>) {
        for (i, item) in self.placed.iter().enumerate() {
            let Some(mut row) = self.slots.row_data(i) else {
                break;
            };
            let ghost = carried == Some(*item);
            let at = plan.slots.iter().find(|p| p.item == *item);
            let (x, line) = at.map_or((row.x, row.row), |p| (p.x, p.row));
            if (row.x, row.row, row.ghost) != (x, line, ghost) {
                (row.x, row.row, row.ghost) = (x, line, ghost);
                self.slots.set_row_data(i, row);
            }
        }
        if self.drag_units.is_some() {
            self.show_wires(plan);
        }
    }

    fn show_wires(&self, plan: &Plan) {
        let wires = wire_rows(plan, self.rack.has_dual());
        let ui = self.ui();
        ui.set_chain_wires(Rc::new(VecModel::from(wires)).into());
        ui.set_chain_deep(plan.deep);
    }

    /// Look of something that is not on the chain yet.
    fn item_look(&self, item: &DragItem) -> GearLook {
        match item.kind {
            NEW_RACK => {
                let kind = KINDS.get(item.index as usize).map_or(Kind::Drive, |k| k.0);
                let mut b = Block::new(1, kind);
                if kind.models().iter().any(|m| m.0 == item.model) {
                    b.model = item.model;
                }
                block_look(&b)
            }
            NEW_TYPE => {
                let (fx, family) = match item.index {
                    0 => (Fx::Booster, Family::Drive),
                    1 => (Fx::Mod, Family::Other),
                    2 => (Fx::Delay, Family::Delay),
                    _ => (Fx::Reverb, Family::Reverb),
                };
                let d = self.panel.node(node_of(fx));
                let mut patch = self.edit.clone();
                if let Some(ty) = self.panel.ty(d, &patch) {
                    patch.set(ty, item.model as i16);
                }
                let knobs = self.panel.knob_count(d, &patch);
                look(family, &self.type_label(fx, item.model), knobs)
            }
            OFF_CHAIN => {
                let fx = Fx::ALL.get(item.index as usize).copied();
                let parts = self.parts();
                let part = parts.iter().find(|p| p.fx == fx);
                part.map(|p| p.look.clone()).unwrap_or_default()
            }
            _ => GearLook::default(),
        }
    }

    pub(super) fn chain_over(
        &mut self,
        item: &DragItem,
        x: f32,
        row: i32,
        inside: bool,
    ) -> DropSpot {
        if self.hw || self.sel.is_none() || self.layout.is_empty() {
            return DropSpot::default();
        }
        if self.drag_units.is_none() {
            // the scale of the strip holds still while something is in the hand
            let units = self.ui().get_chain_units();
            let extra = match item.kind {
                NEW_RACK | NEW_TYPE | OFF_CHAIN => gear_look::width(self.item_look(item).shape),
                NEW_SPLIT => SPLIT_W,
                _ => 0.0,
            };
            self.drag_units = Some(units + extra);
            self.ui().set_chain_units(units + extra);
        }
        self.aim(item, x, row, inside).0
    }

    /// The piece was let go. Amps and cabinets are left to the caller, see `DropSpot.target`.
    pub(super) fn chain_drop(
        &mut self,
        item: &DragItem,
        x: f32,
        row: i32,
        inside: bool,
    ) -> DropSpot {
        if self.hw || self.sel.is_none() || self.layout.is_empty() {
            return DropSpot::default();
        }
        let (spot, act) = self.aim(item, x, row, inside);
        self.chain_drag_cancel();
        match act {
            Some(Act::Off) => self.take_off(item),
            Some(Act::Seat(amp, b, k)) => self.seat(amp, b, k),
            Some(Act::Split(n, seg, at)) => self.split_chain(n, seg, at),
            Some(Act::Put(place)) if item.kind >= NEW_RACK => self.bring(item, place),
            Some(Act::Put(place)) => {
                let unit = unit_of(
                    &self.rack.rig,
                    &self.layout,
                    item.kind,
                    item.index,
                    item.section,
                );
                if let Some(unit) = unit {
                    self.move_unit(unit, place);
                }
            }
            None if spot.action == REFUSED && !spot.text.is_empty() => {
                self.toast(spot.text.to_string(), true);
            }
            None => {}
        }
        spot
    }

    pub(super) fn chain_drag_cancel(&mut self) {
        self.drag_units = None;
        self.refresh_chain();
    }

    fn move_unit(&mut self, unit: Unit, place: Place) {
        let mut route = self.route();
        let before = route.clone();
        let mut rig = self.rack.rig.clone();
        relocate(&mut route, &mut rig, unit, place);
        if route != before {
            self.settle(rig, route);
        }
    }

    /// One place earlier or later in the chain.
    fn shift(&mut self, unit: Unit, d: i32) {
        let mut rest = self.route();
        let Some((seg, i)) = rest.find(unit) else {
            return;
        };
        rest.seg_mut(seg).remove(i);
        let parts = self.parts();
        let gaps = plan(
            &rest,
            &|u| self.width(&parts, u),
            self.rack.has_dual(),
            None,
        )
        .gaps;
        // along the line the block is on: branch B, or the common line and branch A; of two
        // paths the one it is on, and the upper one for a block that comes from outside
        let route = self.route();
        let lower = |r: &Route, s: Seg| {
            let branch_b = matches!(r.like(s), Seg::B1 | Seg::LoopB | Seg::B2);
            branch_b
                || matches!(s, Seg::PathB(_))
                    && s.fork().is_some()
                    && !r.like(s).stereo()
                    && !matches!(r.like(s), Seg::A1 | Seg::Loop)
        };
        let b = lower(&route, seg) || matches!(seg, Seg::PathB(_));
        let other_path = |s: Seg| match s {
            Seg::PathB(n) => seg != Seg::PathB(n),
            Seg::PathA(n) => seg == Seg::PathB(n),
            _ => false,
        };
        let branch = matches!(route.like(seg), Seg::B1 | Seg::LoopB | Seg::B2);
        let line: Vec<Gap> = gaps
            .into_iter()
            .filter(|g| {
                let of_b = matches!(route.like(g.seg), Seg::B1 | Seg::LoopB | Seg::B2);
                let amps = matches!(route.like(seg), Seg::Pre | Seg::Main);
                !other_path(g.seg) && (g.row == 0 || of_b == branch || (amps && of_b == b))
            })
            .collect();
        // without a second amp the last place of A2 is the first one of Main
        let now = line
            .iter()
            .position(|g| g.seg == seg && g.at >= i)
            .or_else(|| line.iter().position(|g| g.seg == Seg::Main));
        let Some(to) = now.and_then(|n| line.get((n as i32 + d) as usize)) else {
            return;
        };
        let mut route = rest;
        route.seg_mut(to.seg).insert(to.at, unit);
        self.settle(self.rack.rig.clone(), route);
    }

    /// Menu and keys of a slot.
    pub(super) fn slot_action(&mut self, op: &str, item: &DragItem) {
        if self.hw || self.sel.is_none() || self.rack.unsupported() {
            return;
        }
        let unit = unit_of(
            &self.rack.rig,
            &self.layout,
            item.kind,
            item.index,
            item.section,
        );
        match (op, unit) {
            ("bypass", Some(_)) => self.slot_toggled(item.kind, item.index, item.section),
            ("copy", Some(_)) if item.kind == RACK => self.rack_action("copy", item.index, 0),
            ("copy", Some(u)) => self.duplicate(u),
            ("remove", _) => self.take_off(item),
            ("earlier" | "later", None) if item.kind == SPLIT => {
                self.shift_split(item.index as u8, if op == "later" { 1 } else { -1 })
            }
            ("earlier", Some(u)) => self.shift(u, -1),
            ("later", Some(u)) => self.shift(u, 1),
            ("earlier" | "later", None) if [AMP_A, CAB_A, AMP_B, CAB_B].contains(&item.kind) => {
                let amp = item.kind == AMP_A || item.kind == AMP_B;
                let b = item.kind == AMP_B || item.kind == CAB_B;
                self.shift_seat(amp, b, if op == "later" { 1 } else { -1 })
            }
            _ => {}
        }
    }

    /// A click in the gear browser: in the place of `target` (a slot, kind -1 for none), or
    /// where such gear usually goes. `side`: 0 auto, 1 before the amp, 2 after it.
    pub(super) fn chain_place(&mut self, item: &DragItem, target: &DragItem, side: i32) {
        self.audition_end();
        if self.hw || self.sel.is_none() || self.rack.unsupported() {
            return;
        }
        let route = self.route();
        if item.kind == NEW_SPLIT {
            // where the list says, else at the end of the chain
            let host = if side == 1 { Host::Pre } else { Host::Main };
            let seg = end_of(&route, host);
            return self.split_chain(None, seg, route.seg(seg).len());
        }
        let onto = unit_of(
            &self.rack.rig,
            &self.layout,
            target.kind,
            target.index,
            target.section,
        );
        let (pre_end, post_end) = (end_of(&route, Host::Pre), end_of(&route, Host::Main));
        let place = match (onto, item.kind) {
            (Some(u), _) => Place::Onto(u),
            (None, NEW_RACK) => {
                let kind = KINDS.get(item.index as usize).map(|k| k.0);
                let pre = side == 1 || (side == 0 && kind.is_some_and(starts_pre));
                Place::At(if pre { pre_end } else { post_end }, usize::MAX)
            }
            (None, _) if side == 1 => Place::At(pre_end, usize::MAX),
            (None, _) if side == 2 => Place::At(post_end, usize::MAX),
            _ => Place::Keep,
        };
        self.bring(item, place);
    }

    /// The effects of the gear browser: rack models, the types of the KATANA blocks that the
    /// engine plays, and what was taken off the chain.
    pub(super) fn refresh_gear_effects(&self) {
        let titles = [
            "Drive",
            "Dynamics",
            "EQ",
            "Modulation",
            "Pitch & filter",
            "Delay",
            "Reverb",
        ];
        let mut groups: Vec<Vec<GearModel>> = vec![Vec::new(); titles.len()];
        for (i, (kind, _)) in KINDS.iter().enumerate() {
            let group = match kind {
                Kind::Drive => 0,
                Kind::Compressor => 1,
                Kind::Eq => 2,
                Kind::Modulation => 3,
                Kind::Filter | Kind::Pitch => 4,
                Kind::Delay => 5,
                Kind::Reverb => 6,
                Kind::Special => 7,
            };
            for &(model, name) in kind.models() {
                // the utility boxes go where one would look for them
                let group = match (group, model) {
                    (7, 0 | 1) => 1,
                    (7, 2..=4) => 3,
                    (7, 5 | 101 | 102) => 4,
                    (7, _) => 2,
                    _ => group,
                };
                let item = DragItem {
                    kind: NEW_RACK,
                    index: i as i32,
                    section: 0,
                    model,
                };
                groups[group].push(GearModel {
                    name: s(name),
                    look: self.item_look(&item),
                    item,
                    tag: s("RACK"),
                    fav: false,
                });
            }
        }
        for (family, fx) in [Fx::Booster, Fx::Mod, Fx::Delay, Fx::Reverb]
            .into_iter()
            .enumerate()
        {
            let Some(ty) = self.panel.ty(self.panel.node(node_of(fx)), &self.edit) else {
                continue;
            };
            for (model, label) in ty.param.labels.iter() {
                let name = label.to_uppercase();
                let group = match (family, class_of(&name)) {
                    (0, _) => 0,
                    (2, _) => 5,
                    (3, _) => 6,
                    (_, None) => continue,
                    (_, Some(Class::Comp)) => 1,
                    (_, Some(Class::Eq)) => 2,
                    (_, Some(Class::Modulation)) => 3,
                    (_, Some(Class::Unit)) => match name.as_str() {
                        "SLOW GEAR" => 1,
                        "VIBRATO" | "SLICER" | "RING MOD" => 3,
                        _ => 4,
                    },
                };
                let item = DragItem {
                    kind: NEW_TYPE,
                    index: family as i32,
                    section: 0,
                    model: *model as i32,
                };
                groups[group].push(GearModel {
                    name: s(nice(label)),
                    look: self.item_look(&item),
                    item,
                    tag: s("KATANA"),
                    fav: false,
                });
            }
        }
        let mut out: Vec<GearGroup> = titles
            .iter()
            .zip(groups)
            .map(|(title, models)| GearGroup {
                title: s(*title),
                models: Rc::new(VecModel::from(models)).into(),
            })
            .collect();
        let off: Vec<GearModel> = self
            .parts()
            .into_iter()
            .filter(|p| !p.shown && p.fx.is_some())
            .map(|p| {
                let fx = p.fx.unwrap();
                let title = nice(self.panel.node(p.node).title);
                GearModel {
                    name: s(if fx == Fx::Eq2 { "EQ 2".into() } else { title }),
                    look: p.look,
                    item: DragItem {
                        kind: OFF_CHAIN,
                        index: Fx::ALL.iter().position(|f| *f == fx).unwrap() as i32,
                        section: 0,
                        model: 0,
                    },
                    tag: s("KATANA"),
                    fav: false,
                }
            })
            .collect();
        out.push(GearGroup {
            title: s("Off the chain"),
            models: Rc::new(VecModel::from(off)).into(),
        });
        for g in &out {
            for (i, mut m) in g.models.iter().enumerate() {
                m.fav = self.gear_is_fav(&format!("{}:{}", m.tag.to_lowercase(), m.name));
                g.models.set_row_data(i, m);
            }
        }
        self.ui()
            .set_gear_effects(Rc::new(VecModel::from(out)).into());
        self.find_effects();
    }
}

fn class_name(ty: &str) -> &'static str {
    match class_of(ty) {
        Some(Class::Comp) => "compressor",
        Some(Class::Eq) => "equalizer",
        _ => "modulation",
    }
}

fn update(model: &slint::VecModel<ChainSlot>, rows: Vec<ChainSlot>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gen3_mod_and_fx_type_has_a_class() {
        use katana_core::{map::ParamRef, Model};
        let ty = ParamRef::find_in(
            Model::Gen3,
            "FX(4)",
            katana_core::map::Key::Prm("PRMID_PATCH_FX_TYPE"),
        )
        .unwrap();
        for t in 0..31 {
            let label = ty.param.label(t).unwrap().to_uppercase();
            // the PC engine has no WAVE SYNTH on either generation
            assert_eq!(class_of(&label).is_some(), label != "WAVE SYNTH", "{label}");
        }
    }

    fn part(node: Node, pre: bool, ty: &str) -> Part {
        Part {
            fx: fx_of(node),
            node,
            on: true,
            pre,
            ty: ty.into(),
            shown: true,
            look: GearLook::default(),
        }
    }

    fn board() -> Vec<Part> {
        vec![
            part(Node::Ns, true, ""),
            part(Node::PedalFx, true, "WAH"),
            part(Node::Booster, true, "T-SCREAM"),
            part(Node::Mod, true, "COMP"),
            part(Node::Eq, true, ""),
            part(Node::SendReturn, false, ""),
            part(Node::Fx, false, "CHORUS"),
            part(Node::Delay, false, ""),
            part(Node::Delay2, false, ""),
            part(Node::Reverb, false, ""),
        ]
    }

    fn racks(sides: &[bool]) -> Vec<Block> {
        let one = |(i, pre): (usize, &bool)| Block {
            pre: *pre,
            ..Block::new(i as u32, Kind::Drive)
        };
        sides.iter().enumerate().map(one).collect()
    }

    fn lay(parts: &[Part], route: &Route, dual: bool) -> Plan {
        let width = |u: Unit| match u {
            Unit::Rack(_) => Some(1.15),
            Unit::Fx(fx) => {
                let p = parts.iter().find(|p| p.fx == Some(fx))?;
                (p.shown && played(parts, p)).then_some(1.0)
            }
        };
        plan(route, &width, dual, None)
    }

    fn names(p: &Plan) -> Vec<String> {
        p.slots
            .iter()
            .map(|p| match p.item {
                Item::Unit(Unit::Fx(fx)) => format!("{fx:?}"),
                Item::Unit(Unit::Rack(i)) => format!("Rack({i})"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn idle(parts: &[Part]) -> Vec<Node> {
        let mut idle = parts.iter().filter(|p| !played(parts, p));
        idle.by_ref().map(|p| p.node).collect()
    }

    #[test]
    fn the_strip_is_in_engine_order() {
        let f = board();
        let p = lay(&f, &usual(&f, &racks(&[true, false]), &[]), false);
        assert_eq!(
            names(&p),
            [
                "Gate", "Mod", "Eq", "Booster", "Rack(0)", "AddPre", "AmpA", "CabA", "Fx", "Delay",
                "Delay2", "Reverb", "Rack(1)", "AddPost"
            ]
        );
        assert_eq!(
            idle(&f),
            [Node::PedalFx, Node::SendReturn],
            "PEDAL FX and FX LOOP are not played"
        );
        assert!(p
            .slots
            .windows(2)
            .all(|w| (w[0].x + w[0].w - w[1].x).abs() < 1e-4));
    }

    #[test]
    fn a_second_amp_splits_after_the_pre_effects_and_joins_before_the_delay() {
        let f = board();
        let mut route = usual(&f, &racks(&[true]), &[]);
        let p = lay(&f, &route, true);
        let find = |p: &Plan, i: Item| *p.slots.iter().find(|s| s.item == i).unwrap();
        let (fx, delay) = (
            Item::Unit(Unit::Fx(Fx::Fx)),
            Item::Unit(Unit::Fx(Fx::Delay)),
        );
        assert_eq!(find(&p, Item::AmpA).x, find(&p, Item::AmpB).x);
        assert_eq!((find(&p, Item::AmpA).row, find(&p, Item::AmpB).row), (1, 2));
        // effects after the amp but before the delay only reach amp A
        assert_eq!(find(&p, fx).row, 1);
        assert_eq!(find(&p, delay).row, 0);
        assert!(p.split < find(&p, Item::AmpA).x && find(&p, delay).x >= p.join);
        // a pedal on one branch pushes both amps
        route.pre.retain(|u| *u != Unit::Rack(0));
        route.b1.push(Unit::Rack(0));
        let q = lay(&f, &route, true);
        assert_eq!(find(&q, Item::AmpA).x, find(&q, Item::AmpB).x);
        assert_eq!(find(&q, Item::Unit(Unit::Rack(0))).row, 2);
    }

    #[test]
    fn only_the_first_of_two_alike_effects_plays() {
        let mut f = board();
        f[3].ty = "PHASER".into();
        assert_eq!(idle(&f), [Node::PedalFx, Node::SendReturn, Node::Fx]);
        f[3].on = false;
        assert_eq!(idle(&f), [Node::PedalFx, Node::SendReturn]);
        f[6].ty = "SOUND HOLD".into();
        assert_eq!(idle(&f), [Node::PedalFx, Node::SendReturn, Node::Fx]);
    }

    #[test]
    fn mod_and_fx_cross_the_amp_only_where_a_pattern_allows() {
        assert_eq!(pattern_for(0, true, false), Some(1));
        assert_eq!(pattern_for(4, true, true), Some(5));
        assert_eq!(pattern_for(6, true, true), Some(6));
        assert_eq!(pattern_for(5, false, false), Some(0));
        assert_eq!(pattern_for(2, false, true), None);
    }

    #[test]
    fn every_place_of_the_chain_can_be_reached_and_nothing_gets_lost() {
        let f = board();
        for dual in [false, true] {
            let blocks = racks(&[true, false]);
            let route = usual(&f, &blocks, &[]);
            for (_, unit) in route.units() {
                let mut rest = route.clone();
                let (seg, i) = rest.find(unit).unwrap();
                rest.seg_mut(seg).remove(i);
                let p = lay(&f, &rest, dual);
                let segs: std::collections::BTreeSet<Seg> = p.gaps.iter().map(|g| g.seg).collect();
                let mut line = vec![Seg::Pre, Seg::Loop, Seg::Main];
                if dual {
                    line.extend([Seg::A1, Seg::A2, Seg::B1, Seg::B2]);
                }
                assert!(line.iter().all(|s| segs.contains(s)));
                if dual {
                    assert!(segs.contains(&Seg::LoopB));
                }
                for g in &p.gaps {
                    let row = if dual { g.row } else { 0 };
                    let at = nearest(&p.gaps, g.x, row).unwrap();
                    assert_eq!((at.x, at.row), (g.x, g.row));
                    let mut next = rest.clone();
                    next.seg_mut(g.seg).insert(g.at, unit);
                    assert!(next.valid());
                    assert_eq!(next.units().count(), route.units().count());
                }
            }
        }
    }

    #[test]
    fn a_dropped_block_lands_where_the_gap_was() {
        let f = board();
        let mut rig = Rig {
            blocks: racks(&[true, false]),
            ..Default::default()
        };
        let usual = usual(&f, &rig.blocks, &[]);
        let gate = Unit::Fx(Fx::Gate);
        // forward within its own segment: the places behind it shift
        let mut r = usual.clone();
        relocate(&mut r, &mut rig, gate, Place::At(Seg::Pre, 3));
        assert_eq!(r.find(gate), Some((Seg::Pre, 2)));
        // onto a preset block: that one leaves the strip but keeps a place
        let mut r = usual.clone();
        let off = relocate(
            &mut r,
            &mut rig,
            Unit::Rack(1),
            Place::Onto(Unit::Fx(Fx::Delay)),
        );
        assert_eq!((off, &rig.hidden[..]), (Some(Fx::Delay), &[Fx::Delay][..]));
        assert_eq!(r.find(Unit::Rack(1)), Some((Seg::Main, 0)));
        assert!(r.valid() && r.find(Unit::Fx(Fx::Delay)).is_some());
        // onto a rack block: that one is gone
        let mut r = usual.clone();
        relocate(
            &mut r,
            &mut rig,
            Unit::Fx(Fx::Reverb),
            Place::Onto(Unit::Rack(0)),
        );
        assert_eq!(rig.blocks.len(), 1);
        assert_eq!(r.find(Unit::Rack(0)), None);
    }

    #[test]
    fn the_amps_and_cabinets_move_through_their_lines_and_keep_the_order() {
        let f = board();
        let route = usual(&f, &racks(&[true, false]), &[]);
        let order = |r: &Route| -> Vec<Unit> { r.units().map(|(_, u)| u).collect() };
        for dual in [false, true] {
            let mut route = route.clone();
            if dual {
                route = reconcile(&route, &route, true);
                route.a1 = std::mem::take(&mut route.pre);
                route.b1 = vec![route.a1.pop().unwrap()];
                route.b2 = vec![route.a1.pop().unwrap()];
            }
            for (amp, b) in [(true, false), (false, false), (true, true), (false, true)] {
                if b && !dual {
                    continue;
                }
                let (line, now) = line_of(&route, amp, b, dual);
                assert_eq!(reseat(&route, amp, b, now, dual), route, "where it is");
                for k in 0..=line.len() {
                    let next = reseat(&route, amp, b, k, dual);
                    assert!(next.valid());
                    assert_eq!(line_of(&next, amp, b, dual), (line.clone(), k));
                    if !b {
                        assert_eq!(order(&next).len(), order(&route).len());
                    }
                }
            }
            if dual {
                // amp B ahead of its pedal: the pedal is between it and its cabinet
                let moved = reseat(&route, true, true, 0, true);
                assert_eq!((moved.b1.len(), &moved.loop_b), (0, &route.b1));
                assert_eq!(moved.a1, route.a1);
            }
        }
        // the amp ahead of every pedal: all of them are in its loop
        let first = reseat(&route, true, false, 0, false);
        assert!(first.pre.is_empty() && first.lp == route.pre);
        // the cabinet at the end: the effects behind it go between it and the amp
        let last = reseat(&route, false, false, 99, false);
        assert!(last.a2.is_empty() && last.main.is_empty());
    }

    #[test]
    fn the_line_forks_moves_its_fork_and_becomes_one_again() {
        let f = board();
        let racks = racks(&[false, false]);
        let one = usual(&f, &racks, &[]);
        let end = one.main.len();
        let (mut two, n) = insert_fork(&one, Seg::Main, end, new_fork(), false);
        assert_eq!((n, two.split.map(|s| s.at)), (0, Some(Host::Main)));
        assert_eq!(unsplit(&two, 0), one);
        let unit = two.main.pop().unwrap();
        two.path_b.push(unit);
        let p = lay(&f, &two, false);
        let row = |i: Item| p.slots.iter().find(|s| s.item == i).unwrap().row;
        assert_eq!(row(Item::Unit(unit)), 2);
        assert_eq!((row(Item::Split(0)), row(Item::Mix(0))), (0, 0));
        // in front of the amps, the amp stands behind the mixer and cannot pass the fork
        let (base, fork) = unfork(&two, 0);
        let (front, _) = insert_fork(&base, Seg::Pre, 0, fork, false);
        assert_eq!(front.path_b, [unit]);
        assert_eq!(seats(&front, true, false, false)[0], Seg::Join(0));
        assert_eq!(reseat(&front, true, false, 0, false).split, front.split);
        assert!(in_front(&front, Seg::PathB(0)));
        // removed, nothing is lost and the paths follow each other
        let all = |r: &Route| r.units().count();
        assert_eq!(all(&unsplit(&front, 0)), all(&two));
        assert!(front.valid() && unsplit(&front, 0).valid());
    }

    #[test]
    fn splits_in_series_and_inside_the_branches() {
        let f = board();
        let one = usual(&f, &racks(&[true, false]), &[]);
        let all = |r: &Route| r.units().count();
        // three after one another on the common line, each removable on its own
        let mut route = one.clone();
        for _ in 0..SPLITS {
            let seg = end_of(&route, Host::Main);
            let at = route.seg(seg).len();
            route = insert_fork(&route, seg, at, new_fork(), false).0;
        }
        assert!(route.valid() && route.forks().len() == SPLITS);
        route.seg_mut(Seg::PathA(1)).push(Unit::Fx(Fx::Gate));
        route.pre.retain(|u| *u != Unit::Fx(Fx::Gate));
        let p = lay(&f, &route, false);
        let x = |i: Item| p.slots.iter().find(|s| s.item == i).unwrap().x;
        assert!(x(Item::Mix(0)) < x(Item::Split(1)) && x(Item::Mix(1)) < x(Item::Split(2)));
        assert!(!p.deep);
        for n in 0..SPLITS {
            let less = unsplit(&route, n);
            assert!(less.valid() && less.forks().len() == SPLITS - 1);
            assert_eq!(all(&less), all(&route), "split {n}");
        }
        // a fork in front of another one keeps it behind its mixer
        let (both, n) = insert_fork(
            &insert_fork(&one, Seg::Main, 2, new_fork(), false).0,
            Seg::Main,
            1,
            new_fork(),
            false,
        );
        assert_eq!(n, 0);
        assert_eq!(all(&both), all(&one));
        assert_eq!(both.join, one.main[1..2]);
        // and behind the mixer of another one
        let (tail, n) = insert_fork(
            &insert_fork(&one, Seg::Main, 0, new_fork(), false).0,
            Seg::Join(0),
            1,
            new_fork(),
            false,
        );
        assert_eq!((n, tail.join.len()), (1, 1));
        assert_eq!(all(&tail), all(&one));
        // inside the branches of two amps the strip gets its extra rows
        let mut two = reconcile(&one, &one, true);
        two = insert_fork(&two, Seg::LoopB, 0, new_fork(), true).0;
        two = insert_fork(&two, Seg::B2, 0, new_fork(), true).0;
        two.seg_mut(Seg::PathB(1)).push(Unit::Rack(9));
        let width = |_: Unit| Some(1.0);
        let p = plan(&two, &width, true, None);
        assert!(p.deep);
        let at = |i: Item| *p.slots.iter().find(|s| s.item == i).unwrap();
        assert_eq!(at(Item::Unit(Unit::Rack(9))).row, 6);
        assert_eq!(at(Item::Split(1)).row, 2);
        // without the second amp they move to the line, their numbers kept
        let back = reconcile(&two, &one, false);
        assert_eq!(back.split_of(0).map(|s| s.at), Some(Host::Loop));
        assert_eq!(back.split_of(1).map(|s| s.at), Some(Host::Main));
        assert!(back.valid());
    }

    #[test]
    fn a_stored_order_follows_the_preset() {
        let f = board();
        let now = usual(&f, &racks(&[true]), &[]);
        let order = Route {
            pre: vec![Unit::Fx(Fx::Gate)],
            b1: vec![Unit::Fx(Fx::Booster), Unit::Rack(9)],
            b2: vec![Unit::Fx(Fx::Delay)],
            ..Default::default()
        };
        let two = reconcile(&order, &now, true);
        assert_eq!(two.b1, [Unit::Fx(Fx::Booster)], "a block that is gone");
        assert_eq!(two.units().count(), now.units().count());
        let one = reconcile(&order, &now, false);
        assert!(one.b1.is_empty() && one.b2.is_empty() && one.valid());
        assert_eq!(one.main[0], Unit::Fx(Fx::Delay));
        assert_eq!(one.units().count(), now.units().count());
        assert!(alike(&now, &now, true, &|_| true));
        assert!(!alike(&now, &one, false, &|_| true));
    }

    #[test]
    fn eq2_sections_match_panel_definitions() {
        use crate::panel::Panel;
        use katana_core::{patch::Patch, Model};

        for model in [Model::Mk2, Model::Gen3] {
            let panel = Panel::for_model(model);
            let patch = Patch::new(model);
            let sections = panel.sections(panel.node(Node::Eq), &patch);
            let first = eq2_section_for(model);
            assert_eq!(sections[first].name, "EQ 2", "{model:?}");
            for (i, sec) in sections.iter().enumerate() {
                assert_eq!(
                    is_eq2_section_for(model, i),
                    sec.name.starts_with("EQ 2"),
                    "{model:?} section {i} ({})",
                    sec.name
                );
            }
        }
        assert_eq!(eq2_section_for(Model::Mk2), 1);
        assert_eq!(eq2_section_for(Model::Gen3), 3);
        assert!(!is_eq2_section_for(Model::Gen3, 1));
    }
}
