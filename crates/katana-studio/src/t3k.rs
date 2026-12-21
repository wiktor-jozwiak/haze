//! TONE3000 cabinet IRs and NAM amp captures, through TONE3000's own picker ("Select flow",
//! OAuth 2.0 + PKCE S256).
//!
//! Amps: `format=nam&gears=amp_amp-cab&architecture=2`. Haze plays A2 captures (a
//! SlimmableContainer, played by its largest submodel) as well as A1 WaveNet and LSTM
//! (`haze_dsp::nam`). The API takes one architecture, so the picker shows only tones with at
//! least one A2 model, and the model list asks for A2 too.
//!
//! One click: the system browser opens TONE3000's IR browser (`format=ir`); the user signs in
//! there and picks a tone; TONE3000 redirects to a loopback listener here with a code and the
//! tone id. The code is exchanged for a token, the tone's IR files are downloaded one by one
//! into the IR library, each with a `.t3k.json` note of title, creator and license (the terms
//! require keeping them). The token is used for that one pick and dropped: nothing is stored,
//! and there is no traffic other than this.
//!
//! Needs a publishable key (`client_id`) from tone3000.com/settings, with
//! [`REDIRECT_URI`] registered there: `HAZE_T3K_CLIENT_ID` at build time or at run time.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const API: &str = "https://www.tone3000.com/api/v1";
const PORT: u16 = 47823;
pub const REDIRECT_URI: &str = "http://127.0.0.1:47823/tone3000";
/// The picker waits this long for the user; the listener then gives the port back.
const PICK_TIMEOUT: Duration = Duration::from_secs(600);
/// An IR is tens of KB, a NAM capture a few hundred; anything this big is neither.
const MAX_FILE: u64 = 8 << 20;

/// What a pick brings: cabinet IRs (.wav) or amp captures (.nam).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Ir,
    Nam,
}

impl Kind {
    fn ext(self) -> &'static str {
        match self {
            Kind::Ir => "wav",
            Kind::Nam => "nam",
        }
    }
}

/// Where a key typed into the app is kept: `<library>/tone3000.conf`, `client_id=…`.
pub fn key_file(root: &Path) -> PathBuf {
    root.join("tone3000.conf")
}

/// The publishable key: `HAZE_T3K_CLIENT_ID` at run time, then at build time, then the one
/// typed into the app.
pub fn client_id(root: &Path) -> Option<String> {
    std::env::var("HAZE_T3K_CLIENT_ID")
        .ok()
        .or_else(|| option_env!("HAZE_T3K_CLIENT_ID").map(String::from))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::fs::read_to_string(key_file(root))
                .ok()?
                .lines()
                .find_map(|l| l.strip_prefix("client_id=").map(|v| v.trim().to_string()))
                .filter(|s| !s.is_empty())
        })
}

/// Check and store a key typed into the app. The publishable key is meant for client apps;
/// a secret key (`t3k_cs_…`) is refused, it must never sit on a user's disk.
pub fn save_key(root: &Path, key: &str) -> Result<String, String> {
    let k = key.trim().trim_matches(|c| c == '"' || c == '\'');
    if k.is_empty() {
        return Err("empty key".into());
    }
    if k.starts_with("t3k_cs_") {
        return Err("that is a secret key: paste the publishable key (client ID) instead".into());
    }
    if k.len() > 200 || k.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("that does not look like a TONE3000 key".into());
    }
    std::fs::write(key_file(root), format!("client_id={k}\n")).map_err(|e| e.to_string())?;
    Ok(k.to_string())
}

/// What one pick brought into the library.
#[derive(Debug, Clone)]
pub struct Picked {
    pub files: Vec<PathBuf>,
    pub credit: Credit,
}

/// Attribution kept next to each downloaded IR.
#[derive(Debug, Clone, PartialEq)]
pub struct Credit {
    pub tone_id: u64,
    pub title: String,
    pub creator: String,
    pub license: String,
    pub url: String,
    /// TONE3000 gear (`amp`, `amp-cab`, `full-rig`, …), empty for IRs
    pub gear: String,
}

impl Credit {
    /// The capture already has a cabinet in it (TONE3000 gear `amp-cab` / `full-rig`).
    pub fn has_cab(&self) -> bool {
        self.gear.contains("cab") || self.gear.contains("full")
    }
}

impl Credit {
    /// `Mesa Rectifier 4x12 · by someone · CC-BY`
    pub fn line(&self) -> String {
        format!(
            "{} · by {} · {}",
            self.title,
            self.creator,
            license_label(&self.license)
        )
    }
}

pub fn license_label(l: &str) -> String {
    match l {
        "t3k" => "T3K license".into(),
        "cco" => "CC0".into(),
        other => other.to_uppercase(),
    }
}

pub fn sidecar(wav: &Path) -> PathBuf {
    wav.with_extension("t3k.json")
}

/// The TONE3000 credit of a library IR, if it came from there.
pub fn credit(wav: &Path) -> Option<Credit> {
    let v: Value = serde_json::from_slice(&std::fs::read(sidecar(wav)).ok()?).ok()?;
    Some(Credit {
        tone_id: v["tone_id"].as_u64().unwrap_or(0),
        title: v["title"].as_str()?.into(),
        creator: v["creator"].as_str()?.into(),
        license: v["license"].as_str().unwrap_or("").into(),
        url: v["url"].as_str().unwrap_or("").into(),
        gear: v["gear"].as_str().unwrap_or("").into(),
    })
}

fn rand_b64(n: usize) -> Result<String, String> {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
    Ok(B64.encode(b))
}

/// PKCE S256: base64url(sha256(verifier)), no padding.
fn challenge(verifier: &str) -> String {
    B64.encode(Sha256::digest(verifier.as_bytes()))
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16)
                {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == key).then(|| dec(v))
    })
}

pub fn authorize_url(client_id: &str, challenge: &str, state: &str, kind: Kind) -> String {
    let mut p = vec![
        ("client_id", client_id),
        ("redirect_uri", REDIRECT_URI),
        ("response_type", "code"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("prompt", "select_tone"),
        ("menubar", "true"),
    ];
    match kind {
        Kind::Ir => p.push(("format", "ir")),
        Kind::Nam => p.extend([
            ("format", "nam"),
            ("gears", "amp_amp-cab"),
            ("architecture", "2"),
        ]),
    }
    let q: Vec<String> = p.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect();
    format!("{API}/oauth/authorize?{}", q.join("&"))
}

pub fn open_browser(url: &str) -> bool {
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    r.is_ok()
}

/// The port, taking it back from a previous pick still waiting (its listener exits on /cancel).
fn bind() -> Result<TcpListener, String> {
    match TcpListener::bind(("127.0.0.1", PORT)) {
        Ok(l) => Ok(l),
        Err(_) => {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", PORT)) {
                let _ = s.write_all(b"GET /cancel HTTP/1.0\r\n\r\n");
                let _ = s.read(&mut [0u8; 64]);
            }
            std::thread::sleep(Duration::from_millis(200));
            TcpListener::bind(("127.0.0.1", PORT)).map_err(|e| format!("port {PORT} busy: {e}"))
        }
    }
}

fn reply(mut s: &TcpStream, status: &str, msg: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Haze</title>\
         <body style=\"font:16px system-ui;background:#141316;color:#e8e4ea;padding:48px\">\
         <h2>{msg}</h2><p>You can close this tab and return to Haze. Powered by TONE3000.</p>"
    );
    let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

/// Wait for TONE3000's redirect: (code, tone_id).
fn wait_redirect(l: &TcpListener, state: &str) -> Result<(String, u64), String> {
    let t0 = Instant::now();
    // blocking accept: the thread sleeps until the browser comes back (no polling). A user who
    // never returns leaves it asleep; the next pick wakes it with /cancel and takes the port.
    for s in l.incoming() {
        if t0.elapsed() > PICK_TIMEOUT {
            return Err("TONE3000: timed out waiting for a pick".into());
        }
        let Ok(s) = s else { continue };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let mut line = String::new();
        if BufReader::new(&s).read_line(&mut line).is_err() {
            continue;
        }
        let target = line.split_whitespace().nth(1).unwrap_or("");
        let (path, q) = target.split_once('?').unwrap_or((target, ""));
        match path {
            "/cancel" => {
                reply(&s, "200 OK", "Cancelled");
                return Err("TONE3000: replaced by a newer pick".into());
            }
            "/tone3000" => {}
            _ => {
                reply(&s, "404 Not Found", "Not found");
                continue;
            }
        }
        if query(q, "state").as_deref() != Some(state) {
            reply(
                &s,
                "400 Bad Request",
                "This link is not from the current Haze session",
            );
            continue;
        }
        if let Some(e) = query(q, "error") {
            reply(&s, "200 OK", "Cancelled");
            return Err(format!("TONE3000: {e}"));
        }
        let code = query(q, "code");
        let tone = query(q, "tone_id").and_then(|t| t.parse().ok());
        return match (code, tone) {
            (Some(c), Some(t)) => {
                reply(&s, "200 OK", "Got it — downloading into Haze");
                Ok((c, t))
            }
            _ => {
                reply(&s, "200 OK", "No tone picked");
                Err("TONE3000: closed without picking a tone".into())
            }
        };
    }
    Err("TONE3000: listener closed".into())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("Haze/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(c, r) => {
            let body = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&body).ok().and_then(|v| {
                v["error_description"]
                    .as_str()
                    .or(v["error"].as_str())
                    .or(v["message"].as_str())
                    .map(String::from)
            });
            format!(
                "HTTP {c}{}",
                msg.map(|m| format!(": {m}")).unwrap_or_default()
            )
        }
        other => other.to_string(),
    }
}

fn get_json(a: &ureq::Agent, url: &str, token: &str) -> Result<Value, String> {
    let r = a
        .get(url)
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(http_err)?;
    serde_json::from_reader(r.into_reader().take(MAX_FILE)).map_err(|e| e.to_string())
}

/// File-system-safe name, without the extension.
pub fn safe(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .chars()
        .take(120)
        .collect();
    if t.is_empty() {
        "untitled".into()
    } else {
        t
    }
}

/// Parse the tone JSON into the credit.
pub fn credit_of(tone: &Value, id: u64) -> Credit {
    let u = &tone["user"];
    let creator = u["display_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or(u["username"].as_str())
        .unwrap_or("unknown");
    Credit {
        tone_id: id,
        title: tone["title"].as_str().unwrap_or("TONE3000 IR").into(),
        creator: creator.into(),
        license: tone["license"].as_str().unwrap_or("").into(),
        url: tone["url"].as_str().unwrap_or("").into(),
        gear: match &tone["gear"] {
            Value::String(g) => g.clone(),
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("_"),
            _ => String::new(),
        },
    }
}

/// Save one downloaded IR next to the others; identical bytes under the same name are kept.
pub fn store(dir: &Path, base: &str, bytes: &[u8], credit: &Credit) -> Result<PathBuf, String> {
    store_kind(dir, base, bytes, credit, Kind::Ir)
}

/// The same for either kind: a .wav must be RIFF/WAVE, a .nam a model Haze can play.
pub fn store_kind(
    dir: &Path,
    base: &str,
    bytes: &[u8],
    credit: &Credit,
    kind: Kind,
) -> Result<PathBuf, String> {
    match kind {
        Kind::Ir if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" => {
            return Err(format!("{base}: not a .wav"));
        }
        Kind::Nam => {
            haze_dsp::nam::NamModel::parse(bytes).map_err(|e| format!("{base}: {e}"))?;
        }
        _ => {}
    }
    let ext = kind.ext();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut dst = dir.join(format!("{base}.{ext}"));
    let mut n = 2;
    while dst.exists() && std::fs::read(&dst).ok().as_deref() != Some(bytes) {
        dst = dir.join(format!("{base} ({n}).{ext}"));
        n += 1;
    }
    std::fs::write(&dst, bytes).map_err(|e| e.to_string())?;
    let note = serde_json::json!({
        "source": "TONE3000",
        "tone_id": credit.tone_id,
        "title": credit.title,
        "creator": credit.creator,
        "license": credit.license,
        "url": credit.url,
        "gear": credit.gear,
    });
    std::fs::write(
        sidecar(&dst),
        serde_json::to_vec_pretty(&note).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    Ok(dst)
}

/// The whole pick, blocking: run it off the UI thread. `say` reports progress. One pick of
/// either kind into `dir` (`<library>/irs` or `<library>/nam`).
pub fn pick(
    dir: &Path,
    client_id: &str,
    kind: Kind,
    say: &dyn Fn(String),
) -> Result<Picked, String> {
    let verifier = rand_b64(32)?;
    let state = rand_b64(16)?;
    let listener = bind()?;
    let url = authorize_url(client_id, &challenge(&verifier), &state, kind);
    if !open_browser(&url) {
        eprintln!("open this in a browser: {url}");
    }
    say(match kind {
        Kind::Ir => "Pick an IR on TONE3000 in your browser…".into(),
        Kind::Nam => "Pick an amp on TONE3000 in your browser…".into(),
    });
    let (code, tone_id) = wait_redirect(&listener, &state)?;
    drop(listener);

    say("TONE3000: signing in…".into());
    let a = agent();
    let tok: Value = a
        .post(&format!("{API}/oauth/token"))
        .send_form(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("redirect_uri", REDIRECT_URI),
            ("client_id", client_id),
        ])
        .map_err(http_err)
        .and_then(|r| {
            serde_json::from_reader(r.into_reader().take(1 << 16)).map_err(|e| e.to_string())
        })?;
    let token = tok["access_token"]
        .as_str()
        .ok_or("TONE3000: no access token in the reply")?
        .to_string();

    let tone = get_json(&a, &format!("{API}/tones/{tone_id}"), &token)?;
    let credit = credit_of(&tone, tone_id);
    let want = match kind {
        Kind::Ir => "ir",
        Kind::Nam => "nam",
    };
    if tone["format"].as_str().is_some_and(|f| f != want) {
        return Err(format!(
            "“{}” is not a {want} tone (format {})",
            credit.title, tone["format"]
        ));
    }
    // amps: the picker only offers tones with A2 models, so ask for exactly those
    let q = if kind == Kind::Nam {
        "&architecture=2"
    } else {
        ""
    };
    let models = get_json(
        &a,
        &format!("{API}/models?tone_id={tone_id}&page_size=300{q}"),
        &token,
    )?;
    let list = models["data"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return Err(match kind {
            Kind::Ir => format!("“{}” has no files", credit.title),
            Kind::Nam => format!("“{}” has no NAM A2 models", credit.title),
        });
    }
    let mut files = vec![];
    for (i, m) in list.iter().enumerate() {
        let (Some(name), Some(url)) = (m["name"].as_str(), m["model_url"].as_str()) else {
            continue;
        };
        say(format!("TONE3000: {} ({}/{})", name, i + 1, list.len()));
        let r = a
            .get(url)
            .set("Authorization", &format!("Bearer {token}"))
            .call()
            .map_err(http_err)?;
        let mut bytes = vec![];
        r.into_reader()
            .take(MAX_FILE)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let stem = name.trim_end_matches(".wav").trim_end_matches(".nam");
        // NAM sizes (standard / lite / feather / nano) share the model name: keep them apart
        let stem = match m["size"]
            .as_str()
            .filter(|z| kind == Kind::Nam && !z.is_empty() && !stem.to_lowercase().contains(z))
        {
            Some(z) => format!("{stem} ({z})"),
            None => stem.to_string(),
        };
        let base = safe(&format!("{} - {stem}", credit.title));
        match store_kind(dir, &base, &bytes, &credit, kind) {
            Ok(p) => files.push(p),
            Err(e) => eprintln!("TONE3000: skipped {e}"),
        }
    }
    if files.is_empty() {
        return Err(format!(
            "“{}”: no usable .{} files among its files",
            credit.title,
            kind.ext()
        ));
    }
    Ok(Picked { files, credit })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_rfc7636_vector() {
        // RFC 7636 appendix B
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn authorize_url_is_encoded() {
        let n = authorize_url("pk_1", "abc", "s", Kind::Nam);
        assert!(
            n.contains("format=nam&gears=amp_amp-cab&architecture=2") && !n.contains("format=ir")
        );
        let u = authorize_url("pk_1", "abc", "s/t", Kind::Ir);
        assert!(u.starts_with("https://www.tone3000.com/api/v1/oauth/authorize?client_id=pk_1&"));
        assert!(u.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A47823%2Ftone3000"));
        assert!(
            u.contains("state=s%2Ft")
                && u.contains("prompt=select_tone")
                && u.contains("format=ir")
        );
    }

    /// Network: the TLS stack reaches the API and an error body is read (`--ignored` to run).
    #[test]
    #[ignore]
    fn api_reachable() {
        let e = get_json(&agent(), &format!("{API}/user"), "invalid").unwrap_err();
        assert!(e.starts_with("HTTP 401"), "{e}");
    }

    #[test]
    fn key_file_roundtrip() {
        let d = std::env::temp_dir().join(format!("haze-t3k-key-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(save_key(&d, "t3k_cs_secret")
            .unwrap_err()
            .contains("secret"));
        assert!(save_key(&d, "two words").is_err());
        assert_eq!(save_key(&d, "  \"pk_abc123\" ").unwrap(), "pk_abc123");
        if std::env::var_os("HAZE_T3K_CLIENT_ID").is_none()
            && option_env!("HAZE_T3K_CLIENT_ID").is_none()
        {
            assert_eq!(client_id(&d).as_deref(), Some("pk_abc123"));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn redirect_query() {
        let q = "code=a%2Bb&state=xyz&tone_id=42&name=Two+words";
        assert_eq!(query(q, "code").as_deref(), Some("a+b"));
        assert_eq!(query(q, "tone_id").as_deref(), Some("42"));
        assert_eq!(query(q, "name").as_deref(), Some("Two words"));
        assert_eq!(query(q, "error"), None);
        assert_eq!(dec("100%"), "100%");
    }

    #[test]
    fn loopback_redirect_roundtrip() {
        // a stand-in for the browser: the listener takes the matching redirect, rejects others
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || wait_redirect(&l, "st8"));
        let hit = |path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut r = String::new();
            let _ = s.read_to_string(&mut r);
            r
        };
        assert!(hit("/favicon.ico").starts_with("HTTP/1.1 404"));
        assert!(hit("/tone3000?code=c&state=WRONG&tone_id=1").starts_with("HTTP/1.1 400"));
        assert!(hit("/tone3000?code=c1&state=st8&tone_id=77").contains("downloading"));
        assert_eq!(h.join().unwrap(), Ok(("c1".into(), 77)));
    }

    #[test]
    fn store_keeps_credit_and_rejects_non_wav() {
        let d = std::env::temp_dir().join(format!("haze-t3k-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let tone = serde_json::json!({
            "title": "Mesa 4x12", "license": "cc-by",
            "user": {"username": "cabguy", "display_name": null}, "url": "https://www.tone3000.com/tones/x-1",
            "gear": "cab"
        });
        let c = credit_of(&tone, 1);
        assert_eq!(c.line(), "Mesa 4x12 · by cabguy · CC-BY");
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend([0u8; 32]);
        let p = store(&d, &safe("Mesa 4x12 - SM57: cap/edge"), &wav, &c).unwrap();
        assert_eq!(p.file_name().unwrap(), "Mesa 4x12 - SM57_ cap_edge.wav");
        assert_eq!(credit(&p), Some(c.clone()));
        // same bytes again: same file
        assert_eq!(
            store(&d, &safe("Mesa 4x12 - SM57: cap/edge"), &wav, &c).unwrap(),
            p
        );
        assert!(store(&d, "x", b"<html>not found</html>", &c).is_err());
        // a .nam must be a model Haze can play; its note keeps the gear
        let amp = Credit {
            gear: "amp-cab".into(),
            ..c.clone()
        };
        assert!(store_kind(
            &d,
            "bad",
            b"{\"architecture\":\"ConvNet\"}",
            &amp,
            Kind::Nam
        )
        .is_err());
        let nam = haze_dsp::nam::synth_wavenet(4, 1);
        let p = store_kind(&d, "Plexi - nano", nam.as_bytes(), &amp, Kind::Nam).unwrap();
        assert_eq!(p.file_name().unwrap(), "Plexi - nano.nam");
        assert!(credit(&p).unwrap().has_cab());
        let _ = std::fs::remove_dir_all(&d);
    }
}
