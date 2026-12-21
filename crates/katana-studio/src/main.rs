//! Katana Studio — tone librarian & editor for BOSS KATANA MkII.
//!
//! `haze`                             GUI
//! `haze import <path>`      import .tsl file, folder of .tsl, or BTS `pref` dir
//! `haze import-windows`     find BOSS Tone Studio on mounted Windows partitions and import
//! `haze list`               print the library
//! `haze dump <tone>`        every parameter as BLOCK.PRM=value
//! `haze probe [tone]`       hardware check: connect, identity, channel names (audition with a tone)
//! `haze sysex-dump [port]`  read-only SysEx report of the amp on USB, for unsupported models
//! `haze import-ir <wav|dir>` copy cabinet IRs (e.g. a Tone3000 pack) into the IR library
//! `haze list-ir`            print the IR library
//! `haze tone3000 [--amp]`   pick an IR pack (or a NAM amp capture) on TONE3000 in the browser, download it into the library
//! `haze derive <base> <name> BLOCK.PRM=value…`  new tone from a copy of <base>, saved to the library
//! `haze dsp-render out.wav [s]` render the DI riff through the PC DSP chain
//! `haze dsp-probe [input]`  open the audio device muted for 3 s, report callback load
//! `haze dsp-probe --nam <file.nam|standard|lite|feather|nano> [input]`  the same with a NAM capture as the amp
//! `haze nam-bench [file.nam|size …]`  offline chain CPU at 48 kHz / 64 frames, modelled amp vs NAM captures
//! `haze dsp-devices`        list selectable audio inputs / outputs
//! `haze --png out.png [--tab N] [--hover X,Y] [--size WxH]`  render one frame offscreen (CPU renderer) for visual checks
//! `haze fixture <dir>`      write the fixed snapshot library to <dir>, for `--png` experiments
//! `haze snapshot-check <dir> [--update]`  render the fixed views against a fixture library, compare with goldens

// Windows: a GUI exe opens no console window; CLI subcommands attach to the caller's console.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod bench;
mod check;
mod eqcurve;
mod history;
mod irlib;
mod neck;
mod panel;
mod pcfx;
mod practice;
mod reentry;
mod snapshot;
mod t3k;
mod telemetry;
mod templates;
mod tone_cli;
#[cfg(test)]
mod uitest;
mod update;

use katana_core::Library;

slint::include_modules!();

/// GUI-subsystem exe started from cmd/PowerShell: print into that console. Skipped when the
/// parent already gave us handles (pipes from `snapshot-check`, redirects).
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
    };
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if !args.is_empty() {
        attach_console();
    }
    let root: std::path::PathBuf = std::env::var_os("KATANA_STUDIO_LIBRARY")
        .map(Into::into)
        .unwrap_or_else(Library::default_root);
    if args.first().is_some_and(|arg| arg == "tone") {
        std::process::exit(tone_cli::run(&root, &args[1..]));
    }
    if matches!(args.as_slice(), [arg] if matches!(arg.as_str(), "--help" | "-h" | "help")) {
        println!("Haze — BOSS KATANA tone editor\n\n  haze                  Open the editor\n  haze tone --help      Create and inspect tones\n  haze list             List library tones\n  haze import PATH      Import a TSL file or directory\n  haze dump NAME        Show raw tone parameters\n  haze probe            Check the amp connection");
        return;
    }
    let mut lib = match Library::open(&root) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Nie mogę otworzyć biblioteki {}: {e}", root.display());
            std::process::exit(1);
        }
    };
    match args.first().map(String::as_str) {
        Some("import") => {
            let Some(p) = args.get(1) else {
                return eprintln!("użycie: haze import <plik.tsl|folder>");
            };
            let p = std::path::Path::new(p);
            let r = if p.join("ID_LIST").exists() {
                lib.import_bts_pref_dir(p)
            } else {
                lib.import_tsl_file(p)
            };
            report(r);
        }
        Some("import-windows") => {
            let dirs = app::find_bts_dirs();
            if dirs.is_empty() {
                if cfg!(windows) {
                    eprintln!(
                        "Nie znaleziono biblioteki BOSS Tone Studio w %LOCALAPPDATA%\\Roland."
                    );
                } else if cfg!(target_os = "macos") {
                    eprintln!("Nie znaleziono BOSS Tone Studio w ~/Library/Application Support/Roland ani na zamontowanych woluminach (/Volumes).");
                } else {
                    eprintln!("Nie znaleziono BOSS Tone Studio na zamontowanych partycjach (/mnt, /media, /run/media).");
                }
                std::process::exit(2);
            }
            for d in dirs {
                println!("{}", d.display());
                report(lib.import_bts_pref_dir(&d));
            }
        }
        Some("list") => {
            for t in &lib.tones {
                let s = t.patch.summary();
                println!("{:<17} {:<18} {}", s.name, s.amp, t.origin);
            }
            println!(
                "— {} brzmień, {} setlist · {}",
                lib.tones.len(),
                lib.setlists.len(),
                lib.root().display()
            );
        }
        Some("fixture") => {
            // the library the snapshot views render against, kept on disk for `--png` experiments
            let dir = args.get(1).map_or("haze-fixture", String::as_str);
            match check::fixture(std::path::Path::new(dir)) {
                Ok(()) => println!("{dir}: fixture library ready (use KATANA_STUDIO_LIBRARY={dir} haze --png out.png)"),
                Err(e) => eprintln!("fixture: {e}"),
            }
        }
        Some("bench") => {
            std::env::set_var("KATANA_NO_DEVICE", "1");
            let (w, h) = args
                .get(1)
                .and_then(|v| v.split_once('x'))
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .unwrap_or((1440, 900));
            bench::run(lib, w, h);
        }
        Some("snapshot-check") => {
            let dir = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .map_or("crates/katana-studio/tests/golden", String::as_str);
            let ok = check::run(
                std::path::Path::new(dir),
                args.iter().any(|a| a == "--update"),
            );
            std::process::exit(if ok { 0 } else { 1 });
        }
        Some("--png") => {
            let out = args.get(1).cloned().unwrap_or_else(|| "haze.png".into());
            let tab = args
                .iter()
                .position(|a| a == "--tab")
                .and_then(|i| args.get(i + 1))
                .and_then(|t| t.parse().ok())
                .unwrap_or(-1);
            std::env::set_var("KATANA_NO_DEVICE", "1");
            let hover = args
                .iter()
                .position(|a| a == "--hover")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| {
                    let (x, y) = v.split_once(',')?;
                    Some((x.parse().ok()?, y.parse().ok()?))
                });
            let (w, h) = args
                .iter()
                .position(|a| a == "--size")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
                .unwrap_or((1600, 1000));
            snapshot::render(lib, &out, tab, hover, w, h);
        }
        Some("dsp-render") => {
            // offline render of the built-in DI riff through the PC chain (drive, cab, delay, reverb)
            let out = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| "haze-dsp.wav".into());
            let secs: f32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(9.6);
            let p = std::sync::Arc::new(haze_dsp::Params::default());
            use haze_dsp::P;
            for (k, v) in [
                (P::DriveOn, 1.0),
                (P::AmpVoicing, 3.0),
                (P::AmpGain, 0.6),
                (P::DelayOn, 1.0),
                (P::ReverbOn, 1.0),
                (P::ModOn, 1.0),
            ] {
                p.set(k, v);
            }
            let fs = 48000;
            let t = std::time::Instant::now();
            let buf = haze_dsp::render_offline(p, fs as f32, secs);
            let el = t.elapsed();
            match haze_dsp::write_wav(std::path::Path::new(&out), fs, &buf) {
                Ok(()) => println!(
                    "{out}: {secs} s, rendered in {:.0} ms",
                    el.as_secs_f32() * 1000.0
                ),
                Err(e) => eprintln!("{e}"),
            }
        }
        Some("dsp-devices") => {
            for (k, inp) in [("wejścia", true), ("wyjścia", false)] {
                println!("{k}:");
                for d in haze_dsp::list_devices(inp) {
                    println!(
                        "  {:<28} {}{}{}",
                        d.id,
                        d.label,
                        if d.mic { "  [mikrofon?]" } else { "" },
                        if d.busy { "  [zajęte]" } else { "" }
                    );
                }
            }
        }
        Some("dsp-probe") => {
            // open the real audio device for 3 s with the output muted: proves cpal I/O + load.
            // `--nam file.nam` (or `--nam standard|lite|feather|nano`): with a NAM capture as the amp
            let mut rest: Vec<String> = args[1..].to_vec();
            let nam = rest.iter().position(|a| a == "--nam").map(|i| {
                rest.remove(i);
                if i < rest.len() {
                    rest.remove(i)
                } else {
                    "standard".into()
                }
            });
            let p = std::sync::Arc::new(haze_dsp::Params::default());
            p.set(haze_dsp::P::Source, 1.0);
            p.set(haze_dsp::P::OutGainDb, -120.0);
            let cfg = haze_dsp::Config {
                input: rest.first().cloned(),
                ..Default::default()
            };
            match haze_dsp::Engine::start(p.clone(), &cfg) {
                Ok(mut e) => {
                    if let Some(spec) = &nam {
                        match nam_model(spec, e.fs()) {
                            Ok(a) => {
                                println!(
                                    "NAM: {} ({}, {} MAC/sample)",
                                    a.name, a.model.architecture, a.model.macs
                                );
                                e.send(haze_dsp::Cmd::SetNam(Some(Box::new(a))));
                                p.set(haze_dsp::P::NamOn, 1.0);
                            }
                            Err(err) => eprintln!("NAM: {err}"),
                        }
                    }
                    println!("{:?}", e.info);
                    let mut worst = 0f32;
                    for _ in 0..30 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        worst = worst.max(e.load());
                    }
                    println!(
                        "callback load peak {:.1}%, xruns {}",
                        worst * 100.0,
                        e.meters.xruns.load(std::sync::atomic::Ordering::Relaxed)
                    );
                }
                Err(e) => eprintln!("engine: {e}"),
            }
        }
        Some("nam-bench") => {
            // offline: the whole chain at 48 kHz in 64-frame callbacks, modelled amp vs captures
            let (fs, block, secs) = (48000.0, 64, 5.0);
            let budget = block as f64 / fs as f64;
            // best of three runs: other load on the machine only ever adds time
            let best = |f: &dyn Fn() -> (f64, f64)| {
                (0..3)
                    .map(|_| f())
                    .fold((f64::MAX, 0.0), |a, b| if b.0 < a.0 { b } else { a })
            };
            let base = best(&|| haze_dsp::nam::bench_chain(None, fs, block, secs));
            println!(
                "48 kHz, {block} frames ({:.3} ms per callback), best of 3 × {secs} s of audio",
                budget * 1e3
            );
            let row = |name: &str, macs: usize, (cpu, audio): (f64, f64)| {
                println!(
                    "{name:<28} {macs:>6} MAC/sample  {:>7.1} µs/callback  {:>5.1} % of one core",
                    cpu / (audio / budget) * 1e6,
                    cpu / audio * 100.0
                )
            };
            row("modelled amp (no NAM)", 0, base);
            let specs: Vec<String> = if args.len() > 1 {
                args[1..].to_vec()
            } else {
                ["standard", "lite", "feather", "nano"]
                    .map(String::from)
                    .to_vec()
            };
            for spec in specs {
                match nam_model(&spec, fs) {
                    Ok(_) => {
                        let load = || nam_model(&spec, fs).expect("loaded once already");
                        let a = load();
                        let (name, macs) = (
                            format!("{} ({})", a.name, a.model.architecture),
                            a.model.macs,
                        );
                        row(
                            &name,
                            macs,
                            best(&|| haze_dsp::nam::bench_chain(Some(load()), fs, block, secs)),
                        );
                    }
                    Err(e) => eprintln!("{spec}: {e}"),
                }
            }
        }
        Some("probe") => probe(&lib, args.get(1).map(String::as_str)),
        Some("sysex-dump") => {
            // read-only report of an amp Haze does not know yet (Mk1, Gen 3), for a GitHub issue
            let port = args.get(1).map(String::as_str);
            match katana_midi::sysex_dump(port, std::time::Duration::from_secs(8)) {
                Ok(txt) => {
                    let out = std::path::Path::new("haze-sysex-dump.txt");
                    match std::fs::write(out, &txt) {
                        Ok(()) => println!(
                            "{txt}\nzapisane: {} (dołącz do zgłoszenia na GitHubie)",
                            out.display()
                        ),
                        Err(e) => println!("{txt}\nnie mogę zapisać {}: {e}", out.display()),
                    }
                }
                Err(e) => {
                    eprintln!("sysex-dump: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("import-ir") => {
            let Some(p) = args.get(1) else {
                return eprintln!("użycie: haze import-ir <plik.wav|folder>");
            };
            match irlib::import(lib.root(), std::path::Path::new(p)) {
                Ok(v) => println!(
                    "IR w bibliotece: {} · {}",
                    v.len(),
                    irlib::dir(lib.root()).display()
                ),
                Err(e) => {
                    eprintln!("błąd importu IR: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("list-ir") => {
            let all = irlib::list(lib.root());
            for p in &all {
                println!("{}", irlib::label(p));
            }
            println!("— {} IR · {}", all.len(), irlib::dir(lib.root()).display());
        }
        Some("tone3000") => {
            // the same pick as the GUI's TONE3000 button, without the GUI
            let Some(id) = t3k::client_id(lib.root()) else {
                eprintln!("brak klucza TONE3000: wpisz go w aplikacji (przycisk TONE3000) albo ustaw HAZE_T3K_CLIENT_ID");
                std::process::exit(2);
            };
            // `haze tone3000 --amp`: a NAM amp capture instead of an IR pack
            let amp = args.iter().any(|a| a == "--amp");
            let (dir, kind) = if amp {
                (irlib::nam_dir(lib.root()), t3k::Kind::Nam)
            } else {
                (irlib::dir(lib.root()), t3k::Kind::Ir)
            };
            match t3k::pick(&dir, &id, kind, &|m| eprintln!("{m}")) {
                Ok(p) => {
                    println!("{}", p.credit.line());
                    for f in &p.files {
                        println!("  {}", f.display());
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        Some("dump") => {
            let Some(q) = args.get(1) else {
                return eprintln!("użycie: haze dump <brzmienie>");
            };
            dump(&find_tone(&lib, q).patch);
        }
        Some("derive") => {
            let (Some(base), Some(name)) = (args.get(1), args.get(2)) else {
                return eprintln!(
                    "użycie: haze derive <bazowe brzmienie> <nowa nazwa> BLOK.PRM=wartość…"
                );
            };
            derive(&mut lib, base, name, &args[3..]);
        }
        Some(other) if other != "--gui" => {
            eprintln!("nieznana komenda: {other}");
            std::process::exit(2);
        }
        _ => run_gui(lib),
    }
}

/// `haze probe [tone]`: hardware check without the GUI. Connects, prints the channel names and
/// the temporary patch; with a tone name, auditions it (temporary area only, nothing stored)
/// and reads the temporary patch back to prove the amp took it.
fn probe(lib: &Library, tone: Option<&str>) {
    use katana_midi::{Cmd, Device, Event};
    use std::time::Duration;
    let (tx, rx) = std::sync::mpsc::channel();
    let dev = Device::spawn(move |e| {
        let _ = tx.send(e);
    });
    let wait = |what: &str, f: &mut dyn FnMut(&Event) -> bool| loop {
        match rx.recv_timeout(Duration::from_secs(8)) {
            Ok(e) => {
                if let Event::Error(m) | Event::Disconnected(m) = &e {
                    eprintln!("BŁĄD: {m}");
                    std::process::exit(1);
                }
                if f(&e) {
                    return e;
                }
            }
            Err(_) => {
                eprintln!("BŁĄD: brak odpowiedzi ({what})");
                std::process::exit(1);
            }
        }
    };
    dev.send(Cmd::Connect);
    if let Event::Connected {
        port,
        identity,
        model,
    } = wait("połączenie", &mut |e| {
        matches!(e, Event::Connected { .. })
    }) {
        println!("połączono: {port} · {} · {}", identity.hex(), model.label());
    }
    if let Event::SlotNames(n) = wait("nazwy kanałów", &mut |e| matches!(e, Event::SlotNames(_)))
    {
        println!("kanały: {}", n.join(" | "));
    }
    if let Event::TempPatch(p) = wait("bufor", &mut |e| matches!(e, Event::TempPatch(_))) {
        println!("gra teraz: {}", p.name());
    }
    let Some(q) = tone else { return };
    let q = q.to_lowercase();
    let Some(t) = lib
        .tones
        .iter()
        .find(|t| t.name.to_lowercase().contains(&q))
    else {
        eprintln!("nie ma brzmienia „{q}”");
        std::process::exit(2);
    };
    let t0 = std::time::Instant::now();
    dev.send(Cmd::Audition(Box::new(t.patch.clone())));
    // experiment hooks (KATANA_PROBE=twice | poke:REL=VAL)
    match std::env::var("KATANA_PROBE").as_deref() {
        Ok("twice") => {
            std::thread::sleep(Duration::from_millis(80));
            dev.send(Cmd::Audition(Box::new(t.patch.clone())));
        }
        Ok(s) if s.starts_with("poke:") => {
            let (r, v) = s[5..].split_once('=').unwrap();
            std::thread::sleep(Duration::from_millis(300));
            dev.send(Cmd::Param {
                rel: r.parse().unwrap(),
                data: vec![v.parse().unwrap()],
            });
        }
        _ => {}
    }
    dev.send(Cmd::ReadTemp);
    if let Event::TempPatch(p) = wait("odczyt po wysłaniu", &mut |e| {
        matches!(e, Event::TempPatch(_))
    }) {
        let same = p.same_sound(&t.patch);
        println!(
            "wysłano: {} · wzmacniacz gra: {} · zgodne bajt w bajt: {} · {:?}",
            t.name,
            p.name(),
            same,
            t0.elapsed()
        );
        if !same {
            for i in 0..p.defs().len().min(t.patch.defs().len()) {
                if p.block(i) != t.patch.block(i) {
                    let b = &p.defs()[i];
                    let diffs: Vec<String> = p
                        .block(i)
                        .iter()
                        .zip(t.patch.block(i))
                        .enumerate()
                        .filter(|(_, (a, b))| a != b)
                        .map(|(o, (a, s))| {
                            let n = b
                                .params
                                .iter()
                                .find(|d| d.off as usize == o)
                                .map_or("?", |d| d.name);
                            format!("{o}:{n} wysł={s} jest={a}")
                        })
                        .collect();
                    println!("  {} ({} B): {}", b.key, diffs.len(), diffs.join(", "));
                }
            }
        }
    }
    dev.send(Cmd::Shutdown);
    std::thread::sleep(Duration::from_millis(100));
}

fn find_tone<'a>(lib: &'a Library, q: &str) -> &'a katana_core::library::Tone {
    let q = q.to_lowercase();
    let exact = lib.tones.iter().find(|t| t.name.to_lowercase() == q);
    exact
        .or_else(|| {
            lib.tones
                .iter()
                .find(|t| t.name.to_lowercase().contains(&q))
        })
        .unwrap_or_else(|| {
            eprintln!("nie ma brzmienia „{q}”");
            std::process::exit(2);
        })
}

/// Every parameter of a patch as BLOCK.PRM=value (label for lists), the syntax `derive` takes.
fn dump(p: &katana_core::Patch) {
    use katana_core::map::ParamRef;
    for (b, bd) in p.defs().iter().enumerate() {
        for d in bd.params.iter().filter(|d| !d.prm.is_empty()) {
            let v = p.get(ParamRef {
                model: p.model(),
                block: b,
                param: d,
            });
            let l = d.label(v).map(|l| format!("  ({l})")).unwrap_or_default();
            println!(
                "{}.{}={v}{l}   [{}..{}] {}",
                bd.key, d.prm, d.min, d.max, d.name
            );
        }
    }
}

/// New tone = copy of `base` with BLOCK.PRM=value changes, saved to the library.
fn derive(lib: &mut Library, base: &str, name: &str, sets: &[String]) {
    use katana_core::map::ParamRef;
    let mut p = find_tone(lib, base).patch.clone();
    let model = p.model();
    for kv in sets {
        let Some((k, v)) = kv.split_once('=') else {
            return eprintln!("zły zapis: {kv}");
        };
        let Some((bk, prm)) = k.split_once('.') else {
            return eprintln!("zły klucz: {k}");
        };
        let found = model
            .blocks()
            .iter()
            .enumerate()
            .find(|(_, b)| b.key == bk)
            .and_then(|(b, bd)| {
                bd.params.iter().find(|d| d.prm == prm).map(|d| ParamRef {
                    model,
                    block: b,
                    param: d,
                })
            });
        let Some(r) = found else {
            return eprintln!("nie ma parametru {k}");
        };
        let v: i16 = match v.parse() {
            Ok(n) => n,
            Err(_) => match r
                .param
                .labels
                .iter()
                .find(|(_, l)| l.eq_ignore_ascii_case(v))
            {
                Some((n, _)) => *n,
                None => return eprintln!("zła wartość {kv}"),
            },
        };
        if v < r.param.min || v > r.param.max {
            return eprintln!("{k}={v} poza zakresem {}..{}", r.param.min, r.param.max);
        }
        p.set(r, v);
    }
    p.set_name(name);
    match lib.add_patch(p, "Haze", "") {
        Ok((id, true)) => println!("zapisane: {name} ({id})"),
        Ok((id, false)) => println!("już jest w bibliotece: {id}"),
        Err(e) => eprintln!("błąd zapisu: {e}"),
    }
}

fn report(r: std::io::Result<katana_core::library::ImportReport>) {
    match r {
        Ok(r) => println!(
            "setlisty: {} (pominięte puste: {}) · patche: {} · nowe brzmienia: {} · duplikaty scalone: {}",
            r.setlists, r.skipped_setlists, r.patches, r.new_tones, r.duplicates
        ),
        Err(e) => {
            eprintln!("błąd importu: {e}");
            std::process::exit(1);
        }
    }
}

fn run_gui(lib: Library) {
    let ui = MainWindow::new().expect("create window");
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    // Wayland app_id / X11 WM_CLASS: matches haze.desktop, so the compositor and launchers show
    // the icon. Only after the window exists: before that there is no Slint context to hold it,
    // and the call is silently dropped. The native window is created on show, which reads it.
    if let Err(e) = slint::set_xdg_app_id("haze") {
        eprintln!("app_id: {e}");
    }
    app::App::install(&ui, lib);
    // the window only, never `--png` or a CLI command
    app::start_telemetry();
    app::start_update_check();
    let _drive = std::env::var_os("HAZE_DRIVE").map(|_| bench::drive_live(&ui));
    ui.run().expect("event loop");
    app::shutdown();
}

/// A `.nam` file, or a synthetic WaveNet of a NAM size name (random weights, same cost).
fn nam_model(spec: &str, fs: f32) -> Result<haze_dsp::nam::NamAmp, String> {
    let ch = match spec {
        "standard" => 16,
        "lite" => 12,
        "feather" => 8,
        "nano" => 4,
        path => return haze_dsp::nam::NamAmp::load(std::path::Path::new(path), fs),
    };
    let m = haze_dsp::nam::NamModel::parse(haze_dsp::nam::synth_wavenet(ch, 1).as_bytes())?;
    haze_dsp::nam::NamAmp::from_model(m, fs, format!("WaveNet {spec}"))
}
