<div align="center">

<img src="packaging/haze.svg" alt="" width="104">

# Haze

**A virtual guitar studio and BOSS KATANA editor for Linux, Windows and macOS. Written in Rust, drawn on the CPU.**

[![Release](https://img.shields.io/github/v/release/wiktor-jozwiak/haze?style=flat-square&color=e8703a&include_prereleases)](https://github.com/wiktor-jozwiak/haze/releases)
[![Stars](https://img.shields.io/github/stars/wiktor-jozwiak/haze?style=flat-square&color=e2a03f)](https://github.com/wiktor-jozwiak/haze/stargazers)
[![Discord](https://img.shields.io/badge/discord-join-5865f2?style=flat-square&logo=discord&logoColor=white)](https://discord.gg/xSnKEjVyCu)
[![License: MIT](https://img.shields.io/badge/license-MIT-8d8590?style=flat-square)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-2021-b7410e?style=flat-square&logo=rust&logoColor=white)](Cargo.toml)
[![Built with Claude](https://img.shields.io/badge/built%20with-Claude-d97757?style=flat-square)](#credits)

<br>

<img src="docs/img/studio.webp" alt="PC mode: two amps on the stage, the gear browser on the right, the signal chain below" width="100%">

**[Download](#download)** ·
**[What’s new in v0.7.0](#whats-new-in-v070)** ·
**[Haze Studio](#haze-studio)** ·
**[Haze Keys](#haze-keys)** ·
**[Develop](#develop)**

</div>

Two programs live here:

| | What it is | Needs |
|---|---|---|
| **Haze** (Haze Studio) | plays your guitar through amps, cabinets and effects on the computer, edits a KATANA over USB, keeps your tones and helps you practise | an audio interface or just a DI file; a KATANA for Amp mode |
| **Haze Keys** | lessons, sounds and stage scenes for the Yamaha PSR-E473 | the keyboard on USB |

> [!NOTE]
> Haze is made by one person on Arch / CachyOS with a KATANA MkII, a cheap USB interface and a PSR-E473.
> It is shared because it works, not because it is finished. The Windows and macOS builds are tested in CI
> but have far fewer hours with real hardware than the Linux one.

## What’s new in v0.7.0

- **Free signal chain.** Drag amps, cabinets and effects anywhere, split into parallel paths, run two amps in stereo.
- **125 amps, 167 effects, 121 cabinets**, each with its own look, plus 39 speakers, 24 microphones and 16 rooms.
- **Cabinet room.** Move two microphones over the speaker, mix them with the room and the DI.
- **Tone Match.** Give it a recording and it finds the closest cabinet and EQ curve.
- **Recorder, MIDI learn and transport bar.** Eight tracks with re-amping, controller mapping, speed and pitch.
- **CLAP and VST3 plugin** (build from source, not tried in a DAW yet).
- **Haze Keys**, the second program, ships for Linux and Windows.

## Haze Studio

### Amps and effects

125 amps (clean, pushed, crunch, lead, metal, bass, acoustic) and 167 effect models: 47 drives and fuzzes,
22 delays, 19 reverbs, 23 modulations, 13 filters, 12 compressors, 11 equalizers, 10 pitch effects and
10 utilities. The gear browser searches by name or kind, keeps favourites and auditions a unit with ♪.
The models are modelled approximations, not measurements of products.

<img src="docs/img/amps.webp" alt="An amp on the stage with the Amps tab of the gear browser open" width="100%">

### The signal chain

- Drag any effect in front of the amp, between amp and cabinet, after the cabinet or onto a branch.
  Mono in front of a cabinet, stereo behind it.
- **Split** makes up to three parallel pairs of paths, each with level and pan.
- **Second amp** (modelled, NAM capture or clean DI) with its own cabinet, mixed in stereo: level, pan,
  mute, solo, polarity, delay.
- Double click bypasses, right click opens the menu. **Alt+← →** move, **Enter** bypass, **Delete** remove,
  **Ctrl+D** duplicate. Undo and redo cover the whole rig.

The order is played by the PC engine and saved with the preset; it is never sent to the amp.

<img src="docs/img/chain.webp" alt="A split chain with the path mixer on the stage" width="100%">

### Cabinets and microphones

Two microphones on a grid from the cone centre to its edge and from 1 to 60 cm, each with its own model,
speaker and angle, plus room and DI on a mixer with balance, mute, solo and polarity. Your own cabinet IRs
(`.wav`, up to 170 ms) play too, two of them blended if you like.

**Tone Match** takes a `.wav` of the guitar you are after, listens to you play the same part for ten
seconds, picks the closest cabinet IR and microphone settings and adds an EQ curve for what is left.
It does not touch gain or effects.

<img src="docs/img/cabinet.webp" alt="The cabinet view: two microphones on the speaker grid and the mixer" width="100%">

### NAM and TONE3000

[Neural Amp Modeler](https://www.neuralampmodeler.com) captures (`.nam`: WaveNet A1, LSTM, A2) play in place of
the modelled amp, with Haze's own inference code. The **TONE3000** button downloads IR packs and amp captures
and keeps title, creator and license next to each file. It needs a publishable key (client ID) from
tone3000.com/settings with `http://127.0.0.1:47823/tone3000` as a redirect URI; a secret key is refused.
Haze contacts TONE3000 only when you press the button. Powered by TONE3000.

### KATANA editor

Amp mode talks to the amp the way BOSS Tone Studio does: every block, the chain order, channels, A/B, undo.
Edits go to the temporary patch first, so nothing is stored until you say so.

| Amp | Status |
|---|---|
| **KATANA MkII** | supported; the developer's own amp |
| **KATANA Gen 3** | supported; tried by a user on a KATANA-100 Gen 3, firmware 1.07 ([issue #1](https://github.com/wiktor-jozwiak/haze/issues/1)) |
| **KATANA Mk1** | not supported yet; Haze recognises it and does not connect |

A MkII tone written to a Gen 3 is converted with BOSS Tone Studio's own table. Another model that
misbehaves? `haze sysex-dump` writes a read-only report; attach it to an issue.

<img src="docs/img/rig.webp" alt="Amp mode: the KATANA's chain as pedals and its channels" width="100%">

### Practice

<table>
  <tr>
    <td width="50%" align="center"><img src="docs/img/practice.webp" alt="Jam screen" width="100%"><br><sub>Jam: tempo, drums, looper, tuner, levels, speed trainer</sub></td>
    <td width="50%" align="center"><img src="docs/img/drums.webp" alt="Drum step grid" width="100%"><br><sub>Drums: 15 grooves and four of your own</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/recorder.webp" alt="Multitrack recorder" width="100%"><br><sub>Recorder: eight tracks, re-amping, export</sub></td>
    <td align="center"><img src="docs/img/tuner.webp" alt="Tuner" width="100%"><br><sub>Tuner: strings or chromatic, with strobe</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/neck.webp" alt="Fretboard with scales" width="100%"><br><sub>Neck: scales on the fretboard, live note</sub></td>
    <td align="center"><img src="docs/img/live.webp" alt="Stage view" width="100%"><br><sub>Stage view: a setlist readable from two metres</sub></td>
  </tr>
</table>

The looper has three tracks. **Space** looper, **S** stop, **U** undo, **D** drums, **M** metronome,
**T** tap tempo, arrows for tempo and groove. **Practice → MIDI** assigns a controller to presets,
bypasses, knobs and transport.

### Library and files

Tones are plain files in your library folder, searchable and filtered by amp or tag, with collections,
setlists and starter rigs. Import `.haze`, BOSS Tone Studio `.tsl`, or a Tone Studio folder.

- `.tsl` holds what the amp can store and opens in Tone Studio.
- `.haze` holds the whole preset, rack and second amp included. It names the IRs and captures it needs
  but does not contain them.

<img src="docs/img/library.webp" alt="The library" width="100%">

### Plugin

`crates/haze-plugin` plays a library preset inside a DAW, without a GUI:

```sh
cargo build --profile plugin -p haze-plugin
cp target/plugin/libhaze_plugin.so ~/.clap/Haze.clap
```

For VST3 copy the same file to `~/.vst3/Haze.vst3/Contents/x86_64-linux/Haze.so`.
Tested with the test hosts of this repository, not yet in a DAW.

## Haze Keys

A separate program for the Yamaha PSR-E473. The keyboard makes the sound; the computer teaches, remembers
and switches. Beta: tried with a real keyboard on Linux only. English and Polish.

<table>
  <tr>
    <td width="50%" align="center"><img src="docs/img/keys-learn.webp" alt="Falling notes over a keyboard" width="100%"><br><sub>Learn: waits for the right key, scores you, brings the weakest bar back</sub></td>
    <td width="50%" align="center"><img src="docs/img/keys-songs.webp" alt="Song cards" width="100%"><br><sub>Songs: built in, or your own MIDI files</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/keys-play.webp" alt="Sounds and layers" width="100%"><br><sub>Play: ready sets, layers, split, looper, drums</sub></td>
    <td align="center"><img src="docs/img/keys-scenes.webp" alt="Scene list for a concert" width="100%"><br><sub>Scenes: the sound of every song, next one by pedal</sub></td>
  </tr>
</table>

Also: scales, arpeggios, chords and cadences in every key, note finding by ear or from the staff, a practice
diary, and the keyboard's sound in your computer headphones with WAV recording. `haze-keys --help`.

## Download

| | Haze | Haze Keys |
|---|---|---|
| **Linux x86_64** | [haze-linux-x86_64.tar.gz](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-linux-x86_64.tar.gz) | [haze-keys-linux-x86_64.tar.gz](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-keys-linux-x86_64.tar.gz) |
| **Windows 10 / 11** | [haze-windows-x86_64.zip](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-windows-x86_64.zip) | [haze-keys-windows-x86_64.zip](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-keys-windows-x86_64.zip) |
| **macOS 11+** | [haze-macos-universal.zip](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-macos-universal.zip) | not yet |

**Linux:** glibc 2.35+ with ALSA and fontconfig, Wayland or X11. No root needed:

```sh
tar xzf haze-linux-x86_64.tar.gz && haze-linux-x86_64/install.sh
```

```sh
tar xzf haze-keys-linux-x86_64.tar.gz && haze-keys-linux-x86_64/install-keys.sh
```

**Windows with ASIO (experimental, lower latency):** [haze-windows-x86_64-asio.zip](https://github.com/wiktor-jozwiak/haze/releases/latest/download/haze-windows-x86_64-asio.zip). This build is GPL-3.0 because of the Steinberg ASIO SDK; see the README inside.

**Windows:** unzip and run the `.exe`. For a KATANA install BOSS's USB driver first and close Tone Studio.
SmartScreen asks once (*More info → Run anyway*).

**macOS:** unzip, drag `Haze.app` to Applications, then allow it in *System Settings → Privacy & Security →
Open Anyway*. Allow microphone access, or the interface input stays silent.

Every release lists `SHA256SUMS`. All builds: [Releases](https://github.com/wiktor-jozwiak/haze/releases).

### Build from source

```sh
# Arch / CachyOS
sudo pacman -S --needed rust alsa-lib
# Debian / Ubuntu
sudo apt install cargo libasound2-dev libfontconfig-dev libxkbcommon-dev
```

```sh
git clone https://github.com/wiktor-jozwiak/haze
cd haze
packaging/install.sh        # Haze
packaging/install-keys.sh   # Haze Keys
```

### Command line

```sh
haze import ~/Downloads/my-tones.haze   # .haze, .tsl or a Tone Studio folder
haze import-windows                     # find Tone Studio on a mounted Windows partition
haze list                               # every tone in the library
haze import-ir ~/Downloads/some-ir-pack # cabinet IRs
haze tone3000 [--amp]                   # IR pack or NAM capture from TONE3000
haze tone --help                        # build tones, also for AI agents
haze sysex-dump                         # read-only report of the amp on USB
```

AI agents can make tones with `haze tone`: see the [tone creation guide](docs/agent-tones.md).

## Why it is light

The window is [Slint] with its **software renderer**: no OpenGL, no Vulkan, no GPU buffers, and it redraws
only what changed. The audio callback never allocates, and a test fails on the first allocation.

| What | Value | How |
|---|---|---|
| 10 s of audio, full chain with every block on | 0.71 s, 7.1 % of one core | `cargo test --release -p haze-dsp --test realtime realtime_factor -- --nocapture` |
| Allocations in the audio callback | 0 | `process_never_allocates` test |
| Binary size on Linux | 99 MB Haze (mostly the rendered gear), 22 MB Haze Keys | `ls -l target/release` |
| NAM standard WaveNet as the amp | 7.0 % of one core | `haze nam-bench`, measured on 0.6 |

Measured on a Ryzen 7 5700X at 48 kHz. Details and method: [DSP audit](docs/dsp-audit.md).
If you run Haze, send back **your** numbers in an issue: amp, firmware, interface, latency, CPU, memory.

## Privacy

- **Update check.** Once a day Haze asks GitHub for the latest release. It downloads nothing by itself.
  Switch it off in **Settings → Updates & privacy**.
- **Usage ping.** Off unless you say yes. At most once a day (once more for a new amp model): a random
  install id, version, OS, CPU architecture and amp family. No tone names, paths or port names, and the
  server ([`server/telemetry`](server/telemetry)) does not store your IP.

## Community

Questions, captures and tones: [Haze Discord](https://discord.gg/xSnKEjVyCu). Bugs and feature requests:
[issues](https://github.com/wiktor-jozwiak/haze/issues).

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
| `crates/katana-core` | KATANA parameter maps, SysEx, the `.tsl` codec, the library |
| `crates/katana-midi` | USB MIDI to the amp |
| `crates/haze-dsp` | the PC engine, realtime-safe |
| `crates/haze-plugin` | CLAP and VST3 around the engine |
| `crates/katana-studio` | the `haze` app: Slint UI and golden screenshot tests |
| `crates/katana-art` | textures and the Blender scripts that render the gear |
| `crates/haze-keys` | the Haze Keys app |
| `crates/psr-core`, `crates/psr-probe` | PSR-E473 protocol and a probe tool |
| `vendor/cpal` | cpal 0.15.3 with fixes for ALSA overruns and WASAPI rate conversion |
| `packaging/` | icons, desktop entries, installers, macOS bundle |
| `.github/workflows/build.yml` | tests and builds; a `v*` tag publishes the release |

Before a pull request read [CONTRIBUTING.md](CONTRIBUTING.md).

## Credits

Built on [Slint], [cpal], [midir], [rtrb], [RealFFT] and [hound]. Developed with the help of [Claude] by
Anthropic: a lot of the code, the tests and this page were written together with it.

<sub>Haze is not affiliated with BOSS, Roland or Yamaha. BOSS, KATANA, BOSS Tone Studio and Yamaha are
trademarks of their owners, named here only to describe what the programs work with.</sub>

[MIT](LICENSE) for code. Haze Acoustic uses 40 recordings from AVL-Drumkits Black Pearl by Glen MacArthur
under [CC BY-SA 3.0 with a music exception](crates/haze-dsp/kit/LICENSE.txt).

[Slint]: https://slint.dev
[cpal]: https://github.com/RustAudio/cpal
[midir]: https://github.com/Boddlnagg/midir
[rtrb]: https://github.com/mgeier/rtrb
[RealFFT]: https://github.com/HEnquist/realfft
[hound]: https://github.com/ruuda/hound
[Claude]: https://claude.ai
