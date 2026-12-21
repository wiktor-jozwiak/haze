use crate::{panel::Panel, templates::TEMPLATES};
use katana_core::chain::Node;
use katana_core::map::{amp_name, Key, ParamKind, ParamRef};
use katana_core::{Library, Model, Patch, Tone};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::Path;

const HELP: &str = "Create and inspect BOSS KATANA tones without hardware.

  haze tone presets
  haze tone list
  haze tone schema <mk2|gen3> [search]
  haze tone inspect <id|exact-name>
  haze tone build <name> [--model mk2|gen3] [--preset NAME | --base ID]
                        [key=value ...] [--details] [--save | --out FILE.tsl]

Start from a preset, a library tone, or the amp defaults. Build previews in JSON
by default. Use --details to list editable controls. Use gain=45, amp=CLEAN, delay=DIGITAL, delay.time=375,
reverb=PLATE, reverb.effect-level=25, or any BLOCK.PRM=value from schema.
Use OFF to disable an effect. Quote settings or names that contain spaces.
See docs/agent-tones.md for recipes.";

type Result<T> = std::result::Result<T, String>;

pub fn run(root: &Path, args: &[String]) -> i32 {
    if args.is_empty() || matches!(args[0].as_str(), "help" | "--help" | "-h") {
        println!("{HELP}");
        return 0;
    }
    let mut status = 2;
    let value = command(root, args, &mut status);
    match value {
        Ok(value) => {
            let mut out = io::stdout().lock();
            match serde_json::to_writer(&mut out, &value)
                .map_err(io::Error::other)
                .and_then(|_| writeln!(out))
            {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("haze tone: {error}");
                    1
                }
            }
        }
        Err(error) => {
            eprintln!("haze tone: {error}");
            status
        }
    }
}

fn command(root: &Path, args: &[String], status: &mut i32) -> Result<Value> {
    match args {
        [cmd] if cmd == "presets" => Ok(json!(TEMPLATES
            .iter()
            .map(|t| json!({"name": t.name, "style": t.style, "description": t.blurb}))
            .collect::<Vec<_>>())),
        [cmd] if cmd == "list" => {
            let lib = open(root, status)?;
            Ok(json!(lib
                .tones
                .iter()
                .map(|t| json!({
                    "id": t.id, "name": t.name, "model": model_name(t.patch.model()),
                    "amp": t.patch.summary().amp, "origin": t.origin
                }))
                .collect::<Vec<_>>()))
        }
        [cmd, model, filter @ ..] if cmd == "schema" && filter.len() <= 1 => {
            let model = parse_model(model)?;
            let query = filter.first().map_or(String::new(), |s| s.to_lowercase());
            let panel = Panel::for_model(model);
            let parameters: Vec<_> = parameters(model)
                .filter(|r| {
                    let p = r.param;
                    [r.block_def().key, p.prm, p.name]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&query))
                        || raw_key(*r).to_ascii_lowercase().contains(&query)
                })
                .map(|r| describe(r, None))
                .collect();
            Ok(json!({
                "model": model_name(model), "parameters": parameters,
                "amp_types": amp_types(&panel), "effects": effects(&panel, &Patch::new(model), View::Schema)
            }))
        }
        [cmd, id] if cmd == "inspect" => {
            let lib = open(root, status)?;
            let tone = find(&lib, id)?;
            Ok(
                json!({"id": tone.id, "tone": summary(&Panel::for_model(tone.patch.model()), &tone.patch, View::Details)}),
            )
        }
        [cmd, name, rest @ ..] if cmd == "build" => build(root, name, rest, status),
        _ => Err("invalid arguments. Run 'haze tone --help'.".into()),
    }
}

fn io_result<T>(result: io::Result<T>, status: &mut i32) -> Result<T> {
    result.map_err(|error| {
        *status = 1;
        error.to_string()
    })
}

fn open(root: &Path, status: &mut i32) -> Result<Library> {
    io_result(Library::open(root), status)
}

fn find<'a>(lib: &'a Library, query: &str) -> Result<&'a Tone> {
    if let Some(tone) = lib.tone(query) {
        return Ok(tone);
    }
    let mut matches = lib
        .tones
        .iter()
        .filter(|t| t.name.eq_ignore_ascii_case(query));
    match (matches.next(), matches.next()) {
        (Some(tone), None) => Ok(tone),
        (Some(_), Some(_)) => Err(format!(
            "ambiguous tone '{query}'. Use an ID from 'haze tone list'."
        )),
        _ => Err(format!("unknown tone '{query}'. Run 'haze tone list'.")),
    }
}

fn model_name(model: Model) -> &'static str {
    match model {
        Model::Mk2 => "mk2",
        Model::Gen3 => "gen3",
    }
}

fn parse_model(s: &str) -> Result<Model> {
    match s {
        "mk2" => Ok(Model::Mk2),
        "gen3" => Ok(Model::Gen3),
        _ => Err(format!("unknown model '{s}'. Choose mk2 or gen3.")),
    }
}

#[derive(Default)]
struct BuildOptions<'a> {
    model: Option<Model>,
    preset: Option<&'a str>,
    base: Option<&'a str>,
    out: Option<&'a str>,
    save: bool,
    details: bool,
    settings: Vec<(&'a str, &'a str)>,
}

impl<'a> BuildOptions<'a> {
    fn parse(mut args: &'a [String]) -> Result<Self> {
        let mut options = Self::default();
        while let Some((arg, rest)) = args.split_first() {
            args = rest;
            match arg.as_str() {
                "--save" if !options.save => options.save = true,
                "--details" if !options.details => options.details = true,
                "--model" | "--preset" | "--base" | "--out" => {
                    let Some((value, rest)) =
                        args.split_first().filter(|(v, _)| !v.starts_with("--"))
                    else {
                        return Err(format!("{arg} requires a value"));
                    };
                    args = rest;
                    match arg.as_str() {
                        "--model" if options.model.is_none() => {
                            options.model = Some(parse_model(value)?)
                        }
                        "--preset" if options.preset.is_none() => options.preset = Some(value),
                        "--base" if options.base.is_none() => options.base = Some(value),
                        "--out" if options.out.is_none() => options.out = Some(value),
                        _ => return Err(format!("{arg} was given more than once")),
                    }
                }
                s if !s.starts_with("--") => {
                    let (key, value) = s
                        .split_once('=')
                        .ok_or_else(|| format!("expected key=value, got '{s}'"))?;
                    options.settings.push((key.trim(), value.trim()));
                }
                _ => return Err(format!("unexpected argument '{arg}'")),
            }
        }
        if options.preset.is_some() && options.base.is_some() {
            return Err("choose either --preset or --base".into());
        }
        if options.save && options.out.is_some() {
            return Err("choose either --save or --out".into());
        }
        Ok(options)
    }
}

fn build(root: &Path, name: &str, args: &[String], status: &mut i32) -> Result<Value> {
    if name.is_empty()
        || name.trim() != name
        || name.len() > 16
        || !name.bytes().all(|b| (b' '..=b'}').contains(&b))
    {
        return Err("use a 1–16 character Katana name without leading/trailing spaces (ASCII space through '}')".into());
    }
    let opts = BuildOptions::parse(args)?;
    let mut lib = opts.base.map(|_| open(root, status)).transpose()?;
    let model = opts.model.unwrap_or_default();
    let mut warnings = Vec::new();
    let mut studio = None;
    let mut patch =
        if let Some(base) = opts.base {
            let tone = find(lib.as_ref().unwrap(), base)?;
            studio = tone.studio.clone();
            let patch = &tone.patch;
            if opts.model.is_some_and(|target| target != patch.model()) {
                return Err(format!(
                    "base tone uses {}. Omit --model or match the base.",
                    model_name(patch.model())
                ));
            }
            patch.clone()
        } else if let Some(preset) = opts.preset {
            let template = TEMPLATES
                .iter()
                .find(|t| t.name.eq_ignore_ascii_case(preset))
                .ok_or_else(|| format!("unknown preset '{preset}'. Run 'haze tone presets'."))?;
            let patch = template.build(&Panel::new());
            if model == Model::Gen3 {
                let (mut converted, lost) = katana_core::convert::mk2_to_gen3(&patch);
                // BTS conversion reads the MkII panel knob snapshot. Templates store their gain
                // in the actual amp parameter, so transfer that setting explicitly.
                let gain = Panel::gen3().knobs[0].r;
                converted.set(gain, patch.summary().gain);
                warnings.extend(lost.into_iter().map(|section| {
                    format!("Gen 3 preset conversion substituted a type in {section}")
                }));
                converted
            } else {
                patch
            }
        } else {
            Patch::new(model)
        };
    let panel = Panel::for_model(patch.model());
    for (key, value) in opts.settings {
        apply(&panel, &mut patch, key, value)?;
    }
    patch.set_name(name);
    let view = if opts.details {
        View::Details
    } else {
        View::Summary
    };
    let mut response =
        json!({"tone": summary(&panel, &patch, view), "warnings": warnings, "action": "preview"});
    if opts.save {
        let mut lib = match lib.take() {
            Some(lib) => lib,
            None => open(root, status)?,
        };
        let (id, created) = io_result(lib.add_with_studio(patch, "Haze CLI", "", studio), status)?;
        response["action"] = json!("save");
        response["id"] = json!(id);
        response["created"] = json!(created);
    } else if let Some(out) = opts.out {
        let path = Path::new(out);
        if !path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("tsl"))
        {
            return Err("--out requires a .tsl file".into());
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = io_result(tempfile::NamedTempFile::new_in(parent), status)?;
        let tsl = katana_core::tsl::write(name, &[(&patch, "")]);
        io_result(temp.write_all(tsl.as_bytes()), status)?;
        io_result(temp.persist_noclobber(path).map_err(|e| e.error), status)?;
        response["action"] = json!("export");
        response["out"] = json!(out);
    }
    Ok(response)
}

fn parameters(model: Model) -> impl Iterator<Item = ParamRef> {
    model
        .blocks()
        .iter()
        .enumerate()
        .filter(move |(b, _)| !model.read_only(*b))
        .flat_map(move |(block, def)| {
            def.params
                .iter()
                .filter(|p| !p.prm.is_empty() && p.kind != ParamKind::Text && p.min < p.max)
                .map(move |param| ParamRef {
                    model,
                    block,
                    param,
                })
        })
}

fn raw_key(r: ParamRef) -> String {
    format!("{}.{}", r.block_def().key, r.param.prm)
}

fn choices(r: ParamRef) -> Vec<(i16, String)> {
    if r.param.prm == "PRM_PREAMP_A_TYPE" {
        return (r.param.min..=r.param.max)
            .map(|v| (v, amp_name(v)))
            .collect();
    }
    r.param
        .labels
        .iter()
        .map(|&(v, name)| (v, name.to_string()))
        .collect()
}

fn describe(r: ParamRef, patch: Option<&Patch>) -> Value {
    let p = r.param;
    let mut info = json!({
        "key": raw_key(r), "name": p.name, "min": p.min, "max": p.max,
        "default": p.init, "choices": choices(r),
    });
    if let Some(patch) = patch {
        info["value"] = json!(patch.get(r));
    }
    info
}

fn alias(label: &str) -> String {
    label.to_ascii_lowercase().replace(' ', "-")
}

fn amp_types(panel: &Panel) -> Vec<String> {
    let types = choices(panel.amp_type);
    if panel.model == Model::Mk2 {
        types.into_iter().map(|(_, label)| label).collect()
    } else {
        types
            .into_iter()
            .flat_map(|(_, label)| [label.clone(), format!("{label} VARIATION")])
            .collect()
    }
}

fn controls(panel: &Panel, patch: &Patch, node: &crate::panel::NodeDef) -> Vec<(String, ParamRef)> {
    panel
        .sections(node, patch)
        .iter()
        .flat_map(|s| panel.section_params(s, patch))
        .filter(|r| !r.param.prm.is_empty() && !matches!(r.param.name, "TYPE" | "SW"))
        .map(|r| {
            let label = match (node.node, r.param.name) {
                (Node::Delay | Node::Delay2, "DELAY TIME") | (Node::Reverb, "REVERB TIME") => {
                    "TIME"
                }
                (_, label) => label,
            };
            (format!("{}.{}", alias(node.title), alias(label)), r)
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Schema,
    Summary,
    Details,
}

fn effects(panel: &Panel, patch: &Patch, view: View) -> Vec<Value> {
    panel
        .nodes
        .iter()
        .filter_map(|node| {
            let sw = node.sw?;
            let ty = panel.ty(node, patch);
            let mut effect = json!({"key": alias(node.title)});
            if view != View::Summary {
                effect["types"] = json!(ty.map(choices).unwrap_or_default());
            }
            if view != View::Schema {
                effect["enabled"] = json!(patch.get(sw) != 0);
                effect["type"] = json!(ty.and_then(|r| r.param.label(patch.get(r))));
            }
            if view == View::Details {
                let all = controls(panel, patch, node);
                effect["controls"] = json!(all
                    .iter()
                    .map(|(key, r)| {
                        let mut control = describe(*r, Some(patch));
                        if all.iter().filter(|(other, _)| other == key).count() == 1 {
                            control["alias"] = json!(key);
                        }
                        control
                    })
                    .collect::<Vec<_>>());
            }
            Some(effect)
        })
        .collect()
}

fn summary(panel: &Panel, patch: &Patch, view: View) -> Value {
    let amp = patch.summary();
    json!({
        "name": amp.name, "model": model_name(patch.model()), "amp": amp.amp,
        "knobs": panel.knobs.iter().map(|k| {
            let mut info = describe(k.r, Some(patch));
            info["alias"] = json!(alias(k.label));
            info
        }).collect::<Vec<_>>(),
        "effects": effects(panel, patch, view),
    })
}

fn set(patch: &mut Patch, r: ParamRef, value: &str) -> Result<i16> {
    let options = choices(r);
    let v = value.parse::<i16>().ok().or_else(|| {
        options
            .iter()
            .find(|(_, label)| label.eq_ignore_ascii_case(value))
            .map(|(v, _)| *v)
    });
    let p = r.param;
    let Some(v) = v.filter(|v| {
        (p.min..=p.max).contains(v) && (options.is_empty() || options.iter().any(|(n, _)| n == v))
    }) else {
        let expected = if options.is_empty() {
            format!("{}..{}", p.min, p.max)
        } else {
            options
                .iter()
                .map(|(v, l)| format!("{v} ({l})"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        return Err(format!(
            "{}: invalid value '{value}', expected {expected}",
            raw_key(r)
        ));
    };
    patch.set(r, v);
    Ok(v)
}

fn write_byte(patch: &mut Patch, block: usize, offset: usize, value: u8) {
    let mut bytes = patch.block(block).to_vec();
    bytes[offset] = value;
    patch.set_block(block, &bytes);
}

fn set_amp(panel: &Panel, patch: &mut Patch, value: &str) -> Result<()> {
    if patch.model() == Model::Gen3 {
        let upper = value.to_ascii_uppercase();
        let base = upper.strip_suffix(" VARIATION");
        set(patch, panel.amp_type, base.unwrap_or(&upper))?;
        let variation = ParamRef::find_in(
            Model::Gen3,
            "AMP",
            Key::Prm("PRMID_PATCH_AMP_PREAMP_VARIATION"),
        )
        .expect("Gen 3 amp variation");
        patch.set(variation, i16::from(base.is_some()));
    } else {
        set(patch, panel.amp_type, value)?;
        if let Some((family, variation)) = patch.amp_family() {
            write_byte(patch, crate::panel::STATUS, 0, family as u8);
            write_byte(patch, crate::panel::STATUS, 12, u8::from(variation));
        }
    }
    Ok(())
}

fn apply(panel: &Panel, patch: &mut Patch, key: &str, value: &str) -> Result<()> {
    if key.eq_ignore_ascii_case("amp") {
        return set_amp(panel, patch, value);
    }
    if let Some(k) = panel
        .knobs
        .iter()
        .find(|k| k.label.eq_ignore_ascii_case(key))
    {
        return set(patch, k.r, value).map(|_| ());
    }
    let (group, field) = key
        .split_once('.')
        .map_or((key, None), |(g, f)| (g, Some(f)));
    if let Some(node) = panel
        .nodes
        .iter()
        .find(|d| d.sw.is_some() && alias(d.title).eq_ignore_ascii_case(group))
    {
        if field.is_none() {
            let on = !value.eq_ignore_ascii_case("off");
            let ty = match value.to_ascii_lowercase().as_str() {
                "on" | "off" => None,
                _ => {
                    let r = panel
                        .ty(node, patch)
                        .ok_or_else(|| format!("{group} accepts ON or OFF"))?;
                    Some(set(patch, r, value)?)
                }
            };
            patch.set(node.sw.unwrap(), i16::from(on));
            if let (Some(variant), Some(rb)) = (node.variant, panel.routing_block) {
                let colour = patch.block(rb)[variant.sel].min(2);
                if let Some(ty) = ty {
                    write_byte(patch, rb, variant.asgn + usize::from(colour), ty as u8);
                }
                let shared_on = panel.nodes.iter().any(|d| {
                    d.variant.is_some_and(|v| v.led == variant.led)
                        && d.sw.is_some_and(|r| patch.get(r) != 0)
                });
                write_byte(
                    patch,
                    crate::panel::STATUS,
                    variant.led,
                    if shared_on { colour + 1 } else { 0 },
                );
            }
            return Ok(());
        }
        let mut matches = controls(panel, patch, node)
            .into_iter()
            .filter(|(alias, _)| alias.eq_ignore_ascii_case(key));
        if let (Some((_, r)), None) = (matches.next(), matches.next()) {
            return set(patch, r, value).map(|_| ());
        }
    }
    if let Some(r) = parameters(panel.model).find(|r| raw_key(*r).eq_ignore_ascii_case(key)) {
        return set(patch, r, value).map(|_| ());
    }
    Err(format!("unknown or ambiguous parameter '{key}'. Inspect the patch controls or run 'haze tone schema {} <search>'.", model_name(panel.model)))
}
