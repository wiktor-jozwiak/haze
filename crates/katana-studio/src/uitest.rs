//! Headless interaction test: the real window component and `App` on an offscreen platform with a
//! temporary library. Drives the same callbacks the widgets fire (no pixels involved) and checks
//! what the UI shows and what lands on disk.

use crate::snapshot::Offscreen;
use crate::MainWindow;
use katana_core::Library;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, Model, PhysicalSize};

fn names(ui: &MainWindow) -> Vec<String> {
    ui.get_tones().iter().map(|t| t.name.to_string()).collect()
}

fn pedal(ui: &MainWindow, title: &str) -> i32 {
    ui.get_pedals()
        .iter()
        .position(|p| p.title.eq_ignore_ascii_case(title))
        .expect(title) as i32
}

fn item(kind: i32, index: i32) -> crate::DragItem {
    crate::DragItem {
        kind,
        index,
        section: 0,
        model: 0,
    }
}

/// Height of the bar at the foot of PC mode.
const TRANSPORT: f32 = 48.0;

/// Place of the strip in a window: left edge, length of a unit, height of the cable. The layout
/// of ui/pc-strip.slint, for one amp.
fn strip(ui: &MainWindow, width: f32) -> (f32, f32, f32) {
    let idle = match ui.get_chain_idle().row_count() {
        0 => 0.0,
        _ if width < 1500.0 => 74.0,
        _ => 96.0,
    };
    let room = width - 100.0 - 56.0 - idle - 12.0;
    let u = (room / ui.get_chain_units()).clamp(41.0, 112.0);
    let left = 100.0 + ((room - ui.get_chain_units() * u) / 2.0).max(0.0);
    // over the transport bar at the bottom of the window, 132 or 104 px high
    let height = ui.window().size().height as f32 / ui.window().scale_factor() - TRANSPORT;
    (left, u, height - if u >= 78.0 { 66.0 } else { 52.0 })
}

/// What stands on the strip, from IN to OUT, without the "+" keys.
fn chain(ui: &MainWindow) -> Vec<(i32, i32, i32, String)> {
    ui.get_chain_slots()
        .iter()
        .filter(|s| s.kind < 6)
        .map(|s| {
            let name = format!("{} {}", s.title, s.detail);
            (
                s.kind,
                if s.kind == 1 { 0 } else { s.index },
                s.section,
                name,
            )
        })
        .collect()
}

/// Drag and drop on the strip of PC mode as a hand does it, in a window of this size. No frame is
/// drawn and no time passes between the pointer events unless a step says so. Leaves the preset
/// as it was.
fn drag_and_drop(ui: &MainWindow, window: &MinimalSoftwareWindow, width: f32, height: f32) {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    window.set_size(PhysicalSize::new(width as u32, height as u32));
    let frame = || {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|_| {});
    };
    let at = slint::LogicalPosition::new;
    let press = |p: (f32, f32), button| {
        let position = at(p.0, p.1);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
    };
    let release = |p: (f32, f32), button| {
        let position = at(p.0, p.1);
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let left = PointerEventButton::Left;
    let click = |p| {
        frame();
        press(p, left);
        release(p, left);
        frame();
    };
    let go = |from: (f32, f32), to: (f32, f32), steps: i32, draw: bool| {
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let position = at(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            window.dispatch_event(WindowEvent::PointerMoved { position });
            if draw {
                frame();
            }
        }
    };
    let drag = |from: (f32, f32), to: (f32, f32), steps: i32, draw: bool| {
        frame();
        press(from, left);
        go(from, to, steps, draw);
        release(to, left);
        frame();
    };
    let key = |k: Key| {
        let text: slint::SharedString = k.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        frame();
    };
    let slots = || -> Vec<crate::ChainSlot> {
        let all = ui.get_chain_slots();
        all.iter().filter(|s| s.kind < 6).collect()
    };
    // upper part of a slot, away from its switch
    let place = |i: usize| {
        let (l, u, y) = strip(ui, width);
        let s = &slots()[i];
        (l + (s.x + s.w / 2.0) * u, y - 12.0)
    };
    // just inside the left edge of slot `i`: the gap in front of it
    let before = |i: usize| {
        let (l, u, y) = strip(ui, width);
        (l + (slots()[i].x + 0.06) * u, y)
    };
    let find = |kind: i32| slots().iter().position(|s| s.kind == kind).unwrap();
    frame();
    let undone = |before: &Vec<_>, what: &str| {
        assert!(ui.get_can_undo(), "{what}");
        ui.invoke_undo();
        frame();
        assert_eq!(&chain(ui), before, "{what}: one undo step");
    };
    ui.invoke_rack_action("add".into(), 0, 1);
    ui.invoke_rack_action("add".into(), 0, 0);
    let start = chain(ui);

    // every effect goes in front of the first one and between the amp and its cabinet
    for i in 0..start.len() {
        let s = slots()[i].clone();
        assert!(s.movable, "{}", s.title);
        assert!(s.locked.is_empty(), "{}", s.title);
        if s.kind >= 2 {
            continue; // the amp and the cabinet have their own steps below
        }
        for (steps, draw) in [(8, true), (3, false)] {
            let cab = find(3);
            let from = place(i);
            drag(from, before(cab), steps, draw);
            let now = chain(ui);
            let amp = now.iter().position(|c| c.0 == 2).unwrap();
            assert_eq!(now[amp + 1], start[i], "{} into the loop", s.title);
            assert_eq!(now[amp + 2].0, 3);
            assert_eq!(now.len(), start.len());
            undone(&start, &s.title);
            if i > 0 {
                drag(place(i), before(0), steps, draw);
                let mut want = start.clone();
                let moved = want.remove(i);
                want.insert(0, moved);
                assert_eq!(chain(ui), want, "{} first", s.title);
                ui.invoke_undo();
                ui.invoke_redo();
                assert_eq!(chain(ui), want, "redo");
                undone(&start, &s.title);
            }
        }
    }

    // the amp and the cabinet move along the cable, everything else keeps its order
    let kinds = |c: &[(i32, i32, i32, String)]| c.iter().map(|x| x.0).collect::<Vec<_>>();
    let effects = |c: &[(i32, i32, i32, String)]| {
        let of = c.iter().filter(|x| x.0 < 2);
        of.cloned().collect::<Vec<_>>()
    };
    let (amp, cab) = (find(2), find(3));
    assert_eq!(cab, amp + 1);
    for draw in [true, false] {
        // the amp to the very front, then behind the first pedal
        drag(place(amp), before(0), 8, draw);
        let now = chain(ui);
        assert_eq!(kinds(&now)[0], 2, "{:?}", kinds(&now));
        assert_eq!(effects(&now), effects(&start));
        assert_eq!(find(3), cab, "the cabinet stayed");
        ui.invoke_undo();
        ui.invoke_redo();
        assert_eq!(chain(ui), now, "redo");
        undone(&start, "amp first");
        // the cabinet to the very end: the effects behind it sit between amp and cabinet
        drag(place(cab), before(slots().len() - 1), 8, draw);
        drag(place(find(3)), (width - 70.0, place(0).1 + 12.0), 8, draw);
        let now = chain(ui);
        assert_eq!(*kinds(&now).last().unwrap(), 3, "{:?}", kinds(&now));
        assert_eq!(effects(&now), effects(&start));
        assert_eq!(find(2), amp, "the amp stayed");
        while chain(ui) != start {
            assert!(ui.get_can_undo());
            ui.invoke_undo();
            frame();
        }
    }
    // neither passes the other, and neither leaves the chain
    drag(place(amp), (width - 70.0, place(0).1), 6, false);
    let now = chain(ui);
    assert!(kinds(&now).iter().position(|k| *k == 2) < kinds(&now).iter().position(|k| *k == 3));
    if now != start {
        undone(&start, "amp up to the cabinet");
    }
    for i in [amp, cab] {
        drag(place(i), (width * 0.3, height * 0.5), 6, false);
        assert_eq!(chain(ui), start, "stays on the chain");
    }
    // Alt and the arrows move it one effect at a time
    click(place(amp));
    let alt = |k: Key| {
        window.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Alt.into(),
        });
        key(k);
        window.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Alt.into(),
        });
        frame();
    };
    alt(Key::LeftArrow);
    assert_eq!(find(2), amp - 1);
    undone(&start, "Alt left");

    // a press that shakes a little is a click; Esc puts back what is in the hand
    let last = start.len() - 1;
    drag(
        place(last),
        (place(last).0 + 3.0, place(last).1 + 2.0),
        2,
        false,
    );
    assert_eq!((chain(ui), ui.get_stage_kind()), (start.clone(), 1));
    press(place(last), left);
    go(place(last), before(0), 4, true);
    key(Key::Escape);
    release(before(0), left);
    frame();
    assert_eq!(chain(ui), start, "Esc cancels the drag");

    // pulled off the strip onto the stage: gone, whatever it is
    let off = (width * 0.3, height * 0.5);
    for i in [last, 0] {
        let gone = start[i].clone();
        drag(place(i), off, 6, false);
        let now = chain(ui);
        assert_eq!(now.len(), start.len() - 1, "{} off the chain", gone.3);
        undone(&start, "off the chain");
    }

    // Delete, double click, the menu of the right button
    click(place(last));
    key(Key::Delete);
    assert_eq!(chain(ui).len(), start.len() - 1);
    undone(&start, "Delete");
    let was = slots()[last].on;
    std::thread::sleep(std::time::Duration::from_millis(600)); // not a double click yet
    let p = place(last);
    for _ in 0..2 {
        press(p, left);
        release(p, left);
    }
    frame();
    assert_eq!(slots()[last].on, !was, "double click bypasses");
    ui.invoke_undo();
    assert_eq!(slots()[last].on, was);
    let p = place(last);
    press(p, PointerEventButton::Right);
    release(p, PointerEventButton::Right);
    frame();
    // upwards from the pointer, 222 px: title 24, six rows of 30 with 1 between them, 6 around;
    // the third row duplicates
    let x = p.0.min(width - 254.0) + 60.0;
    click((x, p.1 - 222.0 + 6.0 + 25.0 + 2.0 * 31.0 + 15.0));
    assert_eq!(chain(ui).len(), start.len() + 1, "duplicate from the menu");
    undone(&start, "duplicate");

    // a second copy of a KATANA block: its own settings, its own place, nothing for the amp
    let one = slots().iter().position(|s| s.katana).unwrap();
    let name = slots()[one].title.to_string();
    let settings = || -> Vec<f32> {
        let p = crate::app::dsp_params();
        (0..haze_dsp::params::COUNT).map(|i| p.get_i(i)).collect()
    };
    let values = || -> Vec<i32> { ui.get_insp_params().iter().map(|p| p.value).collect() };
    click(place(one));
    let original = values();
    assert!(!original.is_empty());
    let engine = settings();
    let p = place(one);
    press(p, PointerEventButton::Right);
    release(p, PointerEventButton::Right);
    frame();
    let x = p.0.min(width - 254.0) + 60.0;
    click((x, p.1 - 222.0 + 6.0 + 25.0 + 2.0 * 31.0 + 15.0));
    let two = chain(ui);
    assert_eq!(
        two.len(),
        start.len() + 1,
        "{name}: duplicated from the menu"
    );
    let copy = one + 1;
    assert_eq!(slots()[copy].title, format!("{name} 2"));
    assert_eq!(slots()[copy].section, 2);
    assert_eq!(ui.get_chain_sel(), copy as i32, "the copy is on the stage");
    assert!(ui.get_insp_title().ends_with(" 2"));
    assert_eq!(values(), original, "made with the settings of the original");
    let row = ui.get_insp_params().row_data(0).unwrap();
    let next = if original[0] == row.max {
        row.min
    } else {
        row.max
    };
    ui.invoke_insp_param(0, next);
    frame();
    assert_eq!(values()[0], next);
    assert_eq!(settings(), engine, "the preset's own block is untouched");
    click(place(one));
    assert_eq!(values(), original);
    click(place(copy));
    assert_eq!(values()[0], next, "the copy kept its own");
    // its switch and its place
    let was = slots()[copy].on;
    ui.invoke_slot_toggled(0, slots()[copy].index, 2);
    assert_eq!((slots()[copy].on, slots()[one].on), (!was, was));
    ui.invoke_undo();
    let end = {
        let (l, u, y) = strip(ui, width);
        (l + (ui.get_chain_units() - 0.3) * u, y)
    };
    drag(place(copy), end, 8, true);
    let moved = chain(ui);
    assert_eq!(moved.last().unwrap().3, two[copy].3, "dragged behind all");
    ui.invoke_save();
    let row = ui
        .get_tones()
        .iter()
        .position(|t| t.name == ui.get_ed_name());
    ui.invoke_tone_clicked(0);
    ui.invoke_tone_clicked(row.unwrap() as i32);
    assert_eq!(chain(ui), moved, "the copy comes back from the disk");
    click(place(slots().len() - 1));
    assert_eq!(values()[0], next, "with its settings");
    // Delete takes the copy away, undo brings it back as it was
    key(Key::Delete);
    assert_eq!(chain(ui), start, "removed");
    ui.invoke_undo();
    frame();
    assert_eq!(chain(ui), moved);
    drag(
        place(slots().len() - 1),
        (width * 0.3, height * 0.5),
        6,
        false,
    );
    assert_eq!(chain(ui), start, "pulled off the chain");

    // from the gear browser into a gap, and onto a slot
    if !ui.get_show_gear() {
        ui.set_show_gear(true);
    }
    ui.set_gear_tab(0);
    ui.set_gear_group(0);
    frame();
    let tile = (width - 92.0, 440.0); // Klon, the second one
    for draw in [true, false] {
        drag(tile, before(find(2)), 5, draw);
        let now = chain(ui);
        let amp = now.iter().position(|c| c.0 == 2).unwrap();
        assert_eq!(now.len(), start.len() + 1);
        assert!(now[amp - 1].3.contains("Klon"), "{:?}", now[amp - 1]);
        undone(&start, "from the browser");
        // the strip makes room once the piece is in the hand; aim after that
        frame();
        press(tile, left);
        go(tile, off, 5, draw);
        let onto = place(last);
        go(off, onto, 5, draw);
        release(onto, left);
        frame();
        let now = chain(ui);
        assert_eq!(now.len(), start.len(), "replaced");
        assert!(now[last].3.contains("Klon"), "{:?}", now[last]);
        undone(&start, "replaced from the browser");
    }
    drag(tile, off, 5, false);
    assert_eq!(chain(ui), start, "dropped beside the chain");

    // the line splits into two paths: dragged from the gear browser, filled, mixed, moved
    let forks = || -> Vec<(i32, i32, f32)> {
        let all = ui.get_chain_slots();
        all.iter()
            .filter(|s| s.kind < 6 || s.kind >= 8)
            .map(|s| (s.kind, s.row, s.x))
            .collect()
    };
    let kinds_now = || forks().iter().map(|s| s.0).collect::<Vec<_>>();
    // the "Split" key of the gear browser
    let split_key = (width - 109.0, 297.0);
    for draw in [true, false] {
        drag(split_key, before(find(2)), 5, draw);
        let k = kinds_now();
        let at = |kind| k.iter().position(|x| *x == kind).unwrap();
        assert!(at(8) < at(9) && at(9) < at(2), "{k:?}");
        undone(&start, "split from the browser");
    }
    frame();
    let end = {
        let (l, u, y) = strip(ui, width);
        (l + (ui.get_chain_units() - 0.3) * u, y)
    };
    drag(split_key, end, 8, true);
    let k = kinds_now();
    assert_eq!(k[k.len() - 2..], [8, 9], "behind everything: {k:?}");
    assert_eq!(chain(ui), start, "the line forks, nothing else moves");
    // two rows now: the cable is in the middle of a higher strip
    let mid = height - TRANSPORT - 89.0;
    let spot = |kind: i32, nth: usize| {
        let (l, u, _) = strip(ui, width);
        let all = ui.get_chain_slots();
        let s = all.iter().filter(|s| s.kind == kind).nth(nth).unwrap();
        let y = mid + [0.0, -43.0, 43.0][s.row as usize];
        (l + (s.x + s.w / 2.0) * u, y - 10.0)
    };
    let into = |row: i32| {
        let (l, u, _) = strip(ui, width);
        let all = ui.get_chain_slots();
        let fork = all.iter().find(|s| s.kind == 8).unwrap();
        let y = mid + [0.0, -43.0, 43.0][row as usize];
        (l + (fork.x + fork.w + 0.4 + 0.55) * u, y)
    };
    let row_of = |title: &str| {
        let all = ui.get_chain_slots();
        all.iter()
            .find(|s| s.kind == 1 && s.title == title)
            .map(|s| s.row)
    };
    let titles: Vec<slint::SharedString> = {
        let all = ui.get_chain_slots();
        let racks = all.iter().filter(|s| s.kind == 1);
        racks.map(|s| s.title.clone()).collect()
    };
    for (i, title) in titles.iter().enumerate() {
        let all = ui.get_chain_slots();
        let nth = all
            .iter()
            .filter(|s| s.kind == 1)
            .position(|s| &s.title == title);
        // the strip closes up behind a piece that is picked up: aim after that
        let from = spot(1, nth.unwrap());
        frame();
        press(from, left);
        let first = into(i as i32 + 1);
        go(from, first, 5, i == 0);
        // the gap has moved on: follow the fork
        let to = into(i as i32 + 1);
        go(first, to, 3, i == 0);
        release(to, left);
        frame();
        assert_eq!(row_of(title), Some(i as i32 + 1), "{title} on its path");
    }
    // its mixer
    click(spot(9, 0));
    assert_eq!(ui.get_stage_kind(), 9);
    assert!(ui.get_split().on && !ui.get_split().before);
    ui.invoke_split_action("a-pan".into(), -100);
    ui.invoke_split_action("b-level".into(), -12);
    ui.invoke_split_action("b-level".into(), -18);
    assert_eq!(ui.get_split().b_level.value, -18);
    ui.invoke_undo();
    frame();
    assert_eq!(ui.get_split().b_level.value, -6, "one sweep, one undo step");
    ui.invoke_redo();
    // the fork itself moves, and leaves by drag, key and button
    let order = |f: &[(i32, i32, f32)]| f.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>();
    let before_move = order(&forks());
    drag(spot(8, 0), (before(0).0, mid), 8, true);
    let k = kinds_now();
    assert_eq!(k[0], 8, "the fork at the very front: {k:?}");
    assert!(ui.get_split().before);
    ui.invoke_undo();
    frame();
    assert_eq!(order(&forks()), before_move);
    let serial = |k: Vec<i32>| {
        assert!(!k.contains(&8) && !k.contains(&9), "{k:?}");
        assert!(forks().iter().all(|s| s.1 == 0), "one line again");
        assert_eq!(chain(ui).len(), start.len(), "nothing got lost");
    };
    drag(spot(8, 0), (width * 0.3, height * 0.5), 6, false);
    serial(kinds_now());
    ui.invoke_undo();
    frame();
    assert_eq!(order(&forks()), before_move);
    click(spot(8, 0));
    key(Key::Delete);
    serial(kinds_now());
    ui.invoke_undo();
    frame();
    ui.invoke_split_action("remove".into(), 0);
    serial(kinds_now());
    ui.invoke_undo();
    frame();
    let forked = forks();
    assert!(ui.get_split().on);
    ui.invoke_save();
    let row = ui
        .get_tones()
        .iter()
        .position(|t| t.name == ui.get_ed_name());
    ui.invoke_tone_clicked(0);
    ui.invoke_tone_clicked(row.unwrap() as i32);
    frame();
    assert_eq!(forks(), forked, "the split comes back from the disk");
    assert_eq!(ui.get_split().a_pan.value, -100);
    assert_eq!(ui.get_split().b_level.value, -18);
    // a new history after the reload: put the preset back by hand
    ui.invoke_split_action("remove".into(), 0);
    ui.invoke_rack_action("remove".into(), 0, 0);
    ui.invoke_rack_action("remove".into(), 0, 0);
    ui.invoke_rack_action("add".into(), 0, 1);
    ui.invoke_rack_action("add".into(), 0, 0);
    assert_eq!(chain(ui), start);

    // an order of its own is saved with the preset
    drag(place(0), before(find(3)), 5, false);
    let own = chain(ui);
    ui.invoke_save();
    let row = ui
        .get_tones()
        .iter()
        .position(|t| t.name == ui.get_ed_name());
    let row = row.unwrap() as i32;
    ui.invoke_tone_clicked(0);
    ui.invoke_tone_clicked(row);
    assert_eq!(chain(ui), own, "the order comes back from the disk");
    drag(place(find(2) + 1), before(0), 5, false);
    assert_eq!(chain(ui), start);
    ui.invoke_rack_action("remove".into(), 0, 0);
    ui.invoke_rack_action("remove".into(), 0, 0);
    ui.invoke_save();
}

/// The second amp on the strip and the splits, by hand: amp B and its cabinet move, effects go
/// on branch B, up to three splits stand wherever the line allows. Leaves the preset as it was.
fn branches_and_splits(ui: &MainWindow, window: &MinimalSoftwareWindow, width: f32, height: f32) {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    window.set_size(PhysicalSize::new(width as u32, height as u32));
    let frame = || {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|_| {});
    };
    let at = slint::LogicalPosition::new;
    let left = PointerEventButton::Left;
    let press = |p: (f32, f32)| {
        let position = at(p.0, p.1);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: left,
        });
    };
    let release = |p: (f32, f32)| {
        window.dispatch_event(WindowEvent::PointerReleased {
            position: at(p.0, p.1),
            button: left,
        });
    };
    let click = |p| {
        frame();
        press(p);
        release(p);
        frame();
    };
    let drag = |from: (f32, f32), to: (f32, f32)| {
        frame();
        press(from);
        for i in 1..=6 {
            let t = i as f32 / 6.0;
            let position = at(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            window.dispatch_event(WindowEvent::PointerMoved { position });
            frame();
        }
        release(to);
        frame();
    };
    let key = |k: Key| {
        let text: slint::SharedString = k.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        frame();
    };
    let alt = |k: Key| {
        window.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Alt.into(),
        });
        key(k);
        window.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Alt.into(),
        });
        frame();
    };
    let all = || -> Vec<crate::ChainSlot> {
        let slots = ui.get_chain_slots();
        slots.iter().filter(|s| s.kind < 6 || s.kind >= 8).collect()
    };
    // (kind, row) in the order of the strip
    let shape = || -> Vec<(i32, i32)> { all().iter().map(|s| (s.kind, s.row)).collect() };
    let row_kinds = |row: i32| -> Vec<i32> {
        let on = all().into_iter().filter(|s| s.row == row);
        on.map(|s| s.kind).collect()
    };
    let one = |kind: i32| all().into_iter().find(|s| s.kind == kind).unwrap();
    // the height of a row: ui/pc-strip.slint
    let row_y = |row: i32| {
        let deep = ui.get_chain_deep();
        let mid = height - TRANSPORT - if deep { 124.0 } else { 89.0 };
        let off = if deep { 60.0 } else { 43.0 };
        mid + match row {
            0 => 0.0,
            1 => -off,
            2 => off,
            3 => -off - 30.0,
            4 => -off + 30.0,
            5 => off - 30.0,
            _ => off + 30.0,
        }
    };
    let x = |units: f32| {
        let (l, u, _) = strip(ui, width);
        l + units * u
    };
    // upper part of a piece, away from its switch
    let place = |s: &crate::ChainSlot| (x(s.x + s.w / 2.0), row_y(s.row) - 10.0);
    // just inside its left edge: the gap in front of it
    let before = |s: &crate::ChainSlot| (x(s.x + 0.06), row_y(s.row));
    let back_to = |want: &[(i32, i32)], what: &str| {
        for _ in 0..12 {
            if shape() == want {
                return;
            }
            assert!(ui.get_can_undo(), "{what}");
            ui.invoke_undo();
            frame();
        }
        assert_eq!(shape(), want, "{what}");
    };
    // pick a piece up and put it down where `to` points once the strip has closed up
    let carry = |from: (f32, f32), to: &dyn Fn() -> (f32, f32)| {
        frame();
        press(from);
        let mut last = (from.0 + 12.0, from.1);
        for _ in 0..3 {
            window.dispatch_event(WindowEvent::PointerMoved {
                position: at(last.0, last.1),
            });
            frame();
            last = to();
        }
        window.dispatch_event(WindowEvent::PointerMoved {
            position: at(last.0, last.1),
        });
        frame();
        release(last);
        frame();
    };
    let reload = |what: &str| {
        let want = shape();
        ui.invoke_save();
        let name = ui.get_ed_name();
        let row = ui.get_tones().iter().position(|t| t.name == name);
        ui.invoke_tone_clicked(0);
        ui.invoke_tone_clicked(row.unwrap() as i32);
        frame();
        assert_eq!(shape(), want, "{what} comes back from the disk");
    };

    let start = chain(ui);
    ui.invoke_rack_action("add".into(), 0, 1);
    ui.invoke_rack_action("add".into(), 0, 0);
    ui.invoke_dual_action("add".into(), 0);
    frame();
    assert_eq!(row_kinds(2), [4, 5]);

    // cabinet B has mics of its own: keys, and the hand on the stage
    let cab = |op: &str, v| {
        ui.invoke_cab_action(op.into(), v);
        frame();
    };
    let a_cab = ui.get_cab_mix().a_pos.value;
    click(place(&one(5)));
    cab("2:add", 0);
    cab("2:b-pos", 80);
    cab("2:a-dist", 30);
    let m = ui.get_cab_b_mix();
    assert!(m.on && m.b_pos.value == 80 && m.a_dist.value == 30);
    assert!(!ui.get_cab_mix().on && ui.get_cab_mix().a_pos.value == a_cab);
    reload("cabinet B's mics");
    let m = ui.get_cab_b_mix();
    assert!(m.on && m.b_pos.value == 80 && m.a_dist.value == 30);
    if width == 1600.0 {
        let shown = ui.get_show_gear();
        ui.set_show_gear(true);
        click(place(&one(5)));
        let was = ui.get_cab_b_mix().a_pos.value;
        // the ring of mic A in front of the speaker: where it stands follows from the size of the
        // stage, so the hand feels its way
        let mut now = was;
        for (x, y) in (300..540)
            .step_by(20)
            .flat_map(|y| (340..700).step_by(20).map(move |x| (x as f32, y as f32)))
        {
            drag((x, y), (x + 40.0, y - 20.0));
            now = ui.get_cab_b_mix().a_pos.value;
            if now != was {
                break;
            }
        }
        assert!(now != was, "mic A of cabinet B dragged: {was} {now}");
        assert_eq!(ui.get_cab_mix().a_pos.value, a_cab, "cabinet A's stays");
        ui.invoke_undo();
        frame();
        assert_eq!(ui.get_cab_b_mix().a_pos.value, was, "one undo step");
        ui.set_show_gear(shown);
        frame();
    }
    cab("2:a-dist", 5);
    cab("2:remove", 0);
    assert!(!ui.get_cab_b_mix().on);
    let dual = shape();

    // every effect of the line goes onto branch B
    let effects: Vec<usize> = (0..dual.len()).filter(|i| dual[*i].0 < 2).collect();
    for i in effects {
        let piece = all()[i].clone();
        carry(place(&piece), &|| before(&one(4)));
        assert_eq!(row_kinds(2), [piece.kind, 4, 5], "{}", piece.title);
        back_to(&dual, &piece.title);
    }

    // amp B and its cabinet move among the effects of their branch
    let first = all()[0].title.clone();
    carry(place(&all()[0]), &|| before(&one(4)));
    let ahead = row_kinds(2);
    assert_eq!(ahead.len(), 3, "{ahead:?}");
    let k = ahead[0];
    drag(
        place(&one(4)),
        before(&all().into_iter().find(|s| s.row == 2).unwrap()),
    );
    assert_eq!(row_kinds(2), [4, k, 5], "amp B first");
    reload("the place of amp B");
    let amp_first = shape();
    drag(
        place(&one(5)),
        before(
            &all()
                .into_iter()
                .rfind(|s| s.row == 2 && s.kind == k)
                .unwrap(),
        ),
    );
    assert_eq!(row_kinds(2), [4, 5, k], "the cabinet ahead of the effect");
    back_to(&amp_first, "cabinet B");
    click(place(&one(5)));
    assert_eq!(ui.get_stage_kind(), 5);
    alt(Key::LeftArrow);
    assert_eq!(row_kinds(2), [4, 5, k], "Alt left");
    alt(Key::RightArrow);
    assert_eq!(row_kinds(2), [4, k, 5], "Alt right");
    click(place(&one(4)));
    alt(Key::RightArrow);
    assert_eq!(row_kinds(2), [k, 4, 5]);
    alt(Key::LeftArrow);
    assert_eq!(shape(), amp_first);
    // the cabinet stays, amp B can go and come back
    let off = (width * 0.3, height * 0.5);
    drag(place(&one(5)), off);
    assert_eq!(shape(), amp_first, "a cabinet cannot be pulled off");
    drag(place(&one(4)), off);
    assert!(!ui.get_dual().on, "amp B pulled off");
    ui.invoke_undo();
    frame();
    assert_eq!(shape(), amp_first);

    // three splits and no more
    for n in 1..=4 {
        ui.invoke_chain_place(item(15, 0), item(0, 0), 2);
        frame();
        let forks = all().iter().filter(|s| s.kind == 8).count();
        assert_eq!(forks, n.min(3));
    }
    // the second one goes: by its key
    let second = all()
        .into_iter()
        .find(|s| s.kind == 8 && s.index == 1)
        .unwrap();
    click(place(&second));
    assert_eq!(ui.get_stage_kind(), 9);
    key(Key::Delete);
    assert_eq!(all().iter().filter(|s| s.kind == 8).count(), 2);
    ui.invoke_undo();
    frame();
    assert_eq!(all().iter().filter(|s| s.kind == 8).count(), 3);
    for _ in 0..2 {
        ui.invoke_split_action("remove".into(), 0);
        frame();
    }
    assert_eq!(all().iter().filter(|s| s.kind == 8).count(), 1);

    // between amp A and its cabinet, then between amp B and its cabinet
    for (cab, row) in [(3, 1), (5, 2)] {
        let fork = place(&one(8));
        let to = before(&one(cab));
        drag(fork, to);
        let kinds = row_kinds(row);
        let pos = |k| kinds.iter().position(|x| *x == k).unwrap();
        let amp = cab - 1;
        assert!(pos(amp) < pos(8) && pos(9) < pos(cab), "{row}: {kinds:?}");
        assert!(ui.get_chain_deep());
        assert!(ui.get_split().before, "mono there");
    }
    // a unit on each path of that split
    for (path, rack) in [(5, 0), (6, 1)] {
        let piece = all().into_iter().filter(|s| s.kind == 1).nth(rack).unwrap();
        carry(place(&piece), &|| {
            let fork = one(8);
            (x(fork.x + fork.w + 0.9), row_y(path))
        });
        assert_eq!(
            row_kinds(path),
            [1],
            "{} on row {path}: {:?}",
            piece.title,
            shape()
        );
    }
    click(place(&one(9)));
    assert_eq!(ui.get_stage_kind(), 9);
    ui.invoke_split_action("b-level".into(), -18);
    assert_eq!(ui.get_split().b_level.value, -18);
    reload("a split inside branch B");
    click(place(&one(9)));
    assert_eq!(ui.get_split().b_level.value, -18);

    // without the second amp the split moves onto the line
    ui.invoke_dual_action("remove".into(), 0);
    frame();
    assert!(!ui.get_chain_deep());
    let kinds = row_kinds(0);
    let pos = |k| kinds.iter().position(|x| *x == k).unwrap();
    assert!(pos(2) < pos(8) && pos(9) < pos(3), "{kinds:?}");

    ui.invoke_split_action("remove".into(), 0);
    ui.invoke_rack_action("remove".into(), 0, 0);
    ui.invoke_rack_action("remove".into(), 0, 0);
    frame();
    // the pedal that fed amp B goes back to the front
    let moved = all().into_iter().find(|s| s.title == first).unwrap();
    let front = all()[0].clone();
    carry(place(&moved), &|| before(&front));
    assert_eq!(chain(ui), start, "the preset as it was");
    ui.invoke_save();
}

/// Search, favourites and audition of the gear browser. Leaves the preset as it was.
fn gear_search_favourites_audition(ui: &MainWindow, root: &std::path::Path) {
    let settings = || -> Vec<f32> {
        let p = crate::app::dsp_params();
        (0..haze_dsp::params::COUNT).map(|i| p.get_i(i)).collect()
    };
    ui.set_show_gear(true);
    ui.set_gear_tab(0);
    ui.invoke_rack_action("browse".into(), 0, 0);
    ui.invoke_gear_search("muff".into(), false);
    let found: Vec<_> = ui.get_gear_found().iter().collect();
    assert!(!found.is_empty());
    assert!(found.iter().all(|m| m.name.to_lowercase().contains("muff")));
    let rack = found.iter().find(|m| m.tag == "RACK").unwrap().clone();
    let katana = found.iter().find(|m| m.tag == "KATANA").unwrap().clone();

    ui.invoke_gear_favourite(rack.item.clone());
    let conf = std::fs::read_to_string(root.join("ui.conf")).unwrap();
    assert!(conf.lines().any(|l| l == format!("fav=rack:{}", rack.name)));
    ui.invoke_gear_search("".into(), true);
    assert_eq!(ui.get_gear_found().row_count(), 1);
    ui.invoke_gear_favourite(rack.item.clone());
    assert_eq!(ui.get_gear_found().row_count(), 0);
    assert!(!std::fs::read_to_string(root.join("ui.conf"))
        .unwrap()
        .contains("fav="));
    ui.invoke_gear_search("".into(), false);

    let was = settings();
    let state = |ui: &MainWindow| {
        (
            ui.get_ed_dirty(),
            ui.get_can_undo(),
            ui.get_can_redo(),
            ui.get_rack_rows().row_count(),
            chain(ui),
        )
    };
    let before = state(ui);
    for m in [&rack, &katana] {
        ui.invoke_gear_audition(m.item.clone(), 0);
        assert_eq!(ui.get_gear_heard().kind, m.item.kind);
        assert_eq!(state(ui), before, "an audition leaves the preset alone");
        ui.invoke_gear_audition_stop();
        assert_eq!(ui.get_gear_heard().kind, -1);
        assert_eq!(settings(), was, "restored exactly");
    }
    ui.invoke_gear_audition(katana.item.clone(), 0);
    assert_ne!(settings(), was, "the block is heard");
    // the second press of the ear ends it, so does closing the browser
    ui.invoke_gear_audition(katana.item.clone(), 0);
    assert_eq!(settings(), was);
    // a modelled amp
    let amp = crate::DragItem {
        kind: 12,
        index: 7,
        section: 0,
        model: 0,
    };
    ui.invoke_gear_audition(amp, 0);
    assert_ne!(settings(), was);
    assert_eq!(state(ui), before);
    ui.invoke_gear_audition_stop();
    assert_eq!(settings(), was);
    // an edit ends it
    ui.invoke_gear_audition(katana.item.clone(), 0);
    ui.invoke_rack_action("add-post".into(), 4, 1);
    assert_eq!(ui.get_gear_heard().kind, -1);
    ui.invoke_undo();
    assert_eq!(settings(), was);
    ui.set_show_gear(false);
}

#[test]
fn ui_flows() {
    std::env::set_var("KATANA_NO_DEVICE", "1");
    let root = std::env::temp_dir().join(format!("haze-uitest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib = Library::open(&root).unwrap();
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    window.set_size(slint::PhysicalSize::new(1600, 1000));
    let ui = MainWindow::new().unwrap();
    crate::app::App::install(&ui, lib);
    assert!(!ui.get_has_selection(), "empty library: nothing loaded");
    let (m, a) = if cfg!(target_os = "macos") {
        ("Cmd", "Option")
    } else {
        ("Ctrl", "Alt")
    };
    assert_eq!(ui.get_mod_key(), m);
    assert_eq!(ui.get_alt_key(), a);

    // ---- starter rigs land in the library and load on the rig
    ui.invoke_page_picked(3);
    for i in 0..3 {
        ui.invoke_template_use(i);
    }
    assert_eq!(ui.get_page(), 0);
    assert!(ui.get_has_selection());
    assert_eq!(ui.get_ed_name(), "Classic Rock");
    ui.invoke_template_use(2);
    assert_eq!(
        Library::open(&root).unwrap().tones.len(),
        3,
        "using a rig twice does not duplicate it"
    );

    // ---- Appearance applies immediately and persists with the library.
    let booster = pedal(&ui, "Booster") as usize;
    let finish = || ui.get_pedals().row_data(booster).unwrap().finish;
    assert_eq!(finish(), crate::PedalFinish::Standard);
    ui.invoke_gear_pedals_picked(true);
    assert_eq!(finish(), crate::PedalFinish::Screamer);
    let prefs = std::fs::read_to_string(root.join("ui.conf")).unwrap();
    assert!(prefs.lines().any(|line| line == "pedals=gear"));
    ui.invoke_gear_pedals_picked(false);
    assert_eq!(finish(), crate::PedalFinish::Standard);

    slint::platform::update_timers_and_animations();
    for scale in [125, 150, 100] {
        ui.invoke_ui_scale_picked(scale);
        assert_eq!(ui.get_ui_scale(), scale);
        assert_eq!(ui.window().scale_factor(), scale as f32 / 100.0);
        assert_eq!(ui.window().size(), PhysicalSize::new(1600, 1000));
    }
    let prefs = std::fs::read_to_string(root.join("ui.conf")).unwrap();
    assert!(prefs.lines().any(|line| line == "scale=100"));

    // ---- library: name sort, prev/next wraps
    ui.invoke_page_picked(1);
    ui.invoke_sort_picked(0);
    assert_eq!(names(&ui), ["Blues Breaker", "Classic Rock", "Glass Clean"]);
    ui.invoke_tone_clicked(2);
    ui.invoke_tone_step(1);
    assert_eq!(
        ui.get_ed_name(),
        "Blues Breaker",
        "next after the last wraps to the first"
    );
    ui.invoke_tone_step(-1);
    assert_eq!(ui.get_ed_name(), "Glass Clean");

    // PC EQ placement uses the same patch, history and library as a pedal drag.
    let hw = ui.get_hw_mode();
    let post = ui.get_eq_post();
    ui.invoke_mode_picked(true);
    ui.invoke_eq_position(!post);
    assert!(!ui.get_ed_dirty());
    ui.invoke_mode_picked(false);
    ui.invoke_eq_position(!post);
    assert_eq!(ui.get_eq_post(), !post);
    assert!(ui.get_ed_dirty());
    ui.invoke_undo();
    assert_eq!(ui.get_eq_post(), post);
    ui.invoke_redo();
    assert_eq!(ui.get_eq_post(), !post);
    ui.invoke_save();
    ui.invoke_tone_clicked(0);
    ui.invoke_tone_clicked(2);
    assert_eq!(ui.get_eq_post(), !post);
    ui.invoke_eq_position(post);
    ui.invoke_save();
    // Independent instances, persistent order, local undo and disk round trip.
    ui.invoke_page_picked(0);
    let rack = |op: &str, i, v| ui.invoke_rack_action(op.into(), i, v);
    let delay = |i| ui.get_rack_rows().row_data(i).unwrap();
    let time = |i| delay(i).a.value;
    rack("add", 0, 0);
    rack("copy", 0, 0);
    rack("a", 1, 640);
    rack("model", 1, 1);
    let shift = |op: &str, index| ui.invoke_slot_action(op.into(), item(1, index));
    shift("earlier", 1);
    assert_eq!((time(0), time(1)), (640, 375));
    assert_eq!(delay(0).label, "Pan");
    rack("remove", 1, 0);
    rack("undo", 0, 0);
    assert_eq!(ui.get_rack_rows().row_count(), 2);
    assert!(ui.get_ed_dirty());
    ui.invoke_save();
    let disk = Library::open(&root).unwrap();
    let tone = disk.tones.iter().find(|t| t.name == "Glass Clean").unwrap();
    let doc = tone.studio.as_ref().unwrap();
    assert_eq!(doc["blocks"][0]["values"][0], 640);
    assert_ne!(doc["blocks"][0]["id"], doc["blocks"][1]["id"]);
    ui.invoke_tone_clicked(0);
    assert_eq!(ui.get_rack_rows().row_count(), 0);
    ui.invoke_tone_clicked(2);
    assert_eq!(time(0), 640);
    rack("add", 0, 3);
    rack("a", 2, -8);
    rack("add", 0, 5);
    // The strip of PC mode, driven by the pointer.
    use slint::platform::{PointerEventButton, WindowEvent};
    slint::ComponentHandle::show(&ui).unwrap();
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    let frame = || {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|_| {});
    };
    let button = PointerEventButton::Left;
    let at = slint::LogicalPosition::new;
    let click = |x: f32, y: f32| {
        frame();
        let position = at(x, y);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        frame();
    };
    // moves in steps like a hand does: the drag starts once it is past a few pixels
    let drag = |from: (f32, f32), to: (f32, f32)| {
        frame();
        let position = at(from.0, from.1);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        for i in 1..=8 {
            let t = i as f32 / 8.0;
            let position = at(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            window.dispatch_event(WindowEvent::PointerMoved { position });
            frame();
        }
        let position = at(to.0, to.1);
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        frame();
    };
    // centre of a slot
    let slot = |kind: i32, index: i32| {
        let (left, u, y) = strip(&ui, 1600.0);
        let s = ui.get_chain_slots();
        let s = s
            .iter()
            .find(|s| s.kind == kind && (kind > 1 || s.index == index))
            .unwrap();
        (left + (s.x + s.w / 2.0) * u, y)
    };
    let (x, y) = slot(1, 1);
    click(x - 10.0, y);
    assert_eq!((ui.get_stage_kind(), ui.get_stage_index()), (1, 1));
    click(slot(2, 0).0, y);
    assert_eq!(ui.get_stage_kind(), 2, "the amp");
    assert!(ui.get_insp_is_amp());
    click(slot(3, 0).0, y);
    assert_eq!(ui.get_stage_kind(), 3, "the cabinet");
    // the lamp side of a rack unit bypasses it and leaves the stage alone
    let (_, u, _) = strip(&ui, 1600.0);
    let lamp = if u >= 78.0 { 46.0 } else { 35.0 };
    assert!(delay(1).enabled);
    click(slot(1, 1).0 + lamp, y);
    assert!(!delay(1).enabled);
    assert_eq!(ui.get_stage_kind(), 3);
    click(slot(1, 1).0 + lamp, y);
    assert!(delay(1).enabled);
    // the footswitch of a preset block
    let reverb = pedal(&ui, "Reverb");
    let on = || ui.get_pedals().row_data(reverb as usize).unwrap().on;
    let was = on();
    let side = if ui.get_chain_units() * 78.0 < 1380.0 {
        46.0
    } else {
        35.0
    };
    click(slot(0, reverb).0 + side, y);
    assert_eq!(on(), !was);
    ui.invoke_undo();
    assert_eq!(on(), was);
    // the EQ crosses the amp
    let eq = pedal(&ui, "EQ");
    let post = ui.get_eq_post();
    drag(
        slot(0, eq),
        (slot(2, 0).0 + if post { -120.0 } else { 120.0 }, y),
    );
    assert_eq!(ui.get_eq_post(), !post);
    ui.invoke_undo();
    assert_eq!(ui.get_eq_post(), post);
    // a rack block goes in front of the amp in one undo step
    drag(slot(1, 1), (slot(2, 0).0 - 0.8 * strip(&ui, 1600.0).1, y));
    assert_eq!((time(0), delay(0).pre), (375, true));
    rack("undo", 0, 0);
    assert_eq!((time(1), delay(1).pre), (375, false));
    // the third block across both earlier effects
    let first = slot(1, 0);
    drag(slot(1, 2), (first.0 - 20.0, first.1));
    assert_eq!(delay(0).label, "3-band EQ");
    assert_eq!(time(0), -8);
    assert_eq!(delay(3).label, "Room");
    rack("undo", 0, 0);
    assert_eq!(time(0), 640);
    // A preset keeps a lost file's name until the user points at it again.
    let asset = |op: &str, path: &str| ui.invoke_asset_action(op.into(), 1, path.into());
    let cab = || ui.get_rack_assets().row_data(1).unwrap();
    let wav = root.join("elsewhere.wav");
    std::fs::write(&wav, b"RIFF").unwrap();
    asset("locate", &wav.to_string_lossy());
    assert!(cab().pinned && !cab().missing);
    ui.invoke_save();
    std::fs::remove_file(&wav).unwrap();
    ui.invoke_tone_clicked(0);
    assert!(!cab().pinned);
    ui.invoke_tone_clicked(2);
    assert!(cab().pinned && cab().missing);
    asset("locate", "/nonexistent.wav");
    assert!(cab().missing);
    asset("unpin", "");
    assert!(!cab().pinned && ui.get_ed_dirty());
    ui.invoke_revert();
    assert!(cab().pinned && !ui.get_ed_dirty());
    asset("unpin", "");
    ui.invoke_save();
    rack("remove", 3, 0);
    rack("remove", 2, 0);
    rack("remove", 0, 0);
    rack("remove", 0, 0);
    ui.invoke_save();
    // A second cabinet IR, saved with the preset and dropped by another one.
    let cab = |op: &str, v| ui.invoke_cab_action(op.into(), v);
    let irs = root.join("irs");
    std::fs::create_dir_all(&irs).unwrap();
    for name in ["one.wav", "two.wav"] {
        std::fs::write(irs.join(name), b"RIFF").unwrap();
    }
    cab("add", 0);
    cab("step", 1);
    cab("delay", 42);
    cab("s2-invert", 0);
    cab("solo", 2);
    let m = ui.get_cab_mix();
    assert!(m.on && m.s2.invert && !m.missing);
    assert_eq!(
        (m.name.as_str(), m.delay_text.as_str(), m.solo),
        ("two.wav", "0.42 ms", 2)
    );
    ui.invoke_save();
    ui.invoke_tone_clicked(0);
    assert!(!ui.get_cab_mix().on);
    std::fs::remove_file(irs.join("two.wav")).unwrap();
    ui.invoke_tone_clicked(2);
    let m = ui.get_cab_mix();
    assert!(m.on && m.missing && m.solo == 0 && m.delay.value == 42);
    cab("remove", 0);
    assert!(ui.get_ed_dirty());
    ui.invoke_revert();
    assert!(ui.get_cab_mix().on && !ui.get_ed_dirty());
    cab("remove", 0);
    ui.invoke_save();
    // Mic placement and room: no mic B needed, saved with the preset, one undo per sweep.
    cab("a-pos", 80);
    cab("a-dist", 200);
    cab("s3-level", -12);
    let m = ui.get_cab_mix();
    assert!(!m.on && m.a_pos.value == 80 && m.a_dist.value == 60 && m.s3.level == -12);
    ui.invoke_save();
    ui.invoke_tone_clicked(0);
    let m = ui.get_cab_mix();
    assert!(m.a_pos.value == 30 && m.a_dist.value == 5 && m.s3.level == -60);
    ui.invoke_tone_clicked(2);
    let m = ui.get_cab_mix();
    assert!(m.a_pos.value == 80 && m.s3.level == -12 && !ui.get_ed_dirty());
    cab("room-size", 90);
    rack("undo", 0, 0);
    assert_eq!(ui.get_cab_mix().room_size.value, 40);
    rack("redo", 0, 0);
    assert_eq!(ui.get_cab_mix().room_size.value, 90);
    // the bus and the DI are in the preset too, solo is not
    ui.invoke_save();
    cab("solo", 5);
    assert!(!ui.get_ed_dirty() && ui.get_cab_mix().solo == 5);
    cab("solo", 5);
    cab("s4-pan", -30);
    cab("s5-level", -6);
    cab("s1-mute", 0);
    let m = ui.get_cab_mix();
    assert!(m.s4.pan.value == -30 && m.s5.level == -6 && m.s1.mute);
    ui.invoke_revert();
    let m = ui.get_cab_mix();
    assert!(m.s4.pan.value == 0 && m.s5.level == -60 && !m.s1.mute);
    // parts of the cabinet, as the gear browser picks them
    let mics = ui.get_gear_mics();
    assert!(mics.row_count() > 4 && ui.get_gear_speakers().row_count() > 4);
    cab("a-mic", 3);
    cab("a-speaker", 2);
    cab("room-kind", 4);
    let m = ui.get_cab_mix();
    assert_eq!((m.a_mic_at, m.speaker_at, m.room_kind_at), (3, 2, 4));
    assert_eq!(m.a_mic, mics.row_data(3).unwrap().name);
    cab("b-mic", 1);
    assert!(ui.get_cab_mix().on && ui.get_cab_mix().b_mic_at == 1);
    cab("remove", 0);
    ui.invoke_revert();
    // sizes of the gear browser: a bass cabinet is no 4x
    ui.set_gear_tab(2);
    let shown = |size| {
        ui.set_gear_cab_size(size);
        ui.invoke_gear_search("".into(), false);
        ui.get_gear_cabs_shown().row_count()
    };
    let all = shown(0);
    assert_eq!((1..=5).map(shown).sum::<usize>(), all);
    assert!((1..=4).all(|i| shown(i) > 0));
    shown(0);
    ui.set_gear_tab(0);
    // the faders of the engine are for every preset
    ui.invoke_gain_set("in".into(), 6.0);
    ui.invoke_gain_set("out".into(), 0.3);
    ui.invoke_gain_done();
    assert_eq!((ui.get_in_gain(), ui.get_out_gain()), (6.0, 0.0));
    let conf = std::fs::read_to_string(root.join("ui.conf")).unwrap();
    assert!(conf.contains("in=6\n") && !ui.get_ed_dirty());
    ui.invoke_gain_set("in".into(), 0.0);
    cab("a-pos", 30);
    cab("a-dist", 5);
    assert!(ui.get_cab_mix().desk && ui.get_cab_mix().s3.level == -12);
    cab("desk-reset", 0);
    assert!(!ui.get_cab_mix().desk && ui.get_cab_mix().s3.level == -60);
    ui.invoke_save();
    // A second amp: saved with the preset, mute and solo are not.
    let dual = |op: &str, v| ui.invoke_dual_action(op.into(), v);
    dual("add", 0);
    dual("amp", -1);
    dual("b-pan", 100);
    dual("gain", 70);
    let saved = ui.get_dual();
    assert!(saved.on && saved.b_pan_text == "R 100" && saved.gain.value == 70);
    ui.invoke_save();
    dual("solo", 2);
    dual("mute", 0);
    assert!(!ui.get_ed_dirty());
    ui.invoke_tone_clicked(0);
    assert!(!ui.get_dual().on);
    ui.invoke_tone_clicked(2);
    let m = ui.get_dual();
    assert!(m.on && m.solo == 0 && !m.mute_a && m.amp == saved.amp);
    dual("remove", 0);
    ui.invoke_revert();
    assert!(ui.get_dual().on && !ui.get_ed_dirty());
    dual("remove", 0);
    ui.invoke_save();
    // Moving a block in front of the amp lists it first; a new drive starts there.
    rack("add", 0, 0);
    rack("add", 0, 3);
    rack("position", 1, 0);
    assert_eq!(delay(0).label, "3-band EQ");
    assert!(delay(0).pre && !delay(1).pre);
    // one place later is still in front of the amp
    rack("undo", 0, 0);
    rack("redo", 0, 0);
    assert_eq!(delay(0).label, "3-band EQ");
    rack("add", 0, 1);
    assert!(delay(1).pre && !delay(2).pre);
    ui.invoke_save();
    let disk = Library::open(&root).unwrap();
    let tone = disk.tones.iter().find(|t| t.name == "Glass Clean").unwrap();
    assert_eq!(tone.studio.as_ref().unwrap()["blocks"][0]["pre"], true);
    for _ in 0..3 {
        rack("remove", 0, 0);
    }
    ui.invoke_save();
    ui.invoke_page_picked(0);
    // Gear browser beside the stage, driven by the pointer.
    {
        frame();
        assert!(ui.get_show_gear(), "docked where the window has room");
        // the ear of the second tile: heard until the pointer leaves the tile
        let before = chain(&ui);
        click(1533.0, 399.0);
        assert_eq!(ui.get_gear_heard().kind, 10, "the ear auditions");
        assert!(!ui.get_ed_dirty());
        assert_eq!(chain(&ui), before);
        window.dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(300.0, 700.0),
        });
        frame();
        assert_eq!(ui.get_gear_heard().kind, -1, "leaving the tile ends it");
        // its star
        click(1559.0, 399.0);
        frame();
        assert!(
            ui.get_gear_effects()
                .row_data(0)
                .unwrap()
                .models
                .row_data(1)
                .unwrap()
                .fav
        );
        click(1559.0, 399.0);
        frame();
        // the search box keeps the chain's keys to itself
        click(1400.0, 221.0);
        for c in "muff".chars() {
            let text: slint::SharedString = c.to_string().into();
            window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            window.dispatch_event(WindowEvent::KeyReleased { text });
        }
        frame();
        assert_eq!(ui.get_gear_query(), "muff");
        assert!(ui.get_gear_found().row_count() > 0);
        let press = |k: slint::platform::Key| {
            let text: slint::SharedString = k.into();
            window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            window.dispatch_event(WindowEvent::KeyReleased { text });
            frame();
        };
        for k in [
            slint::platform::Key::Delete,
            slint::platform::Key::LeftArrow,
            slint::platform::Key::Delete,
        ] {
            press(k);
        }
        assert_eq!(chain(&ui), before);
        press(slint::platform::Key::Escape);
        assert!(ui.get_gear_query().is_empty() && ui.get_show_gear());
        frame();
        click(1508.0, 442.0); // second tile of the first group
        assert_eq!(delay(0).label, "Klon");
        assert!(delay(0).pre);
        assert_eq!(ui.get_stage_kind(), 1, "new gear goes to the stage");
        click(1558.0, 298.0); // Undo
        assert_eq!(ui.get_rack_rows().row_count(), 0, "one step");
        // "+" at the end of the strip: the same tile now lands behind the amp
        let plus = slot(7, 0);
        click(plus.0, plus.1);
        assert_eq!((ui.get_gear_tab(), ui.get_gear_position()), (0, 2));
        click(1508.0, 442.0);
        assert!(delay(0).label == "Klon" && !delay(0).pre);
        click(1558.0, 298.0);
        assert_eq!(ui.get_rack_rows().row_count(), 0);
        click(1436.0, 177.0); // Amps
        assert_eq!(ui.get_gear_tab(), 1);
        click(1508.0, 255.0); // for amp B
        assert_eq!(ui.get_gear_amp_target(), 1);
        click(1440.0, 632.0);
        assert!(ui.get_dual().on);
        assert_eq!(ui.get_dual().amp, "Pushed");
        assert_eq!(ui.get_stage_kind(), 4);
        // the keys of the signal map: A and B at the fork mute their amp, the layout keys take the
        // second amp away and bring one back
        let key = |b: i32| {
            let wires = ui.get_chain_wires();
            let w = wires.iter().find(|w| w.amp == b).expect("a key per branch");
            let (l, u, _) = strip(&ui, 1600.0);
            (
                l + w.x0 * u,
                1000.0 - TRANSPORT - 89.0 + if b == 1 { -21.5 } else { 21.5 },
            )
        };
        for (b, muted) in [(1, (true, false)), (1, (false, false)), (2, (false, true))] {
            click(key(b).0, key(b).1);
            let d = ui.get_dual();
            assert_eq!((d.mute_a, d.mute_b), muted);
        }
        click(key(2).0, key(2).1);
        click(25.0, 1000.0 - TRANSPORT - 89.0 - 32.0); // one amp
        assert!(!ui.get_dual().on);
        ui.invoke_undo();
        assert_eq!(ui.get_dual().amp, "Pushed", "one step back");
        click(25.0, 1000.0 - TRANSPORT - 89.0 + 32.0); // a split
        assert!(ui.get_chain_slots().iter().any(|s| s.kind == 8));
        ui.invoke_undo();
        assert!(!ui.get_chain_slots().iter().any(|s| s.kind == 8));
        frame();
        click(1535.0, 177.0); // Cabinets
        assert_eq!(ui.get_gear_tab(), 2);
        click(1440.0, 255.0); // second mic
        assert_eq!(ui.get_gear_cab_target(), 1);
        click(1440.0, 430.0);
        assert!(ui.get_cab_mix().on);
        assert_eq!(ui.get_stage_kind(), 3);
        let esc: slint::SharedString = slint::platform::Key::Escape.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text: esc });
        assert!(!ui.get_show_gear(), "Esc closes");
        click(1546.0, 86.0); // the Gear key brings it back and hides it
        assert!(ui.get_show_gear());
        click(300.0, 700.0);
        assert!(ui.get_show_gear(), "work on the stage leaves it open");
        click(1546.0, 86.0);
        assert!(!ui.get_show_gear());
        // a full rack takes nothing more
        for _ in 0..17 {
            ui.invoke_rack_action("add-post".into(), 4, 1);
        }
        assert_eq!(ui.get_rack_rows().row_count(), 16);
        ui.invoke_revert();
        assert!(!ui.get_ed_dirty());
    }
    gear_search_favourites_audition(&ui, &root);
    for (w, h) in [(1900.0, 1000.0), (1600.0, 1000.0), (1280.0, 780.0)] {
        drag_and_drop(&ui, &window, w, h);
        branches_and_splits(&ui, &window, w, h);
    }
    window.set_size(PhysicalSize::new(1600, 1000));
    ui.invoke_mode_picked(hw);

    // ---- pedal knob + undo / redo
    let amp = pedal(&ui, "Amp");
    assert!(!ui.get_ed_dirty());
    ui.invoke_pedal_knob_step(amp, 0, 1);
    assert!(ui.get_ed_dirty() && ui.get_can_undo() && !ui.get_can_redo());
    ui.invoke_undo();
    assert!(!ui.get_ed_dirty(), "undo restores the saved patch");
    assert!(ui.get_can_redo());
    ui.invoke_redo();
    assert!(ui.get_ed_dirty());
    ui.invoke_revert();
    assert!(!ui.get_ed_dirty());
    ui.invoke_pedal_knob_set(amp, 2, 1.0);
    assert_eq!(
        ui.get_pedals()
            .row_data(amp as usize)
            .unwrap()
            .knobs
            .row_data(2)
            .unwrap()
            .norm,
        1.0,
        "knob drag reaches the face"
    );
    ui.invoke_revert();

    // A compact effect keeps its switches beside its knobs without overlapping cells.
    ui.invoke_pedal_clicked(pedal(&ui, "Booster"));
    let booster = ui.get_insp_params().iter().collect::<Vec<_>>();
    assert!(booster.iter().any(|p| p.is_switch));
    assert!(booster.iter().all(|p| p.py == 0.0));
    assert!(booster
        .windows(2)
        .all(|pair| pair[0].col + pair[0].span as f32 <= pair[1].col));

    // ---- inspector knob: the row carries the saved value (double-click returns to it)
    ui.invoke_pedal_clicked(amp);
    let r0 = ui.get_insp_params().row_data(0).unwrap();
    assert_eq!(r0.value, r0.saved, "unedited knob equals its saved value");
    assert!(
        (r0.min..=r0.max).contains(&r0.init.clamp(r0.min, r0.max)),
        "the row carries a factory default inside its range"
    );
    let nv = if r0.value + 7 <= r0.max {
        r0.value + 7
    } else {
        r0.value - 7
    };
    ui.invoke_insp_param(0, nv);
    let r1 = ui.get_insp_params().row_data(0).unwrap();
    assert_eq!(
        (r1.value, r1.saved),
        (nv, r0.saved),
        "edit moves the value, not the saved one"
    );
    ui.invoke_insp_param(0, r1.saved);
    assert!(
        !ui.get_ed_dirty(),
        "back at the saved value the preset is clean again"
    );
    ui.invoke_revert();

    // ---- inspector extras: delay tempo sync, EQ curve
    ui.invoke_pedal_clicked(pedal(&ui, "Delay"));
    assert_eq!(ui.get_insp_extra(), 2);
    ui.invoke_insp_delay_sync(375);
    assert_eq!(ui.get_insp_delay_ms(), 375);
    ui.invoke_pedal_clicked(pedal(&ui, "EQ"));
    assert_eq!(ui.get_insp_extra(), 1);
    assert!(ui.get_insp_eq_curve().starts_with("M0.0 "));
    ui.invoke_revert();

    // ---- setlists: new, add current, add from a card, reorder, remove
    ui.invoke_page_picked(2);
    ui.invoke_set_new();
    let set = ui.get_nav_selected().to_string();
    assert_eq!(ui.get_set_count(), 1);
    ui.invoke_set_add_current();
    assert_eq!(names(&ui), ["Glass Clean"]);
    ui.invoke_set_add_current();
    assert_eq!(ui.get_tones().row_count(), 1, "no duplicates in a setlist");
    ui.invoke_page_picked(1);
    ui.invoke_sort_picked(0);
    ui.invoke_tone_add_to(0, set.clone().into()); // Blues Breaker
    ui.invoke_tone_add_to(1, "".into()); // Classic Rock into a new setlist
    assert_eq!(ui.get_set_count(), 2);
    ui.invoke_nav_clicked(set.clone().into());
    assert_eq!(names(&ui), ["Glass Clean", "Blues Breaker"]);
    ui.invoke_song_move(1, -1);
    assert_eq!(names(&ui), ["Blues Breaker", "Glass Clean"]);
    ui.invoke_song_remove(0);
    assert_eq!(names(&ui), ["Glass Clean"]);
    let disk = Library::open(&root).unwrap();
    assert_eq!(
        disk.setlists
            .iter()
            .find(|s| s.id == set)
            .unwrap()
            .tones
            .len(),
        1,
        "setlist edits are saved"
    );

    // ---- live view steps through the setlist
    ui.set_live_open(true);
    ui.invoke_tone_step(1);
    assert_eq!(ui.get_selected_index(), 0);
    ui.set_live_open(false);

    // ---- user tags: chips, filter, search
    ui.invoke_page_picked(1);
    ui.invoke_tone_clicked(0); // Blues Breaker
    ui.invoke_set_tags("blues, Live ,#live".into());
    assert_eq!(ui.get_ed_tags(), "blues, Live, live");
    let tags: Vec<String> = ui.get_user_tags().iter().map(|t| t.to_string()).collect();
    assert_eq!(tags, ["blues", "Live", "live"]);
    ui.invoke_tag_picked("#blues".into());
    assert_eq!(names(&ui), ["Blues Breaker"]);
    ui.invoke_set_tags("".into());
    assert_eq!(ui.get_tag(), "", "filter on a tag nobody has is dropped");
    assert_eq!(ui.get_tones().row_count(), 3);

    // ---- November Rain starter: what the PC engine plays
    {
        use haze_dsp::{EqKey, Params, P};
        ui.invoke_page_picked(3);
        let i = crate::templates::TEMPLATES
            .iter()
            .position(|t| t.name == "November Rain")
            .unwrap();
        ui.invoke_template_use(i as i32);
        assert_eq!(ui.get_ed_name(), "November Rain");
        let d = crate::app::dsp_params();
        let eq = |k| d.get_i(Params::eq(0, k));
        let line = format!(
            "voicing {} gain {:.2} mid {:.2} | drive on {} model {} amt {:.2} | guitar sim on {} | eq on {} pre {} lc {} lm {}/{} hm {}/{} hc {} | delay {} ms fb {:.2} wet {:.2} | reverb type {} {:.1} s wet {:.2} | gate {} {:.0} dB",
            d.get(P::AmpVoicing), d.get(P::AmpGain), d.get(P::AmpMid),
            d.get(P::DriveOn), d.get(P::DriveModel), d.get(P::DriveAmt),
            d.get_i(Params::fx(1, EqKey::On)),
            eq(EqKey::On), eq(EqKey::Pre), eq(EqKey::V(0)), eq(EqKey::V(2)), eq(EqKey::V(4)), eq(EqKey::V(5)), eq(EqKey::V(7)), eq(EqKey::V(9)),
            d.get(P::DelayMs), d.get(P::DelayFeedback), d.get(P::DelayMix),
            d.get(P::ReverbType), d.get(P::ReverbTime), d.get(P::ReverbMix),
            d.get(P::GateOn), d.get(P::GateThreshDb),
        );
        eprintln!("November Rain on the PC engine: {line}");
        assert_eq!(
            d.get(P::AmpVoicing),
            4.0,
            "LEAD = the Marshall lead voicing"
        );
        assert_eq!(
            (d.get(P::DriveOn), d.get(P::DriveModel)),
            (1.0, 7.0),
            "MID BOOST stays a clean mid boost"
        );
        assert_eq!(
            d.get_i(Params::fx(1, EqKey::On)),
            0.0,
            "guitar sim waits for single coils"
        );
        assert_eq!(
            (
                eq(EqKey::On),
                eq(EqKey::Pre),
                eq(EqKey::V(4)),
                eq(EqKey::V(7))
            ),
            (1.0, 0.0, -3.0, 3.0)
        );
        assert_eq!((d.get(P::DelayOn), d.get(P::DelayMs)), (1.0, 375.0));
        assert_eq!((d.get(P::ReverbOn), d.get(P::ReverbType)), (1.0, 3.0));
    }

    // ---- every starter on the PC engine: loudness close to the others
    {
        ui.invoke_page_picked(3);
        let hw = ui.get_hw_mode();
        let mut rows = vec![];
        for (i, t) in crate::templates::TEMPLATES.iter().enumerate() {
            ui.invoke_template_use(i as i32);
            if t.studio().is_some() {
                assert!(!ui.get_rack_unsupported(), "{}", t.name);
                assert!(ui.get_rack_rows().row_count() >= 2, "{}", t.name);
                assert!(!ui.get_ed_dirty(), "{}", t.name);
            }
            let params = crate::app::dsp_params();
            rows.push((
                t.name,
                t.style,
                starter_loudness(&params, crate::app::pc_commands),
            ));
        }
        let mut sorted: Vec<f32> = rows.iter().map(|r| r.2).collect();
        sorted.sort_by(f32::total_cmp);
        let median = sorted[sorted.len() / 2];
        for (name, style, l) in &rows {
            eprintln!(
                "starter {name:<16} {style:<8} {l:+6.1} LUFS ({:+.1} dB vs median)",
                l - median
            );
        }
        for (name, _, l) in &rows {
            assert!(
                (l - median).abs() <= 2.5,
                "{name}: {l:.1} LUFS, median {median:.1}: starters must sit within 2.5 dB"
            );
        }
        // a PC rig brings PC mode with it
        assert!(!ui.get_hw_mode());
        ui.invoke_mode_picked(hw);
    }

    // ---- practice page: user groove grid, mixer, kit
    ui.invoke_page_picked(6);
    assert_eq!(ui.get_page(), 6);
    let cell = |r: usize, st: usize| {
        ui.get_drum_rows()
            .row_data(r)
            .unwrap()
            .cells
            .row_data(st)
            .unwrap()
    };
    ui.invoke_drum_pattern_picked(8); // Disco: shown, read-only
    assert_eq!(cell(0, 4), 3, "disco kick on beat 2");
    ui.invoke_drum_paint(0, 1, 1, 2);
    assert_eq!(cell(0, 1), 0, "presets do not edit");
    ui.invoke_user_slot_picked(1);
    assert_eq!(ui.get_drum_pattern(), haze_dsp::practice::USER as i32);
    assert_eq!(ui.get_user_slot(), 1);
    assert!((0..16).all(|st| cell(0, st) == 0), "U2 starts empty");
    assert!(!ui.get_user_slot_used());
    ui.invoke_drum_paint(0, 2, 2, 3);
    assert_eq!(cell(0, 2), 3, "an accent");
    assert!(ui.get_user_slot_used());
    ui.invoke_drum_paint(0, 2, 2, 0);
    assert_eq!(cell(0, 2), 0, "a rest again");
    assert!(!ui.get_user_slot_used());
    ui.invoke_user_len_picked(12);
    assert_eq!(
        (
            ui.get_bar_len(),
            ui.get_drum_rows().row_data(0).unwrap().cells.row_count()
        ),
        (12, 12)
    );
    ui.invoke_drum_pattern_picked(3);
    ui.invoke_user_copy();
    assert_eq!(ui.get_user_slot(), 1);
    assert_eq!(
        ui.get_user_len(),
        16,
        "a copied 16-step groove brings its length"
    );
    assert_eq!(cell(1, 4), 3, "funk snare copied into U2");
    let bus = |i: usize| ui.get_mix_bus().row_data(i).unwrap();
    assert_eq!(bus(0).db, "0.0");
    ui.invoke_mix_set(0, 0.5);
    assert_eq!(bus(0).db, "−6.1");
    ui.invoke_mix_mute(0);
    assert!(bus(0).mute);
    ui.invoke_mix_reset(0);
    assert_eq!(bus(0).db, "0.0");
    ui.invoke_mix_set(5, 0.0);
    assert_eq!(
        ui.get_mix_kit().row_data(2).unwrap().db,
        "−∞",
        "hats fader down"
    );
    ui.invoke_kit_set(0, 9);
    assert_eq!(ui.get_kit_tune(), 6, "tune clamps to ±6 st");
    ui.invoke_kit_set(4, 0);
    assert_eq!(ui.get_kit_fills(), 0);

    // ---- unsaved edits are never thrown away silently
    ui.invoke_page_picked(1);
    ui.invoke_sort_picked(0);
    ui.invoke_tone_clicked(0);
    let first = ui.get_ed_name().to_string();
    let amp = pedal(&ui, "Amp");
    ui.invoke_pedal_knob_step(amp, 0, 1);
    assert!(ui.get_ed_dirty());
    ui.invoke_tone_clicked(1);
    assert!(
        ui.get_show_unsaved(),
        "another preset while dirty asks first"
    );
    assert_eq!(ui.get_ed_name(), first.as_str(), "nothing moved yet");
    ui.invoke_unsaved_choice(2); // cancel
    assert!(!ui.get_show_unsaved() && ui.get_ed_dirty() && ui.get_ed_name() == first.as_str());
    ui.invoke_tone_step(1);
    assert!(ui.get_show_unsaved(), "prev/next ask too");
    ui.invoke_unsaved_choice(0); // save, then go
    assert_ne!(
        ui.get_ed_name(),
        first.as_str(),
        "save then open the next one"
    );
    assert!(!ui.get_ed_dirty());
    ui.invoke_tone_clicked(0);
    assert!(!ui.get_ed_dirty(), "the saved edit is what comes back");
    ui.invoke_pedal_knob_step(amp, 0, 1);
    ui.invoke_tone_clicked(1);
    ui.invoke_unsaved_choice(1); // discard, then go
    assert!(!ui.get_show_unsaved() && !ui.get_ed_dirty());

    // ---- A/B keeps each side's undo steps
    ui.invoke_pedal_knob_step(amp, 0, 1);
    assert!(ui.get_can_undo());
    ui.invoke_ab_picked(1);
    assert!(!ui.get_can_undo(), "B starts with its own history");
    ui.invoke_pedal_knob_step(amp, 1, 1);
    ui.invoke_ab_picked(0);
    assert!(ui.get_can_undo(), "A kept its undo step across the flip");
    ui.invoke_revert();

    // ---- delete is undoable, including its setlist slot
    ui.invoke_page_picked(2);
    ui.invoke_nav_clicked(set.clone().into());
    let before = Library::open(&root).unwrap();
    let in_set = before
        .setlists
        .iter()
        .find(|s| s.id == set)
        .unwrap()
        .tones
        .clone();
    ui.invoke_tone_clicked(0);
    let gone = ui.get_ed_name().to_string();
    let total = before.tones.len();
    ui.invoke_delete_tone();
    assert_eq!(Library::open(&root).unwrap().tones.len(), total - 1);
    assert_eq!(ui.get_toast_action(), "Undo");
    ui.invoke_toast_action_clicked();
    let after = Library::open(&root).unwrap();
    assert_eq!(after.tones.len(), total, "restored from the trash");
    assert_eq!(
        after.setlists.iter().find(|s| s.id == set).unwrap().tones,
        in_set,
        "and back in its setlist"
    );
    assert_eq!(ui.get_ed_name(), gone.as_str());

    // the setlist step above left the unsaved prompt open; an open dialog silences the shortcuts under test
    ui.invoke_unsaved_choice(2);
    // ---- chain by keyboard: arrows pick a block, Alt+arrow moves it, Enter bypasses it
    ui.invoke_page_picked(0);
    slint::ComponentHandle::show(&ui).unwrap();
    window.dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
    let key = |t: slint::platform::Key, alt: bool| {
        use slint::platform::WindowEvent;
        let txt: slint::SharedString = t.into();
        if alt {
            window.dispatch_event(WindowEvent::KeyPressed {
                text: slint::platform::Key::Alt.into(),
            });
        }
        window.dispatch_event(WindowEvent::KeyPressed { text: txt.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text: txt });
        if alt {
            window.dispatch_event(WindowEvent::KeyReleased {
                text: slint::platform::Key::Alt.into(),
            });
        }
    };
    let chord = |m: slint::platform::Key, t: &str| {
        use slint::platform::WindowEvent;
        window.dispatch_event(WindowEvent::KeyPressed { text: m.into() });
        window.dispatch_event(WindowEvent::KeyPressed { text: t.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: t.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: m.into() });
    };
    let type_text = |s: &str| {
        use slint::platform::WindowEvent;
        for c in s.chars() {
            window.dispatch_event(WindowEvent::KeyPressed {
                text: c.to_string().into(),
            });
            window.dispatch_event(WindowEvent::KeyReleased {
                text: c.to_string().into(),
            });
        }
    };
    ui.invoke_focus_keys();
    key(slint::platform::Key::F1, false);
    assert!(ui.get_show_keys(), "F1 reaches the key scope");
    key(slint::platform::Key::Escape, false);
    assert!(!ui.get_show_keys(), "Escape dismisses the shortcut dialog");
    ui.invoke_pedal_clicked(0);
    let start = ui.get_pedal_selected();
    key(slint::platform::Key::RightArrow, false);
    assert_eq!(
        ui.get_pedal_selected(),
        start + 1,
        "Right picks the next block"
    );
    key(slint::platform::Key::LeftArrow, false);
    assert_eq!(
        ui.get_pedal_selected(),
        start,
        "Left picks the previous one"
    );
    // Alt+Right moves the picked block one place down the chain (the drop is deferred a tick). The
    // Katana only allows some orders, so walk the movable blocks: at least one must move, by one place.
    let titles = |ui: &MainWindow| {
        ui.get_pedals()
            .iter()
            .map(|p| p.title.to_string())
            .collect::<Vec<_>>()
    };
    let mut moved = false;
    for i in 0..ui.get_pedals().row_count() as i32 {
        if !ui.get_pedals().row_data(i as usize).unwrap().movable {
            continue;
        }
        ui.invoke_pedal_clicked(i);
        let before = titles(&ui);
        key(slint::platform::Key::RightArrow, true);
        std::thread::sleep(std::time::Duration::from_millis(20));
        slint::platform::update_timers_and_animations();
        let after = titles(&ui);
        if after != before {
            assert_eq!(
                after[i as usize + 1],
                before[i as usize],
                "the block moved one place right"
            );
            moved = true;
            ui.invoke_undo();
            break;
        }
    }
    assert!(moved, "Alt+Right reorders the chain");

    // ---- Practice by keyboard: tempo, grooves, drums, metronome
    ui.invoke_page_picked(6);
    ui.invoke_practice_tab_picked(0);
    ui.invoke_focus_keys();
    ui.invoke_bpm_changed(100);
    key(slint::platform::Key::UpArrow, false);
    assert_eq!(ui.get_bpm(), 101, "Up: one BPM faster");
    chord(
        slint::platform::Key::Shift,
        &slint::SharedString::from(slint::platform::Key::DownArrow),
    );
    assert_eq!(ui.get_bpm(), 96, "Shift+Down: five slower");
    ui.invoke_drum_pattern_picked(14);
    key(slint::platform::Key::RightArrow, false);
    assert_eq!(
        (ui.get_drum_pattern(), ui.get_user_slot()),
        (haze_dsp::practice::USER as i32, 0),
        "after the last preset comes U1"
    );
    ui.invoke_user_slot_picked(3);
    key(slint::platform::Key::RightArrow, false);
    assert_eq!(ui.get_drum_pattern(), 0, "after U4 the list starts over");
    key(slint::platform::Key::LeftArrow, false);
    assert_eq!(ui.get_user_slot(), 3);
    let (was_hw, was_running) = (ui.get_hw_mode(), ui.get_audio_running());
    let theme = ui.global::<crate::T>();
    let was_theme = theme.get_hw();
    theme.set_hw(true);
    type_text("d");
    assert!(!ui.get_drum_on(), "no engine, no drums");
    theme.set_hw(false);
    ui.set_audio_running(true);
    type_text("d");
    assert!(ui.get_drum_on(), "D starts the drums");
    window.dispatch_event(slint::platform::WindowEvent::KeyPressRepeated { text: "d".into() });
    assert!(ui.get_drum_on(), "a held D does not stop them again");
    type_text("m");
    assert_eq!(
        (ui.get_drum_on(), ui.get_drum_pattern()),
        (true, 0),
        "M switches to the metronome"
    );
    type_text("m");
    assert!(!ui.get_drum_on(), "M again stops it");
    // a loop plays: 2 picks the second track; with none there is nothing to overdub
    ui.set_loop_state(0);
    ui.invoke_loop_track_picked(0);
    type_text("2");
    assert_eq!(ui.get_loop_track(), 0);
    ui.set_loop_state(2);
    type_text("2");
    assert_eq!(ui.get_loop_track(), 1);
    ui.invoke_loop_track_picked(0);
    ui.set_loop_state(0);

    // ---- Practice by mouse: tempo and groove keys, the fader and the mute of the kick, a knob
    let pointer = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        let button = slint::platform::PointerEventButton::Left;
        window.dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        window.dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
        window.dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    };
    ui.invoke_drum_pattern_picked(2);
    pointer(84.0, 880.0);
    assert_eq!(ui.get_drum_pattern(), 1, "‹ goes one groove back");
    pointer(463.0, 880.0);
    assert_eq!(ui.get_drum_pattern(), 2, "› goes one groove on");
    let bpm = ui.get_bpm();
    pointer(467.0, 379.0);
    assert_eq!(ui.get_bpm(), bpm + 1, "+ beside the tempo");
    pointer(113.0, 704.0);
    assert_eq!(ui.get_bpm(), bpm - 4, "-5 under the tempo");
    // the name opens the list of grooves, a second click closes it
    pointer(274.0, 880.0);
    pointer(235.0, 638.0);
    assert_eq!(
        ui.get_drum_pattern(),
        1,
        "the second key of the list is Rock"
    );
    pointer(274.0, 572.0);
    pointer(463.0, 880.0);
    assert_eq!(ui.get_drum_pattern(), 2, "the list is closed again");
    ui.invoke_practice_tab_picked(2);
    let kick = || ui.get_mix_kit().row_data(0).unwrap();
    let level = kick().pos;
    pointer(657.0, 700.0);
    assert!(
        (kick().pos - 0.24).abs() < 0.03,
        "the cap goes to the pointer: {}",
        kick().pos
    );
    pointer(657.0, 866.0);
    assert!(kick().mute, "MUTE under the fader");
    pointer(657.0, 866.0);
    ui.invoke_mix_set(3, level);
    ui.invoke_practice_tab_picked(1);
    let swing = ui.get_kit_swing();
    let position = slint::LogicalPosition::new(1410.0, 362.0);
    window.dispatch_event(slint::platform::WindowEvent::PointerScrolled {
        position,
        delta_x: 0.0,
        delta_y: 10.0,
    });
    assert_eq!(ui.get_kit_swing(), swing + 1, "the wheel turns a knob");
    ui.invoke_kit_set(2, swing);

    // the step grid: steps 2, 3 and 4 of the kick
    use slint::platform::{PointerEventButton as Button, WindowEvent as Event};
    let (y, steps) = (392.0, [248.0, 318.0, 390.0]);
    let kicks = || {
        let row = ui.get_drum_rows().row_data(0).unwrap().cells;
        [1, 2, 3].map(|s| row.row_data(s).unwrap())
    };
    let stroke = |from: f32, to: f32, button: Button| {
        let at = |x: f32| slint::LogicalPosition::new(x, y);
        window.dispatch_event(Event::PointerMoved { position: at(from) });
        window.dispatch_event(Event::PointerPressed {
            position: at(from),
            button,
        });
        window.dispatch_event(Event::PointerMoved { position: at(to) });
        window.dispatch_event(Event::PointerReleased {
            position: at(to),
            button,
        });
        // without a button held the pointer changes nothing
        window.dispatch_event(Event::PointerMoved {
            position: at(steps[1]),
        });
    };
    ui.invoke_user_slot_picked(3);
    ui.invoke_user_clear();
    ui.invoke_drum_pattern_picked(8);
    assert_eq!(kicks(), [0, 0, 0]);
    stroke(steps[0], steps[0], Button::Left);
    assert_eq!(
        (ui.get_drum_pattern(), ui.get_user_slot(), kicks()),
        (haze_dsp::practice::USER as i32, 3, [2, 0, 0]),
        "a click on a preset edits a copy of it in the free slot"
    );
    stroke(steps[0], steps[0], Button::Left);
    assert_eq!(kicks(), [0, 0, 0], "the same stroke again takes it away");
    pointer(1102.0, 273.0);
    stroke(steps[0], steps[2], Button::Left);
    assert_eq!(kicks(), [3, 3, 3], "a fast drag leaves no step out");
    stroke(steps[2], steps[1], Button::Right);
    assert_eq!(kicks(), [3, 0, 0], "the right button takes away");
    stroke(steps[1] - 34.0, steps[1] - 34.0, Button::Left);
    assert_eq!(kicks(), [3, 3, 0], "the gap belongs to the step beside it");
    // with every slot taken the preset stays until the user says which one may go
    for u in 0..4 {
        ui.invoke_user_slot_picked(u);
        ui.invoke_drum_paint(7, 0, 0, 1);
    }
    ui.invoke_drum_pattern_picked(8);
    stroke(steps[0], steps[0], Button::Left);
    assert_eq!((ui.get_drum_pattern(), kicks()), (8, [0, 0, 0]));
    pointer(1010.0, 273.0);
    ui.invoke_practice_tab_picked(0);
    ui.set_audio_running(was_running);
    theme.set_hw(was_theme);
    assert_eq!(ui.get_hw_mode(), was_hw);
    ui.invoke_page_picked(0);

    // knob by keyboard: 1 picks the first knob of the selected block, Up turns it, Esc lets go
    ui.invoke_pedal_clicked(amp);
    let norm = |ui: &MainWindow| {
        ui.get_pedals()
            .row_data(amp as usize)
            .unwrap()
            .knobs
            .row_data(0)
            .unwrap()
            .norm
    };
    let n0 = norm(&ui);
    key(slint::platform::Key::UpArrow, false);
    assert_eq!(
        norm(&ui),
        n0,
        "Up without a picked knob leaves the knobs alone"
    );
    window.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "1".into() });
    window.dispatch_event(slint::platform::WindowEvent::KeyReleased { text: "1".into() });
    key(slint::platform::Key::DownArrow, false);
    assert!(norm(&ui) < n0, "Down turns the picked knob down");
    key(slint::platform::Key::Escape, false);
    let n1 = norm(&ui);
    key(slint::platform::Key::UpArrow, false);
    assert_eq!(norm(&ui), n1, "Esc releases the knob");
    ui.invoke_revert();

    // ---- Option B: shortcuts reach `keys` from everywhere
    ui.invoke_page_picked(0);
    chord(slint::platform::Key::Control, "k");
    assert!(ui.get_show_picker(), "Ctrl/Cmd+K opens the finder");
    type_text("2");
    assert!(
        ui.get_show_picker(),
        "typing in the finder does not close it"
    );
    assert_eq!(ui.get_query(), "2", "the digit went into the search field");
    chord(slint::platform::Key::Control, "2");
    assert_eq!(ui.get_page(), 0, "no shortcut acts while a dialog is open");
    key(slint::platform::Key::Escape, false);
    assert!(!ui.get_show_picker(), "Esc closes the finder");
    chord(slint::platform::Key::Control, "2");
    assert!(
        (1..=3).contains(&ui.get_page()),
        "Ctrl/Cmd+2 works after the finder closed"
    );

    // plain keys do not reach the rig behind a dialog
    ui.invoke_page_picked(0);
    ui.invoke_pedal_clicked(1);
    let space = std::rc::Rc::new(std::cell::Cell::new(0));
    let sp = space.clone();
    ui.on_transport(move || sp.set(sp.get() + 1));
    let sel = ui.get_pedal_selected();
    ui.set_show_unsaved(true);
    key(slint::platform::Key::LeftArrow, false);
    type_text(" ");
    assert_eq!(
        ui.get_pedal_selected(),
        sel,
        "Left does nothing behind a dialog"
    );
    assert_eq!(
        space.get(),
        0,
        "Space does not run the transport behind a dialog"
    );
    ui.set_show_unsaved(false);
    type_text(" ");
    assert_eq!(
        space.get(),
        1,
        "Space works again once the dialog is closed"
    );
    ui.set_live_open(true);
    key(slint::platform::Key::LeftArrow, false);
    chord(slint::platform::Key::Control, "k");
    assert_eq!(
        ui.get_pedal_selected(),
        sel,
        "Left does nothing in the Live view"
    );
    assert!(
        !ui.get_show_picker(),
        "Ctrl/Cmd+K does nothing in the Live view"
    );
    ui.set_live_open(false);
    chord(slint::platform::Key::Control, "k");
    assert!(
        ui.get_show_picker(),
        "Ctrl/Cmd+K works after Rust closed the Live view"
    );
    key(slint::platform::Key::Escape, false);
    assert!(!ui.get_show_picker());

    // the write-confirm and add-to-setlist cards hold no focus, yet no key acts behind them
    ui.set_confirm_slot(0);
    key(slint::platform::Key::LeftArrow, false);
    type_text(" ");
    chord(slint::platform::Key::Control, "k");
    assert_eq!(
        ui.get_pedal_selected(),
        sel,
        "Left does nothing behind the write-confirm card"
    );
    assert_eq!(
        space.get(),
        1,
        "Space does not run the transport behind the write-confirm card"
    );
    assert!(
        !ui.get_show_picker(),
        "Ctrl/Cmd+K does nothing behind the write-confirm card"
    );
    ui.set_confirm_slot(-1);
    ui.set_query("".into());
    ui.invoke_search("".into());
    assert!(ui.get_tones().row_count() > 0, "a tone to add");
    ui.set_add_tone(0);
    key(slint::platform::Key::LeftArrow, false);
    type_text(" ");
    chord(slint::platform::Key::Control, "k");
    assert_eq!(
        ui.get_pedal_selected(),
        sel,
        "Left does nothing behind the add-to-setlist card"
    );
    assert_eq!(
        space.get(),
        1,
        "Space does not run the transport behind the add-to-setlist card"
    );
    assert!(
        !ui.get_show_picker(),
        "Ctrl/Cmd+K does nothing behind the add-to-setlist card"
    );
    ui.set_add_tone(-1);

    // a dialog that opens as another closes keeps the focus: Esc cancels the unsaved prompt
    ui.set_query("".into());
    ui.invoke_search("".into());
    ui.invoke_page_picked(1);
    ui.invoke_tone_clicked(0);
    ui.invoke_pedal_knob_step(amp, 0, 1);
    assert!(ui.get_ed_dirty());
    ui.invoke_focus_keys();
    chord(slint::platform::Key::Control, "k");
    assert!(ui.get_show_picker());
    ui.set_show_picker(false);
    ui.invoke_tone_clicked(1);
    assert!(ui.get_show_unsaved());
    key(slint::platform::Key::Escape, false);
    assert!(
        !ui.get_show_unsaved(),
        "Esc cancels the prompt that opened as the finder closed"
    );
    ui.invoke_revert();

    // a page change from a focused text field takes the field away: the shortcuts keep the keyboard
    // (the preset name field in the 1600×1000 test window)
    ui.invoke_page_picked(0);
    let click = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        window.dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
        window.dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
    };
    let click_name = || click(260.0, 92.0);
    click_name();
    chord(slint::platform::Key::Control, "2");
    assert!(
        (1..=3).contains(&ui.get_page()),
        "Ctrl/Cmd+2 from the name field changes the page"
    );
    chord(slint::platform::Key::Control, "k");
    assert!(
        ui.get_show_picker(),
        "Ctrl/Cmd+K works after the page change took the focused field away"
    );
    key(slint::platform::Key::Escape, false);

    // a field that commits on focus loss commits before a shortcut acts
    // (the preset name and the setlist title in the 1600×1000 test window)
    ui.invoke_revert();
    ui.invoke_page_picked(0);
    click_name();
    type_text("Q");
    chord(slint::platform::Key::Control, "2");
    assert!(
        ui.get_ed_name().contains('Q'),
        "the typed name survives Ctrl/Cmd+2: {}",
        ui.get_ed_name()
    );
    ui.invoke_revert();
    ui.invoke_page_picked(0);
    assert!(!ui.get_ed_dirty());
    click_name();
    type_text("W");
    chord(slint::platform::Key::Control, "s");
    let saved = ui.get_ed_name().to_string();
    assert!(
        saved.contains('W'),
        "Ctrl/Cmd+S takes the typed name: {saved}"
    );
    assert!(!ui.get_ed_dirty(), "and saves it");
    assert!(
        Library::open(&root)
            .unwrap()
            .tones
            .iter()
            .any(|t| t.name == saved),
        "the typed name is on disk"
    );
    ui.invoke_page_picked(2);
    ui.invoke_nav_clicked(set.clone().into());
    click(360.0, 140.0);
    type_text("T");
    chord(slint::platform::Key::Control, "1");
    assert_eq!(
        ui.get_page(),
        0,
        "Ctrl/Cmd+1 from the setlist title opens the rig"
    );
    let title = Library::open(&root)
        .unwrap()
        .setlists
        .into_iter()
        .find(|s| s.id == set)
        .unwrap()
        .name;
    assert!(
        title.contains('T'),
        "the typed setlist title survives the page change: {title}"
    );

    // a page change that does not go through open-area (sub-nav, looper toggle) also keeps the shortcuts
    ui.invoke_page_picked(0);
    click_name();
    ui.invoke_page_picked(6);
    chord(slint::platform::Key::Control, "k");
    assert!(
        ui.get_show_picker(),
        "Ctrl/Cmd+K works after page-picked took the focused field away"
    );
    ui.set_show_picker(false);

    // no UI callback in these flows may be lost to a busy app
    assert_eq!(
        crate::reentry::dropped_callbacks(),
        0,
        "a UI callback was dropped"
    );

    midi_and_recorder(&ui, &root);
    tone_match_and_preset_files(&ui, &root);
    gen3_sync_dsp_produces_audio();
    close_asks_about_takes(&ui, &root);
    drop(ui);
    let _ = std::fs::remove_dir_all(&root);
}

/// K-weighted loudness (LUFS-like, ungated) of the DI riff through a copy of the engine params.
/// MIDI learn end to end (the messages come from the test instead of a port), and the recorder
/// page without an engine.
/// Closing with takes that could not be saved asks first; saved ones just wait for the next start.
fn close_asks_about_takes(ui: &MainWindow, root: &std::path::Path) {
    use haze_dsp::chain::Chain;
    let (mut chain, mut h) = Chain::new(48000.0, Default::default(), Default::default(), None);
    let studio = std::sync::Arc::new(haze_dsp::Studio::new(48000));
    assert!(h
        .cmds
        .push(haze_dsp::Cmd::SetStudio(studio.clone()))
        .is_ok());
    let close = || {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::CloseRequested)
    };
    crate::app::with_app(|a| a.studio_for_test(studio.clone()));
    let (inp, mut l, mut r) = ([0.1f32; 128], [0f32; 128], [0f32; 128]);
    for _ in 0..16 {
        chain.process(&inp, &mut l, &mut r);
    }
    assert!(studio.length() > 0, "nothing was recorded");
    // the window closes on its way out: the takes are written
    crate::app::with_app(|a| {
        assert!(!a.takes_at_risk());
        a.takes_finish();
    });
    let saved = haze_dsp::Studio::new(48000);
    let file = root.join("takes/track-1.wav");
    saved.load(0, &file).unwrap();
    assert_eq!(saved.len(0), studio.length());

    // an edited preset is asked about first, then the takes that could not be saved
    crate::app::with_app(|a| a.takes_saved_for_test(Err("disk full".into())));
    close();
    if !ui.get_unsaved_takes() {
        ui.invoke_unsaved_choice(1);
    }
    assert!(ui.get_show_unsaved() && ui.get_unsaved_takes());
    ui.invoke_unsaved_choice(2);
    assert!(!ui.get_show_unsaved());
}

/// Tone Match without an engine (the test hands over what would have been heard), and a preset
/// that leaves as a `.haze` file and comes back with it.
fn tone_match_and_preset_files(ui: &MainWindow, root: &std::path::Path) {
    use haze_dsp::tonematch::Spectrum;
    ui.invoke_mode_picked(false);
    ui.invoke_page_picked(3);
    ui.invoke_template_use(1);
    // noise, and the same noise with its highs taken off
    let mut seed = 1u32;
    let own: Vec<f32> = (0..480_000)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as f32 / u32::MAX as f32 - 0.5
        })
        .collect();
    let mut low = 0f32;
    let dark: Vec<f32> = own
        .iter()
        .map(|x| (low += 0.2 * (x - low), low).1)
        .collect();
    let wanted = Spectrum::measure(&dark, 48000.0).unwrap();
    assert!(!ui.get_match_on());
    let take = |what: &str| {
        crate::app::with_app(|a| a.tone_match_now(&own, 48000.0, &wanted, what));
    };
    // a library with a cabinet that sounds just like that, one that does not, and a room
    let irs = root.join("irs");
    std::fs::create_dir_all(&irs).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let write = |name: &str, x: &[f32]| {
        let mut w = hound::WavWriter::create(irs.join(name), spec).unwrap();
        x.iter().for_each(|v| w.write_sample(*v).unwrap());
        w.finalize().unwrap();
    };
    // what played had the built-in cabinet in it: the right one is that one, darker
    let mut dark_cab = Vec::new();
    crate::app::with_app(|a| {
        let mut low = 0f32;
        dark_cab = (a.built_in_response(48000.0).iter())
            .map(|x| (low += 0.2 * (x - low), low).1 * 0.1)
            .collect();
    });
    write("match dark.wav", &dark_cab);
    write("match thin.wav", &[0.5, -0.4, 0.1]);
    write("match room.wav", &own[..96_000]);
    let pinned = || ui.get_rack_assets().row_data(1).unwrap();
    let was = pinned();
    take("riff.wav");
    assert!(ui.get_match_on() && ui.get_match_amount() == 100);
    assert_eq!(pinned().name, "match dark.wav");
    // one step back and forth, with the file
    ui.invoke_undo();
    assert!(!ui.get_match_on() && pinned() == was);
    ui.invoke_redo();
    assert!(ui.get_match_on() && pinned().name == "match dark.wav");
    ui.invoke_undo();
    // only the curve when asked
    ui.invoke_match_action("cab".into(), "".into());
    assert!(!ui.get_match_cab());
    take("riff.wav");
    assert!(ui.get_match_on() && pinned() == was);
    ui.invoke_match_action("cab".into(), "".into());
    assert_eq!(ui.get_match_name(), "riff.wav");
    ui.invoke_undo();
    assert!(!ui.get_match_on());
    ui.invoke_redo();
    assert!(ui.get_match_on());
    ui.invoke_match_action("amount".into(), "60".into());
    assert_eq!(ui.get_match_amount(), 60);
    // without an engine there is nothing to listen to
    ui.invoke_match_action("start".into(), "/nowhere.wav".into());
    assert!(ui.get_match_progress() < 0);
    ui.invoke_save();

    let path = root.join("out.haze");
    let mut before = 0;
    crate::app::with_app(|a| before = a.export_for_test(&path));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("tone_match"), "{text}");
    // the same file again is a duplicate; with another curve it is a new preset
    ui.invoke_import_path(path.to_string_lossy().as_ref().into());
    let mut n = 0;
    crate::app::with_app(|a| n = a.export_for_test(&path));
    assert_eq!(n, before);
    std::fs::write(&path, text.replace("\"amount\": 60", "\"amount\": 61")).unwrap();
    ui.invoke_import_path(path.to_string_lossy().as_ref().into());
    crate::app::with_app(|a| n = a.export_for_test(&root.join("again.haze")));
    assert_eq!(n, before + 1);
    ui.invoke_match_action("off".into(), "".into());
    assert!(!ui.get_match_on());
    ui.invoke_revert();
    assert!(ui.get_match_on());
}

fn midi_and_recorder(ui: &MainWindow, root: &std::path::Path) {
    use crate::app::midi_in;
    use crate::{Midi, Rec};
    ui.invoke_mode_picked(false);
    ui.invoke_page_picked(3);
    ui.invoke_template_use(0);
    let midi = ui.global::<Midi>();
    let row = |name: &str| midi.get_rows().iter().find(|r| r.name == name).unwrap();
    ui.invoke_page_picked(9);
    midi.invoke_learn(row("Reverb").id);
    assert!(row("Reverb").learning);
    midi_in(&[0xB0, 80, 127]);
    assert_eq!(row("Reverb").binding, "CC 80 · ch 1");
    assert!(!row("Reverb").learning);
    let conf = || std::fs::read_to_string(root.join("midi.conf")).unwrap();
    assert_eq!(conf(), "cc 1 80 bypass:reverb press\n");

    // a press toggles the block, the release does nothing
    let reverb = || {
        let slots = ui.get_chain_slots();
        let s = slots
            .iter()
            .find(|s| s.title.to_lowercase().contains("reverb"));
        s.map(|s| s.on)
    };
    ui.invoke_page_picked(0);
    let was = reverb().expect("a reverb on the strip");
    midi_in(&[0xB0, 80, 0]);
    midi_in(&[0xB0, 80, 127]);
    assert_eq!(reverb(), Some(!was));
    midi_in(&[0xB0, 80, 0]);
    midi_in(&[0xB0, 80, 127]);
    assert_eq!(reverb(), Some(was));

    // a rack control follows the controller's whole range
    ui.invoke_rack_action("add".into(), 0, 0);
    ui.invoke_page_picked(9);
    let knob = midi
        .get_rows()
        .iter()
        .find(|r| r.name.starts_with("Rack 1 (") && !r.name.ends_with("on / off"));
    midi.invoke_learn(knob.unwrap().id);
    midi_in(&[0xB0, 11, 1]);
    midi_in(&[0xB0, 11, 127]);
    let top = ui.get_rack_rows().row_data(0).unwrap().a.value;
    midi_in(&[0xB0, 11, 0]);
    let bottom = ui.get_rack_rows().row_data(0).unwrap().a.value;
    assert!(top > bottom, "{top} {bottom}");

    // a program change steps the preset
    midi.invoke_learn(row("Next preset").id);
    midi_in(&[0xC0, 1]);
    ui.invoke_page_picked(3);
    ui.invoke_template_use(1);
    ui.invoke_page_picked(0);
    let name = ui.get_ed_name();
    midi_in(&[0xC0, 1]);
    assert!(
        ui.get_ed_name() != name || ui.get_show_unsaved(),
        "stepped or asked"
    );

    ui.invoke_page_picked(9);
    midi.invoke_remove(row("Reverb").id);
    assert_eq!(row("Reverb").binding, "not assigned");
    assert!(!conf().contains("bypass:reverb"));

    ui.invoke_page_picked(8);
    let rec = ui.global::<Rec>();
    assert_eq!(rec.get_tracks().row_count(), 8);
    assert!(!rec.get_ready(), "no engine in tests");
    rec.invoke_set_transport(2);
    assert_eq!(rec.get_transport(), 0);
}

fn gen3_sync_dsp_produces_audio() {
    use haze_dsp::{EqKey, Params, Transport, P};
    use katana_core::{
        convert::mk2_to_gen3,
        map::{Key, ParamRef},
        Model,
    };

    let surf = crate::templates::TEMPLATES
        .iter()
        .find(|t| t.name == "Surf Spring")
        .expect("Surf Spring template");
    let (mut g3, _warnings) = mk2_to_gen3(&surf.build(&crate::panel::Panel::new()));
    assert_eq!(g3.model(), Model::Gen3);

    let vals = crate::app::sync_patch_for_test(g3.clone());
    assert_eq!(vals[P::DelayOn as usize], 1.0);
    assert_eq!(vals[P::DelayType as usize], 8.0, "TAPE ECHO");
    assert_eq!(vals[P::DelayDirect as usize], 1.0, "Gen 3 delay direct");
    assert!((vals[P::DelayMix as usize] - 0.30).abs() < 1e-4);
    assert_eq!(vals[P::ReverbOn as usize], 1.0);
    assert_eq!(vals[P::ReverbType as usize], 5.0, "SPRING");
    assert_eq!(vals[P::ReverbDirect as usize], 1.0, "Gen 3 reverb direct");
    assert!((vals[P::ReverbMix as usize] - 0.55).abs() < 1e-4);

    // Confirm the synced Gen 3 patch records non-zero processed audio (not just DI)
    let p = std::sync::Arc::new(Params::default());
    for (i, v) in vals.into_iter().enumerate() {
        p.set_i(i, v);
    }
    p.set(P::GuitarLevel, 1.0);
    p.set(P::Source, 1.0);
    let studio = std::sync::Arc::new(haze_dsp::Studio::new(48_000));
    let (mut chain, mut h) = haze_dsp::Chain::new(48_000.0, p.clone(), Default::default(), None);
    assert!(h
        .cmds
        .push(haze_dsp::Cmd::SetStudio(studio.clone()))
        .is_ok());
    assert!(studio.set_transport(Transport::Record));
    let (inp, mut l, mut r) = ([0f32; 256], [0f32; 256], [0f32; 256]);
    let mut wet_peak = 0f32;
    for _ in 0..80 {
        chain.process(&inp, &mut l, &mut r);
        wet_peak = l.iter().chain(&r).fold(wet_peak, |m, x| m.max(x.abs()));
    }
    studio.set_transport(Transport::Stop);
    for _ in 0..8 {
        chain.process(&inp, &mut l, &mut r);
    }
    assert!(
        wet_peak > 0.01,
        "Gen 3 Surf Spring live out silent: {wet_peak}"
    );
    let out_dir = std::env::temp_dir().join(format!("haze-gen3-rec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out_dir);
    let files = studio.export(&out_dir).unwrap();
    assert_eq!(files.len(), 3);
    for name in ["mix.wav", "track-1.wav", "track-1-di.wav"] {
        let mut rd = hound::WavReader::open(out_dir.join(name)).unwrap();
        let pk = rd
            .samples::<f32>()
            .map(|s| s.unwrap().abs())
            .fold(0f32, f32::max);
        assert!(pk > 0.01, "{name} was silent: {pk}");
    }
    let _ = std::fs::remove_dir_all(&out_dir);

    // Active colour slot: switch DELAY COLOR to RED (1) and edit DELAY(2) DIRECT LEVEL
    let set = |patch: &mut katana_core::Patch, block: &str, prm: &'static str, v: i16| {
        let r = ParamRef::find_in(Model::Gen3, block, Key::Prm(prm)).unwrap();
        patch.set(r, v);
    };
    set(&mut g3, "COLOR", "PRMID_PATCH_COLOR_DELAY_COLOR", 1);
    set(&mut g3, "DELAY(2)", "PRMID_PATCH_DELAY_DIRECT_LEVEL", 42);
    let vals = crate::app::sync_patch_for_test(g3.clone());
    assert!((vals[P::DelayDirect as usize] - 0.42).abs() < 1e-4);

    // Gen 3 EQ_EACH(1) PEQ and EQ_EACH(2) GEQ
    set(&mut g3, "EQ_EACH(1)", "PRMID_PATCH_EQ_EACH_SW", 1);
    set(&mut g3, "EQ_EACH(1)", "PRMID_PATCH_EQ_EACH_TYPE", 0);
    set(&mut g3, "EQ_EACH(1)", "PRMID_PATCH_EQ_EACH_POSITION", 0);
    set(&mut g3, "EQ_PEQ(1)", "PRMID_PATCH_EQ_PEQ_LOW_GAIN", 12);
    set(&mut g3, "EQ_EACH(2)", "PRMID_PATCH_EQ_EACH_SW", 1);
    set(&mut g3, "EQ_EACH(2)", "PRMID_PATCH_EQ_EACH_TYPE", 1);
    set(&mut g3, "EQ_EACH(2)", "PRMID_PATCH_EQ_EACH_POSITION", 1);
    set(&mut g3, "EQ_GE10(2)", "PRMID_PATCH_EQ_GE10_1kHz", -6);
    let vals = crate::app::sync_patch_for_test(g3);
    assert_eq!(vals[Params::eq(0, EqKey::On)], 1.0);
    assert_eq!(vals[Params::eq(0, EqKey::Kind)], 0.0);
    assert_eq!(vals[Params::eq(0, EqKey::Pre)], 1.0);
    assert_eq!(vals[Params::eq(0, EqKey::V(1))], 12.0);
    assert_eq!(vals[Params::eq(1, EqKey::On)], 1.0);
    assert_eq!(vals[Params::eq(1, EqKey::Kind)], 1.0);
    assert_eq!(vals[Params::eq(1, EqKey::Pre)], 0.0);
    assert_eq!(vals[Params::eq(1, EqKey::V(5))], -6.0);

    // EQ 2 switch & position helpers resolve for both models
    assert_eq!(
        crate::app::eq2_switch_ref(Model::Gen3).unwrap().param.prm,
        "PRMID_PATCH_EQ_EACH_SW"
    );
    assert_eq!(
        crate::app::eq2_pos_ref(Model::Gen3).unwrap().param.prm,
        "PRMID_PATCH_EQ_EACH_POSITION"
    );
    assert_eq!(
        crate::app::eq2_switch_ref(Model::Mk2).unwrap().param.prm,
        "PRM_EQ_SW"
    );
    assert_eq!(
        crate::app::eq2_pos_ref(Model::Mk2).unwrap().param.prm,
        "PRM_POSITION_EQ2"
    );

    // Gen 3 amp voicing mapping (including variation)
    for (amp_ty, var, want) in [
        (0, 0, 0.0), // ACOUSTIC
        (1, 0, 1.0), // CLEAN
        (1, 1, 2.0), // CLEAN VARIATION
        (2, 0, 2.0), // PUSHED
        (2, 1, 3.0), // PUSHED VARIATION
        (3, 0, 3.0), // CRUNCH
        (4, 0, 4.0), // LEAD
        (5, 0, 5.0), // BROWN
        (5, 1, 6.0), // BROWN VARIATION
    ] {
        let mut p3 = katana_core::Patch::new(Model::Gen3);
        set(&mut p3, "AMP", "PRMID_PATCH_AMP_TYPE", amp_ty);
        set(&mut p3, "AMP", "PRMID_PATCH_AMP_PREAMP_VARIATION", var);
        let v = crate::app::sync_patch_for_test(p3);
        assert_eq!(
            v[P::AmpVoicing as usize],
            want,
            "Gen 3 amp_ty={amp_ty} var={var}"
        );
    }

    // All 8 Gen 3 delay types map to haze_dsp::fx::DELAY_TYPES codes
    for (g3_ty, want) in [
        (0, 0.0),  // DIGITAL
        (1, 1.0),  // PAN
        (2, 2.0),  // STEREO
        (3, 7.0),  // ANALOG
        (4, 8.0),  // TAPE ECHO
        (5, 6.0),  // REVERSE
        (6, 9.0),  // MODULATE
        (7, 10.0), // SDE-3000
    ] {
        let mut p3 = katana_core::Patch::new(Model::Gen3);
        set(&mut p3, "DELAY(1)", "PRMID_PATCH_DELAY_TYPE", g3_ty);
        let v = crate::app::sync_patch_for_test(p3);
        assert_eq!(v[P::DelayType as usize], want, "Gen 3 delay type={g3_ty}");
    }

    // All 5 Gen 3 reverb types map to haze_dsp::fx::REVERB_TYPES codes
    for (g3_ty, want) in [
        (0, 4.0), // PLATE
        (1, 1.0), // ROOM
        (2, 3.0), // HALL
        (3, 5.0), // SPRING
        (4, 6.0), // MODULATE
    ] {
        let mut p3 = katana_core::Patch::new(Model::Gen3);
        set(&mut p3, "REVERB(1)", "PRMID_PATCH_REVERB_TYPE", g3_ty);
        let v = crate::app::sync_patch_for_test(p3);
        assert_eq!(v[P::ReverbType as usize], want, "Gen 3 reverb type={g3_ty}");
    }

    // Gen 3 effect types whose labels differ from MkII: the FX unit reads their settings
    let fx_patch = |label: &str, prms: &[(&'static str, i16)]| {
        let mut p3 = katana_core::Patch::new(Model::Gen3);
        set(&mut p3, "SW", "PRMID_PATCH_SW_FX_SW", 1);
        let ty = ParamRef::find_in(Model::Gen3, "FX(4)", Key::Prm("PRMID_PATCH_FX_TYPE")).unwrap();
        let t = (0..31)
            .find(|t| ty.param.label(*t) == Some(label))
            .expect(label);
        p3.set(ty, t);
        for &(prm, v) in prms {
            set(&mut p3, "FX_DETAIL(4)", prm, v);
        }
        crate::app::sync_patch_for_test(p3)
    };
    for (label, prm, raw, k, want) in [
        (
            "HEAVY OCT",
            "PRMID_PATCH_FX_DETAIL_HEAVYOCTAVE_1OCT_LEVEL",
            70,
            1,
            0.7,
        ),
        (
            "HEAVY OCT",
            "PRMID_PATCH_FX_DETAIL_HEAVYOCTAVE_DIRECT_MIX",
            40,
            4,
            0.4,
        ),
        (
            "PITCH SHIFT",
            "PRMID_PATCH_FX_DETAIL_PITCHSHIFT_LEVEL1",
            70,
            1,
            0.7,
        ),
        (
            "PITCH SHIFT",
            "PRMID_PATCH_FX_DETAIL_PITCHSHIFT_DIRECT_MIX",
            40,
            4,
            0.4,
        ),
        (
            "AC.GTR SIM",
            "PRMID_PATCH_FX_DETAIL_ACSIM_LEVEL",
            70,
            3,
            1.4,
        ),
        (
            "AC.PROCESS",
            "PRMID_PATCH_FX_DETAIL_ACPROCESS_LEVEL",
            70,
            3,
            1.4,
        ),
    ] {
        let v = fx_patch(label, &[(prm, raw)]);
        assert_eq!(v[Params::fx(1, EqKey::On)], 1.0, "{label}");
        let got = v[Params::fx(1, EqKey::V(k))];
        assert!((got - want).abs() < 1e-4, "{label} {prm}: {got}");
    }
    for (label, prm, kind, k) in [
        ("GEQ", "PRMID_PATCH_FX_DETAIL_GEQ_31Hz", 1.0, 0),
        ("PEQ", "PRMID_PATCH_FX_DETAIL_PEQ_LOW_GAIN", 0.0, 1),
    ] {
        let v = fx_patch(label, &[(prm, 5)]);
        assert_eq!(v[Params::eq(2, EqKey::On)], 1.0, "{label}");
        assert_eq!(v[Params::eq(2, EqKey::Kind)], kind, "{label}");
        assert_eq!(v[Params::eq(2, EqKey::V(k))], 5.0, "{label}");
    }

    // Gen 3 FX/COMP resolved through raw_node() on a non-default colour slot (FX slot 1 -> FX(5))
    let mut p3 = katana_core::Patch::new(Model::Gen3);
    set(&mut p3, "SW", "PRMID_PATCH_SW_FX_SW", 1);
    set(&mut p3, "COLOR", "PRMID_PATCH_COLOR_FX_COLOR", 1);
    set(&mut p3, "FX(5)", "PRMID_PATCH_FX_TYPE", 3); // COMP
    set(
        &mut p3,
        "FX_DETAIL(5)",
        "PRMID_PATCH_FX_DETAIL_COMP_SUSTAIN",
        60,
    );
    set(
        &mut p3,
        "FX_DETAIL(5)",
        "PRMID_PATCH_FX_DETAIL_COMP_ATTACK",
        40,
    );
    let v = crate::app::sync_patch_for_test(p3);
    assert_eq!(v[P::CompOn as usize], 1.0);
    assert_eq!(v[P::CompSlot as usize], 1.0);
    assert!((v[P::CompThreshDb as usize] - (-31.0)).abs() < 1e-4);
    assert!((v[P::CompAttackMs as usize] - 22.0).abs() < 1e-4);
}

fn starter_loudness(
    live: &haze_dsp::Params,
    pc: impl FnOnce(f32, &haze_dsp::Params) -> Vec<haze_dsp::Cmd>,
) -> f32 {
    use haze_dsp::filters::Biquad;
    let fs = 48000.0;
    let p = std::sync::Arc::new(haze_dsp::Params::default());
    for i in 0..haze_dsp::params::COUNT {
        p.set_i(i, live.get_i(i));
    }
    p.set(haze_dsp::P::Source, 1.0);
    let commands = pc(fs, &p);
    let (mut chain, mut handles) = haze_dsp::Chain::new(fs, p, Default::default(), None);
    for c in commands {
        assert!(handles.cmds.push(c).is_ok());
    }
    let mut out = vec![];
    let (silence, mut l, mut r) = ([0f32; 256], [0f32; 256], [0f32; 256]);
    while out.len() < (9.6 * fs) as usize * 2 {
        chain.process(&silence, &mut l, &mut r);
        out.extend(l.iter().zip(&r).flat_map(|(l, r)| [*l, *r]));
    }
    let skip = (0.5 * fs) as usize;
    let mut ms = 0f64;
    for ch in 0..2 {
        let (mut hs, mut hp) = (Biquad::new(), Biquad::new());
        hs.high_shelf(1681.0, 4.0, fs);
        hp.highpass(38.0, 0.5, fs);
        for (i, s) in out.iter().skip(ch).step_by(2).enumerate() {
            let k = hp.tick(hs.tick(*s));
            if i >= skip {
                ms += (k * k) as f64;
            }
        }
    }
    (-0.691 + 10.0 * (ms / (out.len() / 2 - skip) as f64).log10()) as f32
}
