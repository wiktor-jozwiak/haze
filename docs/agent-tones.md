# Creating Haze tones with an AI agent

Use `haze tone` for BOSS KATANA MkII and Gen 3 presets. Commands work without a connected amp or a running Haze window. If building from a checkout, run `cargo build -p katana-studio` and use `./target/debug/haze` in place of `haze`.

1. Determine the target amp and musical goal. Use `--model mk2` or `--model gen3`. If the amp generation is unknown, state the generation you assumed. Use the guitar and pickup information when available to decide how much gain, bass and treble to start with.
2. Run `haze tone presets` and choose a starting preset. For an existing library tone, run `haze tone list` and use its ID as `--base ID`. The base determines the model. With neither option Haze uses the selected model's factory parameter defaults. The default model is MkII.
3. Build a preview. Choose an amp voicing, use gain and EQ to shape it, then set the effect types and adjust their controls. Use the controls and ranges from `--details` or `haze tone inspect ID`. The effect type must precede controls that depend on that type. Quote multiword values and parameter keys with shell metacharacters.
4. Check the returned amp, effects and settings. Try one or two purposeful adjustments if the requested sound suggests different variants. For example, reduce gain and tighten the low end for rhythm, or add mids and a quiet tempo-matched delay for lead. A preview describes the patch settings. Audition the exported or saved tone on the target rig to judge the sound.
5. Repeat the final recipe with `--save` to add it to the Haze library, or `--out path.tsl` for a standalone BOSS Tone Studio file. Report the resulting ID or file path and any conversion warnings.

## Examples

```sh
# Tight MkII rhythm with short ambience. Preview only.
haze tone build 'Tight Rhythm' --model mk2 --preset 'Modern Metal' \
  gain=72 bass=48 middle=51 treble=60 delay=off reverb.effect-level=10

# Gen 3 clean lead with eighth-note echoes at 80 BPM (30000 / BPM).
haze tone build 'Indie Clean' --model gen3 --preset 'Glass Clean' \
  amp=CLEAN gain=33 mod=CHORUS delay=DIGITAL delay.time=375 \
  delay.feedback=23 delay.effect-level=22 reverb=PLATE reverb.effect-level=23 \
  --out Indie-Clean.tsl

# Find an existing tone, inspect its controls, then create a copy with more mids.
haze tone list
haze tone inspect '<id>'
haze tone build 'Lead Lift' --base '<id>' middle=68 reverb.effect-level=18 --save
```

## Command conventions

- `haze tone schema gen3 delay` searches writable parameter definitions by block, parameter ID or display name. It also reports available amp and effect types. Use the exact `BLOCK.PRM` key when you need direct access to a parameter, including inactive colour slots. Prefer named amp and effect aliases for edits that must also update MkII panel state and colour memory.
- Use `amp`, `gain`, `bass`, `middle`, `treble`, `presence` and `volume` for the amp. Use an effect key like `delay`, `delay-2`, `mod`, `booster`, `reverb` or `gate` with `ON`, `OFF` or a supported type label. Setting a type enables an effect in its current colour. Controls such as `delay.time` apply to that colour. For a variation, use a single quoted argument such as `'amp=CLEAN VARIATION'`.
- A library copy made with `--base` keeps the base tone's PC Studio settings (rack, pinned files, cabinet mix, second amp). A TSL export carries the patch only.
- Names must fit the Katana's 16-character limit and use ASCII characters from space through `}`, without padding. A library lookup accepts IDs or a unique exact name, ignoring ASCII case. Use IDs in automation.
- Successful commands return one JSON value on stdout except help. Errors go to stderr with exit code 2 for invalid input or 1 for I/O failures. Handle the exit code before reading results. `--details` includes the controls of the selected effect types and their values, ranges and choice labels.
- Repeating the same save returns the existing ID if the library already contains an identical patch. `.tsl` export creates a new file and reports an error if the path already exists. Serialize saves to the same library to avoid running parallel read-and-deduplicate operations against stale snapshots.
- To try recipes in an isolated library, point `KATANA_STUDIO_LIBRARY` to a scratch directory. `--preset` with `--model gen3` converts the MkII preset using Haze's existing converter. Check `warnings` and the resulting effect states when shopping for a preset.
