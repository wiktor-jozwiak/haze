<div align="center">

<img src="packaging/haze.svg" alt="" width="104">

# Haze

**A tone editor, librarian and practice rig for the BOSS KATANA MkII and Gen 3 on Linux, Windows and macOS, written in Rust and drawn on the CPU.**

[![Release](https://img.shields.io/github/v/release/wiktor-jozwiak/haze?style=flat-square&color=e8703a&include_prereleases)](https://github.com/wiktor-jozwiak/haze/releases)
[![Stars](https://img.shields.io/github/stars/wiktor-jozwiak/haze?style=flat-square&color=e2a03f)](https://github.com/wiktor-jozwiak/haze/stargazers)
[![Discord](https://img.shields.io/badge/discord-join-5865f2?style=flat-square&logo=discord&logoColor=white)](https://discord.gg/xSnKEjVyCu)
[![License: MIT](https://img.shields.io/badge/license-MIT-8d8590?style=flat-square)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-2021-b7410e?style=flat-square&logo=rust&logoColor=white)](Cargo.toml)
[![Built with Claude](https://img.shields.io/badge/built%20with-Claude-d97757?style=flat-square)](#credits)

<br>

<img src="docs/img/rig.webp" alt="The Rig page: the signal chain as pedals, the amp block open with its knobs" width="100%">

**[Download v0.6.1](https://github.com/wiktor-jozwiak/haze/releases/tag/v0.6.1)** ·
**[What’s new](#whats-new-in-v060)**

**[Tour](#tour) · [What you get](#what-you-get) · [Why it is light](#why-it-is-light) ·
[Supported amps](#supported-amps) · [Download](#download) · [Real numbers wanted](#real-numbers-wanted) · [Community](#community) · [Develop](#develop)**

</div>

Haze talks to the amp the way BOSS Tone Studio does, over USB MIDI and SysEx, and adds what Tone Studio
never had: a Linux version, a library you can search, setlists, a stage view, and a practice room with drums,
a looper and a speed trainer. When the amp is not plugged in, the same rig runs on the computer through
any audio interface.

| | What it does | Needs |
|---|---|---|
| **Amp mode** | edits the KATANA (MkII or Gen 3) live: every block, the chain order, A/B, undo; reads and writes its channels | the amp on USB |
| **PC mode** | plays the rig on the computer: amp models, effects, cab IR, tuner, drums, looper | an audio interface, or just a DI file |

> [!NOTE]
> Haze is one person's daily amp editor (Arch / CachyOS, a KATANA MkII, a cheap USB interface). It is
> shared because it works, not because it is finished: expect rough edges, and expect to read some code.
> The command line still speaks Polish; the window speaks English.
> The Windows and macOS builds are tested and smoke-tested in CI, but have far fewer hours with a real
> amp than the Linux one. Reports welcome.

## What’s new in v0.6.0

- **Play and Library.** A new amp head and grouped effect controls make the selected model and editable parameters easier to find. Library brings collections, tone filters, custom tags and the loaded preset’s next actions into one view.
- **Practice.** Drums, Looper, Trainer, Mixer and Sound have dedicated layouts. Haze Acoustic adds 40 recordings across eight drum voices, with five velocity layers per instrument and overlapping hits.
- **Tuner and Neck.** The tuner adds a large analog-style cents scale, strobe strip and a high-resolution guitar headstock signed Haze. Neck adds a five-fret focus and scale-tone isolation alongside live note detection.
- **Settings and shortcuts.** Settings groups Appearance, PC audio, and Updates & privacy in separate tabs. Open it with the gear icon or go straight to PC audio with **Audio** in the top bar. Open the scrollable shortcut reference with **F1** or **?**.
- **PC engine and hardware.** Cabinet changes and live IR swaps crossfade, delay and reverb keep their tails through quiet gaps, and single-note pitch shifting works better without a tuner lock. Changing an active Katana Gen 3 effect’s color keeps it enabled.

[Full v0.6.0 release notes](https://github.com/wiktor-jozwiak/haze/releases/tag/v0.6.0)

## Supported amps

| Amp | Status |
|---|---|
| **KATANA MkII** | supported; the developer's own amp |
| **KATANA Gen 3 (MK3)** | supported since 0.4.0; tried by a user on a KATANA-100 Gen 3, firmware 1.07 ([issue #1](https://github.com/wiktor-jozwiak/haze/issues/1)). The developer does not own one |
| **KATANA Mk1** | not supported yet |

On a Gen 3, Haze reads the model from the amp and shows its panel: the six amp types including PUSHED,
a block per colour, and the Gen 3 chain positions. Knobs and channel changes follow in both directions.
A MkII tone auditioned or written on a Gen 3 is converted with BOSS Tone Studio's own table and saved as
a new tone; types the Gen 3 lacks are replaced. Loading a channel right after writing it is new in 0.4.0
and not yet confirmed on hardware.

Own a Mk1, an Air EX, or a Gen 3 that misbehaves? `haze sysex-dump` writes a read-only report (it sends no writes
to the amp); open an issue with the *Support for another KATANA* template and attach it.

## Update check

Once a day, when the window starts, Haze asks GitHub for the latest release and tells you if there is
a newer one. It downloads nothing by itself. Switch it off in **Settings → Updates & privacy**.

## Usage ping

Off unless you say yes: Haze asks once, and the switch stays in **Settings → Updates & privacy**. It then sends, at most once a
day (once more when it sees another amp model): a random install id, the Haze version, OS, CPU
architecture and the amp's identity family. No tone names, file paths or port names; the server
([`server/telemetry`](server/telemetry)) does not store your IP. A build without
`HAZE_TELEMETRY_URL` has none of this.

## Tour

<div align="center">

<table>
  <tr>
    <td width="50%" align="center"><img src="docs/img/katana.webp" alt="Amp mode: the chain in green, the KATANA connection strip at the top" width="100%"><br><sub>Amp mode: the chain is what the KATANA holds right now</sub></td>
    <td width="50%" align="center"><img src="docs/img/practice.webp" alt="Practice Drums showing the groove browser, step sequencer and kit controls" width="100%"><br><sub>Practice: drum grid, looper, speed trainer and a mixer with meters</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/library.webp" alt="The library: tones with their amp and effects" width="100%"><br><sub>Library: every tone, searchable, with its amp and its chain</sub></td>
    <td align="center"><img src="docs/img/live.webp" alt="The stage view: the song name large, the next song at the bottom" width="100%"><br><sub>Stage view: a setlist you can read from two metres away</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/tuner.webp" alt="Tuner with an analog cents gauge and the gold Haze signature on the guitar headstock" width="100%"><br><sub>Tuner with string detection and a signed headstock</sub></td>
    <td align="center"><img src="docs/img/pcfx.webp" alt="PC FX: effects that only the PC engine has" width="100%"><br><sub>PC FX: blocks the amp does not have, on the PC engine</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/neck.webp" alt="The Neck page with scale positions and live note detection" width="100%"><br><sub>Neck: locate notes and explore scale positions</sub></td>
    <td align="center"><img src="docs/img/settings.webp" alt="Settings with Appearance, PC audio, and Updates & privacy tabs" width="100%"><br><sub>Settings: appearance, PC audio, updates and privacy</sub></td>
  </tr>
</table>

</div>

## What you get

**Editor.** The signal chain as a pedalboard: click a block to open it, drag it to reorder, every knob of
every block. A/B compare, undo and redo, and a redesigned amp head with a fixed model selector and grouped controls. PC-only models are marked in Amp mode.
Edits go to the amp's temporary patch first, so nothing is stored until you say so.

**Library and setlists.** Browse collections, search and filter by amp or tag, then open the loaded tone in Play or add it to a setlist. Tones live as plain files in your library folder. Import from
BOSS Tone Studio `.tsl` files, or point `haze import-windows` at a mounted Windows partition and it finds
the Tone Studio folder on its own. Favourites, starter rigs, setlists with a fullscreen stage view that
turns pages with arrow keys or PgUp / PgDn (what most foot controllers send).

**PC engine.** The rig rendered on the computer: preamp and power amp, cab impulse response, the
effects, plus a few models and FX blocks the amp itself does not have. Play through an interface, or
press Space to run a DI file through it at 2 in the morning without waking anyone.

**Studio rack.** In PC mode, open a preset and choose **Play → PC FX → Studio rack**.
Add up to four inserts, each in front of the amp (**Pre amp**, mono) or after the patch
(**Post amp**, stereo). Drive and Compressor start in front. Choose Delay, Drive, Compressor,
EQ, Modulation or Reverb. Drag the numbered handle to move a block, use the arrows beside
its name to switch models, or duplicate a row and adjust each copy independently.
Undo and redo in the rack affect the rack. **Save preset** writes the rack and patch together.
Both A/B patches use the same rack. These effects stay on the PC when you send the patch to an
amp or export a TSL file. Changing the order or model crossfades to a fresh rack over 10 ms,
so existing repeats and reverb tails fade out.

**Dual amp** splits the signal after the Pre amp effects into a second amp (modelled, NAM
capture or clean DI) with its own cabinet and drive, then mixes both in stereo: level, pan,
mute, solo, polarity and delay. The preset's post-amp compressor, EQ, modulation and effect
units stay on amp A; its delays and reverb follow the mixer and process both amps.

**Cab mix** adds a second cabinet IR to the loaded one, with level, polarity, delay, low and
high cut and solo. The mix is mono and is saved with the preset.

**Pin current** keeps the loaded NAM capture or cabinet IR with the preset; unpinned presets
follow your global choice. If a pinned file is gone, the built-in model plays and the name
stays until you **Locate** the file or **Unpin** it.

**Practice room.** Drums, Looper, Trainer, Mixer and Sound each have a tab.

- drums: 15 grooves (rock, funk, shuffle, metal, disco, punk, blues 12/8, reggae, hip-hop, bossa,
  train and more) plus four user slots with 12- or 16-step patterns. Copy a groove to a user slot before editing it
- Haze Acoustic: eight sampled instruments with five velocity layers each and overlapping tails
- kit: tune, decay, humanize, swing, fill frequency, and a level per voice group (kick, snare, hats,
  cymbals, toms, click)
- looper: three tracks, record, overdub, undo, WAV import and export, and a dedicated transport with a playhead. Start on a bar line or with a count-in
- speed trainer: raises the tempo by itself every N bars up to a target
- mixer: guitar, looper and drums on faders with live meters, mute per channel; the looper records
  before the fader, so turning the guitar down does not empty your loop
- Sound: load cabinet IRs and dry guitar recordings, browse imported cabinets, or open the IR library

**Tuner and fretboard.** The PC tuner has String and Chromatic modes, a cents scale and a strobe.
In String mode, the headstock badges show the detected string and which strings are in tune. The
status bar also shows the tuner. On **Neck**, choose a tuning, key and scale. Click a scale tone to
isolate it or a fret to focus on five frets.

**Settings and controls.** Use **Appearance** to choose Studio or Katana panel, switch pedal labels
between effect and slot names, toggle hints, or scale the interface to 100%, 125% or 150%.
**PC audio** holds the guitar input, output, buffer size, sample rate and limiter. Press **F1**
or **?** for the [keyboard shortcuts and mouse gestures](docs/img/shortcuts.webp).

## Why it is light

The window is [Slint] with its **software renderer**: no OpenGL, no Vulkan, no compositor-side GPU
buffer. It redraws only what changed. Audio runs on [cpal] with a lock-free ring between the window and
the audio thread, and the audio callback never allocates: a test counts every allocation on that thread
and fails on the first one.

Historical measurements below were taken on a Ryzen 7 5700X at 48 kHz in a release build. See the [DSP audit](docs/dsp-audit.md) for updated measurements of cabinet switching and pitch tracking.

- **Memory**: PSS of the running process from `/proc/<pid>/smaps_rollup`, PC engine on, practice page open.
- **No GPU**: no `libGL`, `libEGL` or `libvulkan` mapped in `/proc/<pid>/maps`.
- **DSP load**: `cargo test --release -p haze-dsp --test realtime realtime_factor -- --nocapture` renders
  10 s of audio through the whole chain with every block on; it took 0.481 s.

<details>
<summary><b>More numbers</b></summary>

| What | Value | How |
|---|---|---|
| Memory (PSS), whole app, PC engine running | 56 MB | `smaps_rollup` |
| CPU, PC engine running, nothing played | 3.85 % of one core | `/proc/<pid>/stat`, 30 s |
| Full chain, every effect on | 4.8 % of one core | `realtime_factor` test |
| NAM capture as the amp, standard WaveNet | 7.0 % of one core (feather 4.3 %, modelled amp 0.8 %) | `haze nam-bench`, whole chain, 48 kHz / 64 frames, Ryzen 7 5700X |
| Callback load with a standard WaveNet capture | 15.2 % peak (no capture 3.4 %), 0 xruns | `haze dsp-probe --nam standard`, ALSA 48 kHz / 128 |
| Buffer latency, 128 frames at 48 kHz | 5.3 ms | in + out buffer, shown in the top bar |
| Allocations in the audio callback | 0 | `process_never_allocates` test |
| Bare drum kit vs. a DI guitar before the mix fix | 18–24 dB quieter | `mixer_balance_drums_against_guitar` test |
| Golden screenshots, compared pixel by pixel | 24 views | `haze snapshot-check` |

</details>

## Download

| | Get | Then |
|---|---|---|
| **Windows 10 / 11** | [haze-windows-x86_64.zip](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-windows-x86_64.zip) | unzip, run `haze.exe` |
| **Linux x86_64** | [haze-linux-x86_64.tar.gz](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-linux-x86_64.tar.gz) | unpack, run `./install.sh` |
| **macOS 11+** (Apple Silicon and Intel) | [haze-macos-universal.zip](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-macos-universal.zip) | unzip, drag `Haze.app` to Applications |

**Windows:** install BOSS's USB driver for your amp first (the one Tone Studio uses;
[MkII driver](https://www.boss.info/global/support/by_product/katana_mkii/updates_drivers/)) and close Tone Studio while Haze runs: only one program can hold the
amp's MIDI port. The exe is portable and not code-signed, so SmartScreen asks once (*More info → Run anyway*).
The library lives in `%APPDATA%\katana-studio`, and your Tone Studio library is found automatically.

**Linux:** any glibc 2.35+ distro (Ubuntu 22.04, Debian 12, Fedora 36, Arch) with ALSA and fontconfig,
Wayland or X11. `install.sh` puts `haze` in `~/.local/bin` with its icon and menu entry, no root. The library lives in
`~/.local/share/katana-studio`:

```sh
tar xzf haze-linux-x86_64.tar.gz && haze-linux-x86_64/install.sh
```

**macOS:** the app is ad-hoc signed, not notarized, so the first launch needs *System Settings →
Privacy & Security → Open Anyway*. In PC mode macOS asks once for microphone access: allow it, or the
interface's input stays silent. The library lives in `~/Library/Application Support/katana-studio`.
Build the app yourself with `packaging/macos/make-app.sh`.

Every release lists `SHA256SUMS` next to the files. All builds: [Releases](https://github.com/wiktor-jozwiak/haze/releases).

### Build from source

You need Rust (stable). On Linux also the ALSA headers.

```sh
# Arch / CachyOS
sudo pacman -S --needed rust alsa-lib
# Debian / Ubuntu
sudo apt install cargo libasound2-dev libfontconfig-dev libxkbcommon-dev
```

```sh
git clone https://github.com/wiktor-jozwiak/haze
cd haze
packaging/install.sh      # builds, installs ~/.local/bin/haze, the icon and the menu entry
```

Plug the amp in over USB and open **Haze** from the menu. No amp? Press **PC** in the top bar, choose
your interface, or press **DI ▶** to hear the rig on a recording.

From the command line:

```sh
haze import ~/Downloads/my-tones.tsl   # a .tsl file or a Tone Studio folder
haze import-windows                     # find Tone Studio (on Linux: on a mounted Windows partition)
haze list                               # every tone in the library
haze probe "80s Lead"                   # hardware check: connect, audition, read back
haze import-ir ~/Downloads/some-ir-pack # cabinet IRs (.wav, or a folder such as an unzipped Tone3000 pack)
haze list-ir                            # the IR library; browse it with ‹ › on the Practice page
haze tone3000                           # pick an IR pack on TONE3000 in the browser, download it
haze tone3000 --amp                     # the same for a NAM amp capture
haze nam-bench [file.nam …]             # CPU of the chain with NAM captures (48 kHz, 64 frames)
haze sysex-dump                         # read-only report of the amp on USB, for unsupported models
```

**Cabinet IRs.** The PC engine plays any cabinet IR (`.wav`, up to 170 ms). Paste a file or a folder
into the field under **Practice → Sound**, or use `haze import-ir`: folders are copied into the IR library
(`irs/` next to the tones), levelled to match the built-in cabinets, and the last one you picked comes
back next time. The KATANA itself cannot load IRs, so this is PC mode only.

**TONE3000.** The **TONE3000** button under **Practice → Sound** opens [TONE3000](https://www.tone3000.com)'s
IR browser in your web browser. Sign in there, pick an IR pack, and Haze downloads its files into the IR
library and plays the first one. Each IR keeps its title, creator and license (`<name>.t3k.json` beside
the `.wav`), and the creator shows wherever the IR's name does. The sign-in token is used for that one
pick and never stored; Haze contacts TONE3000 only when you press the button. IR packs downloaded from
the website by hand work too: unzip them and paste the folder. Powered by TONE3000.

**IR library window.** Ctrl+I (or the library button under **Practice → Sound**) lists the IRs grouped
by pack: a TONE3000 tone with its creator, license and a link back to it, a folder you imported, or
single files. Click plays, the star keeps favourites on top (`favourites-ir.txt` in the library),
Trash moves a pack to the library's `trash/` folder (never deleted). The **Amps** tab does the same
for NAM captures.

**NAM amp captures.** The PC engine plays [Neural Amp Modeler](https://www.neuralampmodeler.com)
captures (`.nam`) in place of its modelled amp, with its own inference code in Rust: WaveNet
(the classic "A1" sizes standard / lite / feather / nano), LSTM and the newer "A2" files
(a SlimmableContainer, played by its largest submodel). GAIN drives the capture ±12 dB,
VOLUME sets its level, and a capture is levelled on load to the modelled amp so switching is not a
jump in volume. Captures with the cabinet in them (TONE3000 gear *amp + cab*) skip the cab stage.
Get them from TONE3000 in the window's Amps tab (`format=nam`, amps and amp + cab only), or copy
`.nam` files into `nam/` in the library. The picker asks TONE3000 for A2 models (the API takes one
architecture per request, A2 is its default), so tones that have only A1 models do not appear in it. Measured on a Ryzen 7 5700X (`haze
nam-bench`, whole chain at 48 kHz in 64-frame callbacks, best of three):

| AMP stage | Multiply-adds per sample | Per callback (1.333 ms) | One core |
|---|---|---|---|
| Modelled amp | – | 11.0 µs | 0.8 % |
| WaveNet standard | 13 320 | 93.5 µs | 7.0 % |
| WaveNet lite | 6 228 | 84.1 µs | 6.3 % |
| WaveNet feather | 2 808 | 57.9 µs | 4.3 % |
| WaveNet nano | 732 | 46.6 µs | 3.5 % |

The button needs a publishable key (client ID) from tone3000.com/settings, with
`http://127.0.0.1:47823/tone3000` added as a redirect URI. The first press asks for it and keeps it
in `tone3000.conf` in the library (the **TONE3000 key** link in the IR library window changes it); a
secret key (`t3k_cs_…`) is refused. `HAZE_T3K_CLIENT_ID` at build time or run time takes precedence.

## Real numbers wanted

Everything on this page was measured on one machine with one amp. That is a sample of one. If you run
Haze, the most useful thing you can send back is **your real numbers**, not impressions:

- your amp (KATANA 50 / 100 / Head / Artist, MkII or Gen 3) and firmware, and whether Amp mode connects
- your interface and the latency the top bar shows at 64 / 128 / 256 frames, and if you hear dropouts
- memory and CPU on your machine: `grep Pss /proc/$(pidof haze)/smaps_rollup` and `pidstat -p $(pidof haze) 1 30`
- a real `.tsl` export that imports wrong, with what Tone Studio shows for it

Open an issue with the numbers and the command you used. A bad number with a method beats a good
number without one.

## Community

Questions, bug reports, captures from amps the developer does not own, tones to share: join the
[Haze Discord](https://discord.gg/xSnKEjVyCu). Bugs and feature requests still belong in
[issues](https://github.com/wiktor-jozwiak/haze/issues), so they do not get lost.

## Tone CLI for AI agents

Use `haze tone --help` to discover presets, build MkII or Gen 3 patches, preview settings as JSON, and save tones to the Haze library or export to BOSS Tone Studio. See the [tone creation guide](docs/agent-tones.md) for recipes and parameter discovery.

## Develop

```sh
cargo build --release
cargo test --release
./target/release/haze snapshot-check crates/katana-studio/tests/golden   # UI against golden PNGs
./target/release/haze --png out.png --size 1600x1000                     # render the window offscreen
```

Useful variables: `KATANA_STUDIO_LIBRARY` (another library folder), `HAZE_PAGE` (open on a page),
`HAZE_PC_MODE=1` (start on the PC engine).

| Path | What |
|---|---|
| `crates/katana-core` | the KATANA MkII and Gen 3 parameter maps, SysEx, the `.tsl` codec, the library |
| `crates/katana-midi` | USB MIDI: connect, read and write the amp |
| `crates/haze-dsp` | the PC engine: amp, cab, effects, tuner, drums, looper; realtime-safe |
| `crates/katana-studio` | the `haze` app: Slint UI, pages, golden screenshot tests |
| `crates/katana-art` | generated textures for the hardware look |
| `vendor/cpal` | cpal 0.15.3 with a fix for ALSA capture after an overrun and WASAPI rate conversion |
| `packaging/` | icon, desktop entry, `install.sh`, Windows `.ico` and readme, macOS app bundle |
| `.github/workflows/build.yml` | tests, Linux, Windows and macOS builds; a `v*` tag publishes the release |

## Credits

Built on [Slint], [cpal], [midir], [rtrb], [RealFFT] and [hound].
Haze is developed with the help of [Claude] by Anthropic: a lot of the code, the tests and this page
were written together with it. The numbers on this page come from the code and the machine, not from
the model: each one has the command that produced it.

<sub>Haze is not affiliated with BOSS or Roland. BOSS, KATANA and BOSS Tone Studio are trademarks of
Roland Corporation, named here only to describe what the program works with.</sub>

[MIT](LICENSE) for code. Haze Acoustic uses 40 recordings from AVL-Drumkits Black Pearl by Glen MacArthur under [CC BY-SA 3.0 with a music exception](crates/haze-dsp/kit/LICENSE.txt).

[Slint]: https://slint.dev
[cpal]: https://github.com/RustAudio/cpal
[midir]: https://github.com/Boddlnagg/midir
[rtrb]: https://github.com/mgeier/rtrb
[RealFFT]: https://github.com/HEnquist/realfft
[hound]: https://github.com/ruuda/hound
[Claude]: https://claude.ai
