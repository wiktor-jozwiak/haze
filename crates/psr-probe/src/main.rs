//! psr-probe: what a Yamaha PSR-E473 sends over MIDI, and which standard messages it obeys.
//! Stage 0 of Haze Keys.

mod decode;
mod tests_out;

use decode::{hex, is_noise, Decoder};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::fs::File;
use std::io::Write as _;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tests_out::{silence, Step, Test, TESTS};

const HELP: &str = "\
psr-probe: podgląd i test MIDI klawiszy Yamaha PSR-E473

  psr-probe list                     porty MIDI
  psr-probe monitor                  pokazuj, co wysyłają klawisze (Enter kończy)
      --seconds N                    zakończ po N sekundach
      --log PLIK                     zapisz też do nowego pliku
      --all                          pokazuj też zegar i active sensing
  psr-probe test                     lista testów wysyłania
  psr-probe test NAZWA               zagraj test
      --channel 1..16                kanał MIDI (domyślnie 16)
  psr-probe identity                 zapytaj o tożsamość (nic nie zmienia)
  psr-probe silence                  wycisz wszystkie kanały
  psr-probe local                    test: klawiatura bez własnego dźwięku, nuty odsyła komputer
  psr-probe local-on                 włącz z powrotem własny dźwięk klawiatury

  --port TEKST                       fragment nazwy portu (domyślnie \"Digital Keyboard\")

Test gra dwie nuty i zmienia jedną rzecz między nimi. Potem ustawia na tym kanale wartość
domyślną General MIDI, bo poprzedniej nie da się odczytać.";

/// USB name of the PSR-E473 (0499:1710).
const PORT: &str = "Digital Keyboard";

/// No message for this long, not even active sensing: the keyboard is off or unplugged.
const LOST: Duration = Duration::from_secs(1);

type Res<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Debug, PartialEq)]
struct Opts {
    words: Vec<String>,
    port: String,
    seconds: Option<u64>,
    log: Option<String>,
    all: bool,
    /// 0..=15
    channel: u8,
}

fn parse(args: impl Iterator<Item = String>) -> Res<Opts> {
    let mut o = Opts {
        words: vec![],
        port: PORT.into(),
        seconds: None,
        log: None,
        all: false,
        channel: 15,
    };
    let mut args = args;
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a}: brak wartości"));
        match a.as_str() {
            "--port" => o.port = value()?,
            "--seconds" => {
                let v = value()?;
                o.seconds = Some(
                    v.parse()
                        .map_err(|_| format!("--seconds: zła liczba {v}"))?,
                );
            }
            "--log" => o.log = Some(value()?),
            "--all" => o.all = true,
            "--channel" => {
                let v = value()?;
                o.channel = match v.parse::<u8>() {
                    Ok(c @ 1..=16) => c - 1,
                    _ => return Err(format!("--channel: {v}, a ma być 1..16")),
                };
            }
            _ if a.starts_with('-') => return Err(format!("nieznana opcja {a}")),
            _ => o.words.push(a),
        }
    }
    Ok(o)
}

/// The single port whose name contains `want`; more than one is an error, not a guess.
fn pick<P>(ports: Vec<(String, P)>, want: &str) -> Res<(String, P)> {
    let w = want.to_lowercase();
    let mut hit: Vec<_> = ports
        .into_iter()
        .filter(|(n, _)| n.to_lowercase().contains(&w))
        .collect();
    match hit.len() {
        0 => Err(format!(
            "nie ma portu MIDI \"{want}\"; sprawdź `psr-probe list`"
        )),
        1 => Ok(hit.remove(0)),
        _ => Err(format!(
            "kilka portów pasuje do \"{want}\", zawęź przez --port: {}",
            hit.iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

enum Msg {
    /// microseconds, bytes
    Midi(u64, Vec<u8>),
    Quit,
}

fn open_in(want: &str, tx: Sender<Msg>) -> Res<(String, MidiInputConnection<()>)> {
    let mut c = MidiInput::new("psr-probe").map_err(err)?;
    c.ignore(Ignore::None);
    let ports = c
        .ports()
        .into_iter()
        .filter_map(|p| Some((c.port_name(&p).ok()?, p)))
        .collect();
    let (name, port) = pick(ports, want)?;
    let conn = c
        .connect(
            &port,
            "psr-probe-in",
            move |t, m, _| {
                let _ = tx.send(Msg::Midi(t, m.to_vec()));
            },
            (),
        )
        .map_err(err)?;
    Ok((name, conn))
}

fn open_out(want: &str) -> Res<(String, MidiOutputConnection)> {
    let c = MidiOutput::new("psr-probe").map_err(err)?;
    let ports = c
        .ports()
        .into_iter()
        .filter_map(|p| Some((c.port_name(&p).ok()?, p)))
        .collect();
    let (name, port) = pick(ports, want)?;
    Ok((name, c.connect(&port, "psr-probe-out").map_err(err)?))
}

fn list() -> Res<()> {
    let i = MidiInput::new("psr-probe").map_err(err)?;
    println!("Wejścia:");
    for p in i.ports() {
        println!("  {}", i.port_name(&p).unwrap_or_default());
    }
    let o = MidiOutput::new("psr-probe").map_err(err)?;
    println!("Wyjścia:");
    for p in o.ports() {
        println!("  {}", o.port_name(&p).unwrap_or_default());
    }
    Ok(())
}

fn monitor(o: &Opts) -> Res<()> {
    let (tx, rx) = channel();
    let (name, conn) = open_in(&o.port, tx.clone())?;
    let mut conn = Some(conn);
    let midi_tx = tx.clone();
    // create_new: an earlier capture is never overwritten
    let mut log = match &o.log {
        Some(p) => Some(File::create_new(p).map_err(|e| format!("{p}: {e}"))?),
        None => None,
    };
    let mut line = |s: String| -> Res<()> {
        println!("{s}");
        if let Some(f) = &mut log {
            writeln!(f, "{s}").map_err(err)?;
        }
        Ok(())
    };
    line(format!("# {name}"))?;
    eprintln!("Słucham. Enter kończy.");
    std::thread::spawn(move || {
        let mut s = String::new();
        // 0 bytes: stdin is closed (no terminal), not an Enter
        if std::io::stdin().read_line(&mut s).is_ok_and(|n| n > 0) {
            let _ = tx.send(Msg::Quit);
        }
    });

    let end = o
        .seconds
        .and_then(|s| Instant::now().checked_add(Duration::from_secs(s)));
    let mut d = Decoder::default();
    let started = Instant::now();
    // (MIDI time, our time) at the first message of this connection
    let mut base = None;
    // the keyboard sends active sensing 5 times a second, so once it has, silence means it is gone
    let mut sensing = false;
    loop {
        if conn.is_none() {
            if let Ok((name, c)) = open_in(&o.port, midi_tx.clone()) {
                conn = Some(c);
                line(format!("# połączono ponownie: {name}"))?;
            }
        }
        let quiet = (sensing || conn.is_none()).then_some(LOST);
        let left = end.map(|e| e.saturating_duration_since(Instant::now()));
        let msg = match (quiet, left) {
            (None, None) => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            (a, b) => rx.recv_timeout(a.into_iter().chain(b).min().unwrap_or(LOST)),
        };
        let (t, m) = match msg {
            Ok(Msg::Midi(t, m)) => (t, m),
            Ok(Msg::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if end.is_some_and(|e| Instant::now() >= e) {
                    break;
                }
                if conn.take().is_some() {
                    line("# klawisze zamilkły: odłączone albo wyłączone".into())?;
                }
                (sensing, base) = (false, None);
                continue;
            }
        };
        sensing |= m.first() == Some(&0xFE);
        let (t0, at0) = *base.get_or_insert_with(|| (t, started.elapsed()));
        let text = d.read(&m);
        if o.all || !is_noise(&m) {
            let at = at0.as_secs_f64() + t.saturating_sub(t0) as f64 / 1e6;
            line(format!("{at:9.3}  {text:<44} | {}", hex(&m)))?;
        }
    }
    line("# razem".into())?;
    if d.summary().next().is_none() {
        line("#   nic nie przyszło".into())?;
    }
    for (k, n) in d.summary() {
        line(format!("# {n:6}  {k}"))?;
    }
    Ok(())
}

fn test(o: &Opts) -> Res<()> {
    let Some(name) = o.words.get(1) else {
        for t in TESTS {
            println!("  {:<12} {}", t.name, t.expect);
        }
        return Ok(());
    };
    let t = Test::find(name).ok_or(format!("nie ma testu {name}; lista: `psr-probe test`"))?;
    let (port, mut out) = open_out(&o.port)?;
    println!("{port}, kanał {}", o.channel + 1);
    println!("Oczekiwane: {}", t.expect);
    let mut result = Ok(());
    for s in t.steps(o.channel) {
        match s {
            Step::WaitMs(ms) => std::thread::sleep(Duration::from_millis(ms)),
            Step::Send(m) => {
                println!("  > {}", hex(&m));
                // carry on after an error: the note-off and the restore still have to go out
                if let Err(e) = out.send(&m) {
                    result = Err(err(e));
                }
            }
        }
    }
    result
}

fn identity(o: &Opts) -> Res<()> {
    let (tx, rx) = channel();
    let (_, _in) = open_in(&o.port, tx)?;
    let (_, mut out) = open_out(&o.port)?;
    let ask = [0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7];
    // the first request after a pause sometimes gets no reply
    for _ in 0..3 {
        println!("> {}", hex(&ask));
        out.send(&ask).map_err(err)?;
        let end = Instant::now() + Duration::from_secs(1);
        while let Ok(Msg::Midi(_, m)) =
            rx.recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            if m.first() == Some(&0xF0) {
                println!("< {}", hex(&m));
                return Ok(());
            }
        }
    }
    println!("brak odpowiedzi na 3 zapytania");
    Ok(())
}

/// Local Control (CC 122) on every channel.
fn local_control(out: &mut MidiOutputConnection, on: bool) -> Res<()> {
    let mut result = Ok(());
    for ch in 0..16 {
        if let Err(e) = out.send(&[0xB0 | ch, 122, if on { 127 } else { 0 }]) {
            result = Err(err(e));
        }
    }
    result
}

/// Channel 16: far from the channels the keyboard itself plays on.
const ECHO: u8 = 15;

/// What to send back for a key played on channel 1; anything else gets no echo.
fn echo(m: &[u8]) -> Option<[u8; 3]> {
    match m {
        [0x80 | 0x90, n, v] => Some([m[0] | ECHO, *n, *v]),
        _ => None,
    }
}

/// Can the computer choose the voice under the player's fingers? Local Control off, notes sent
/// back on another channel. Always ends with Local Control on.
fn local(o: &Opts) -> Res<()> {
    let (tx, rx) = channel();
    let (_, _in) = open_in(&o.port, tx)?;
    let (_, mut out) = open_out(&o.port)?;
    let phases = local_phases(&rx, &mut out);
    let back = local_control(&mut out, true);
    let quiet = silence().iter().try_for_each(|m| out.send(m).map_err(err));
    println!("własny dźwięk klawiatury włączony");
    phases.and(back).and(quiet)
}

fn local_phases(rx: &Receiver<Msg>, out: &mut MidiOutputConnection) -> Res<()> {
    const PRESSES: usize = 4;
    let started = Instant::now();
    let say = |s: &str| println!("{:9.3}  {s}", started.elapsed().as_secs_f64());
    for (i, name) in [
        "zwykły dźwięk",
        "bez własnego dźwięku",
        "odsyłane jako organy",
    ]
    .iter()
    .enumerate()
    {
        match i {
            1 => local_control(out, false)?,
            2 => {
                for m in [
                    &[0xB0 | ECHO, 0, 0][..],
                    &[0xB0 | ECHO, 32, 112],
                    &[0xC0 | ECHO, 16],
                ] {
                    out.send(m).map_err(err)?;
                }
            }
            _ => {}
        }
        say(&format!("# faza {}: {name}", i + 1));
        let end = Instant::now() + Duration::from_secs(150);
        let (mut held, mut done) = (0usize, 0);
        while done < PRESSES || held > 0 {
            let left = end.saturating_duration_since(Instant::now());
            let Ok(msg) = rx.recv_timeout(left) else {
                return Err("nikt nie gra, koniec czasu".into());
            };
            let Msg::Midi(_, m) = msg else { continue };
            let Some(e) = echo(&m) else { continue };
            if i == 2 {
                out.send(&e).map_err(err)?;
            }
            if e[0] & 0xF0 == 0x90 && e[2] > 0 {
                held += 1;
                say(&format!("nuta {} vel {}", decode::note_name(e[1]), e[2]));
            } else {
                held = held.saturating_sub(1);
                done += 1;
            }
        }
        // let the last note ring out before the next change
        std::thread::sleep(Duration::from_millis(400));
    }
    Ok(())
}

fn run() -> Res<()> {
    let o = parse(std::env::args().skip(1))?;
    match o.words.first().map(String::as_str) {
        Some("list") => list(),
        Some("monitor") => monitor(&o),
        Some("test") => test(&o),
        Some("identity") => identity(&o),
        Some("local") => local(&o),
        Some("local-on") => local_control(&mut open_out(&o.port)?.1, true),
        Some("silence") => {
            let (_, mut out) = open_out(&o.port)?;
            silence().iter().try_for_each(|m| out.send(m).map_err(err))
        }
        None | Some("help") => {
            println!("{HELP}");
            Ok(())
        }
        Some(x) => Err(format!("nieznane polecenie {x}\n\n{HELP}")),
    }
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return;
    }
    if let Err(e) = run() {
        eprintln!("psr-probe: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Res<Opts> {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn channels_are_one_based_for_people() {
        assert_eq!(p("test note").unwrap().channel, 15);
        assert_eq!(p("test note --channel 1").unwrap().channel, 0);
        assert!(p("test note --channel 0").is_err());
        assert!(p("test note --channel 17").is_err());
    }

    #[test]
    fn only_keys_of_channel_one_are_echoed_and_never_back_to_it() {
        assert_eq!(echo(&[0x90, 60, 80]), Some([0x9F, 60, 80]));
        assert_eq!(echo(&[0x80, 60, 0]), Some([0x8F, 60, 0]));
        // the echo itself, the second layer, controllers
        assert_eq!(echo(&[0x9F, 60, 80]), None);
        assert_eq!(echo(&[0x91, 60, 80]), None);
        assert_eq!(echo(&[0xB0, 7, 80]), None);
        assert_eq!(echo(&[0xF8]), None);
    }

    #[test]
    fn bad_options_are_refused() {
        assert!(p("monitor --second 3").is_err());
        assert!(p("monitor --seconds").is_err());
        assert!(p("monitor --seconds x").is_err());
    }

    #[test]
    fn an_ambiguous_port_is_not_guessed() {
        let ports = || vec![("Digital Keyboard A".to_string(), 1), ("KATANA".into(), 2)];
        assert_eq!(pick(ports(), "digital keyboard").unwrap().1, 1);
        assert!(pick(ports(), "a").is_err());
        assert!(pick(ports(), "none").is_err());
    }
}
