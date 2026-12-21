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
    ui.invoke_page_picked(5);
    ui.set_show_rack(true);
    let rack = |op: &str, i, v| ui.invoke_rack_action(op.into(), i, v);
    let delay = |i| ui.get_rack_rows().row_data(i).unwrap();
    let time = |i| delay(i).a.value;
    rack("add", 0, 0);
    rack("copy", 0, 0);
    rack("a", 1, 640);
    rack("model", 1, 1);
    rack("up", 1, 0);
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
    // Drag the third row by its handle, across both earlier effects.
    {
        use slint::platform::{PointerEventButton, WindowEvent};
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|_| {});
        let start = slint::LogicalPosition::new(54.0, 583.0);
        let end = slint::LogicalPosition::new(54.0, 363.0);
        window.dispatch_event(WindowEvent::PointerMoved { position: start });
        window.dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerMoved { position: end });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: end,
            button: PointerEventButton::Left,
        });
    }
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
    cab("invert", 0);
    cab("solo", 2);
    let m = ui.get_cab_mix();
    assert!(m.on && m.invert && !m.missing);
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
    rack("down", 0, 0);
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
        let mut rows = vec![];
        for (i, t) in crate::templates::TEMPLATES.iter().enumerate() {
            ui.invoke_template_use(i as i32);
            rows.push((t.name, t.style, starter_loudness(&crate::app::dsp_params())));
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
    ui.invoke_drum_cell(0, 1, -1);
    assert_eq!(cell(0, 1), 0, "presets do not edit");
    ui.invoke_user_slot_picked(1);
    assert_eq!(ui.get_drum_pattern(), haze_dsp::practice::USER as i32);
    assert_eq!(ui.get_user_slot(), 1);
    assert!((0..16).all(|st| cell(0, st) == 0), "U2 starts empty");
    assert!(!ui.get_user_slot_used());
    ui.invoke_drum_cell(0, 2, -1);
    ui.invoke_drum_cell(0, 2, -1);
    assert_eq!(cell(0, 2), 3, "rest → normal → accent");
    assert!(ui.get_user_slot_used());
    ui.invoke_drum_cell(0, 2, 0);
    assert_eq!(cell(0, 2), 0, "right-click clears");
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

    drop(ui);
    let _ = std::fs::remove_dir_all(&root);
}

/// K-weighted loudness (LUFS-like, ungated) of the DI riff through a copy of the engine params.
fn starter_loudness(live: &haze_dsp::Params) -> f32 {
    use haze_dsp::filters::Biquad;
    let fs = 48000.0;
    let p = std::sync::Arc::new(haze_dsp::Params::default());
    for i in 0..haze_dsp::params::COUNT {
        p.set_i(i, live.get_i(i));
    }
    let out = haze_dsp::render_offline(p, fs, 9.6);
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
