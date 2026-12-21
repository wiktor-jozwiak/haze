//! Per-tone Studio rack. A/B compares amp patches through the same PC rack.
use super::{s, App, History};
use crate::{AssetRow, RackControl, RackRow};
use haze_dsp::{
    rack::{Block, Kind, Rack, LIMIT},
    Cmd,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use slint::{Model, VecModel};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nam: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ir: Option<String>,
}

/// Files a preset asks for: a name inside the library folder, or a full path outside it.
/// Index 0 is the NAM capture, 1 the cabinet IR. An empty slot follows the global choice.
pub(super) type Assets = [Option<String>; 2];

fn reference(path: &Path, dir: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldRack {
    version: u32,
    delays: Vec<OldDelay>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldDelay {
    id: u32,
    enabled: bool,
    model: i32,
    ms: i32,
    feedback: i32,
    mix: i32,
}

fn decode(data: Option<&Value>) -> Option<(Vec<Block>, Assets)> {
    let Some(value) = data else {
        return Some(Default::default());
    };
    let mut assets = Assets::default();
    let blocks = match value.get("version")?.as_u64()? {
        1 => {
            let old: OldRack = serde_json::from_value(value.clone()).ok()?;
            debug_assert_eq!(old.version, 1);
            old.delays
                .into_iter()
                .map(|d| Block {
                    id: d.id,
                    kind: Kind::Delay,
                    model: d.model,
                    enabled: d.enabled,
                    values: [d.ms, d.feedback, d.mix],
                    pre: false,
                })
                .collect()
        }
        2 => {
            let doc = serde_json::from_value::<Document>(value.clone()).ok()?;
            assets = [doc.nam, doc.ir];
            doc.blocks
        }
        _ => return None,
    };
    (blocks.len() <= LIMIT
        && blocks
            .iter()
            .enumerate()
            .all(|(i, b)| b.valid() && !blocks[..i].iter().any(|other| other.id == b.id)))
    .then_some((blocks, assets))
}

pub(super) struct Editor {
    blocks: Vec<Block>,
    saved: Vec<Block>,
    pub(super) assets: Assets,
    saved_assets: Assets,
    unsupported: Option<Value>,
    history: History<Vec<Block>>,
    rows: Rc<VecModel<RackRow>>,
    pub(super) retry: bool,
}

impl Editor {
    pub(super) fn open(data: Option<&Value>) -> Self {
        let parsed = decode(data);
        let unsupported = if parsed.is_none() {
            data.cloned()
        } else {
            None
        };
        let (blocks, assets) = parsed.unwrap_or_default();
        Self {
            history: History::new(blocks.clone()),
            saved: blocks.clone(),
            blocks,
            saved_assets: assets.clone(),
            assets,
            unsupported,
            rows: Rc::new(VecModel::default()),
            retry: false,
        }
    }

    pub(super) fn document(&self) -> Option<Value> {
        if self.unsupported.is_some() {
            return self.unsupported.clone();
        }
        (!self.blocks.is_empty() || self.assets != Assets::default()).then(|| {
            serde_json::to_value(Document {
                version: 2,
                blocks: self.blocks.clone(),
                nam: self.assets[0].clone(),
                ir: self.assets[1].clone(),
            })
            .unwrap()
        })
    }

    pub(super) fn dirty(&self) -> bool {
        self.blocks != self.saved || self.assets != self.saved_assets
    }

    pub(super) fn mark_saved(&mut self) {
        self.saved.clone_from(&self.blocks);
        self.saved_assets.clone_from(&self.assets);
        self.history.end_gesture();
    }
}

fn row(d: Block) -> RackRow {
    let models = d.kind.models();
    let [a, b, c] = std::array::from_fn(|i| {
        let c = d.kind.controls()[i];
        let v = d.values[i];
        RackControl {
            label: s(c.label),
            unit: s(c.unit),
            minimum: c.min,
            maximum: c.max,
            value: v,
        }
    });
    RackRow {
        label: s(models.iter().find(|t| t.0 == d.model).unwrap().1),
        enabled: d.enabled,
        pre: d.pre,
        variants: models.len() > 1,
        a,
        b,
        c,
    }
}

impl App {
    pub(super) fn send_rack(&mut self) {
        if let Some(e) = self.engine.as_mut() {
            self.rack.retry = !e.send(Cmd::SetRack(Rack::prepare(e.fs(), &self.rack.blocks)));
        }
    }

    pub(super) fn open_rack(&mut self, data: Option<&Value>) {
        let had_blocks = !self.rack.blocks.is_empty() || self.rack.retry;
        self.rack = Editor::open(data);
        self.ui().set_rack_rows(self.rack.rows.clone().into());
        self.refresh_rack();
        if had_blocks || !self.rack.blocks.is_empty() {
            self.send_rack();
        }
        self.apply_assets();
    }

    fn asset_dir(&self, kind: usize) -> PathBuf {
        if kind == 0 {
            crate::irlib::nam_dir(self.lib.root())
        } else {
            crate::irlib::dir(self.lib.root())
        }
    }

    /// Put the preset's pinned files into the engine; a slot it leaves empty goes back to
    /// the global choice if the previous preset had overridden it.
    pub(super) fn apply_assets(&mut self) {
        for kind in 0..2 {
            let pinned = self.rack.assets[kind].clone();
            let was = std::mem::replace(&mut self.from_pin[kind], pinned.is_some());
            if self.engine.is_none() || (pinned.is_none() && !was) {
                continue;
            }
            let remember = pinned.is_none();
            let global = [&self.pr.nam, &self.pr.ir][kind];
            let name = pinned.or_else(|| (!global.is_empty()).then(|| global.clone()));
            let path = name.map(|n| self.asset_dir(kind).join(n));
            match path.filter(|p| p.is_file()) {
                Some(p) if kind == 0 => self.load_nam(&p, remember),
                Some(p) => self.load_file(&p.to_string_lossy(), true, remember),
                None => self.builtin_asset(kind),
            }
        }
        self.refresh_assets();
    }

    /// Modelled amp or built-in cab, without forgetting the global choice.
    fn builtin_asset(&mut self, kind: usize) {
        self.current_asset[kind] = None;
        if kind == 0 {
            self.nam_gen += 1;
            self.nam_on = false;
        } else {
            self.user_ir = false;
            self.ui().set_ir_name(s("built-in (per amp)"));
        }
        self.sync_dsp();
    }

    pub(super) fn refresh_assets(&self) {
        let rows: Vec<AssetRow> = (0..2)
            .map(|kind| {
                let pinned = self.rack.assets[kind].as_ref();
                let missing = pinned.is_some_and(|n| !self.asset_dir(kind).join(n).is_file());
                AssetRow {
                    title: s(["Amp capture (NAM)", "Cabinet IR"][kind]),
                    name: s(pinned.map_or("follows the global choice", String::as_str)),
                    pinned: pinned.is_some(),
                    missing,
                    can_pin: self.current_asset[kind].is_some(),
                }
            })
            .collect();
        self.ui()
            .set_rack_assets(Rc::new(VecModel::from(rows)).into());
    }

    pub(super) fn asset_action(&mut self, op: &str, kind: i32, path: &str) {
        let kind = kind as usize;
        if self.hw || self.sel.is_none() || self.rack.unsupported.is_some() || kind > 1 {
            return;
        }
        let next = match op {
            "pin" => match &self.current_asset[kind] {
                Some(p) => Some(reference(p, &self.asset_dir(kind))),
                None => return,
            },
            "unpin" => None,
            "locate" => {
                let p = Path::new(path.trim().trim_matches(|c| c == '\'' || c == '"'));
                let ext = ["nam", "wav"][kind];
                let fits = p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
                if !fits || !p.is_file() {
                    return self.toast(format!("Choose an existing .{ext} file"), true);
                }
                let Ok(p) = p.canonicalize() else { return };
                Some(reference(&p, &self.asset_dir(kind)))
            }
            _ => return,
        };
        self.rack.assets[kind] = next;
        // pinning what already plays needs no reload
        if op == "pin" {
            self.from_pin[kind] = true;
            self.refresh_assets();
        } else {
            self.apply_assets();
        }
        self.refresh_rack();
    }

    fn refresh_rack(&self) {
        let ui = self.ui();
        let r = &self.rack;
        ui.set_rack_unsupported(r.unsupported.is_some());
        ui.set_rack_undo(r.history.can_undo());
        ui.set_rack_redo(r.history.can_redo());
        ui.set_ed_dirty(self.edit != self.saved || r.dirty());
        if r.rows.row_count() != r.blocks.len() {
            r.rows
                .set_vec(r.blocks.iter().copied().map(row).collect::<Vec<_>>());
        } else {
            for (i, d) in r.blocks.iter().enumerate() {
                r.rows.set_row_data(i, row(*d));
            }
        }
    }

    pub(super) fn rack_action(&mut self, op: &str, index: i32, value: i32) {
        if (self.hw && op != "revert") || self.sel.is_none() || self.rack.unsupported.is_some() {
            return;
        }
        if op == "revert" && self.rack.assets != self.rack.saved_assets {
            self.rack.assets.clone_from(&self.rack.saved_assets);
            self.apply_assets();
            self.refresh_rack();
        }
        let r = &mut self.rack;
        let i = index as usize;
        let mut next = r.blocks.clone();
        let count = next.len();
        let continuous = matches!(op, "a" | "b" | "c");
        if !continuous {
            r.history.end_gesture();
        }
        match op {
            "undo" => {
                let Some(v) = r.history.undo(&next) else {
                    return;
                };
                next = v;
            }
            "redo" => {
                let Some(v) = r.history.redo(&next) else {
                    return;
                };
                next = v;
            }
            "revert" => next.clone_from(&r.saved),
            "add" | "copy" if count < LIMIT => {
                let id = (1..).find(|id| next.iter().all(|b| b.id != *id)).unwrap();
                if op == "add" {
                    let kind = match value {
                        0 => Kind::Delay,
                        1 => Kind::Drive,
                        2 => Kind::Compressor,
                        3 => Kind::Eq,
                        4 => Kind::Modulation,
                        5 => Kind::Reverb,
                        _ => return,
                    };
                    // gain and dynamics pedals belong in front of the amp
                    let pre = matches!(kind, Kind::Drive | Kind::Compressor);
                    next.push(Block {
                        pre,
                        ..Block::new(id, kind)
                    });
                } else if i < count {
                    next.insert(i + 1, Block { id, ..next[i] });
                }
            }
            _ if i >= count => return,
            "remove" => {
                next.remove(i);
            }
            "up" if i > 0 => next.swap(i, i - 1),
            "down" if i + 1 < count => next.swap(i, i + 1),
            "bypass" => next[i].enabled = !next[i].enabled,
            "position" => next[i].pre = !next[i].pre,
            "move" if (value as usize) < count => {
                let item = next.remove(i);
                next.insert(value as usize, item);
            }
            "model" => {
                let models = next[i].kind.models();
                let n = models.iter().position(|t| t.0 == next[i].model).unwrap();
                next[i].model =
                    models[(n as i32 + value.signum()).rem_euclid(models.len() as i32) as usize].0;
            }
            "a" | "b" | "c" => {
                let k = (op.as_bytes()[0] - b'a') as usize;
                let control = next[i].kind.controls()[k];
                next[i].values[k] = value.clamp(control.min, control.max);
            }
            _ => return,
        }
        // listed in signal order: everything in front of the amp first
        next.sort_by_key(|b| !b.pre);
        if next == r.blocks {
            return;
        }
        r.blocks = next;
        r.history.commit(&r.blocks, std::time::Instant::now());
        if !continuous {
            r.history.end_gesture();
        }
        if continuous || op == "bypass" {
            if let Some(e) = self.engine.as_mut() {
                r.retry |= !e.send(Cmd::EditRackBlock(r.blocks[i]));
            }
        } else {
            self.send_rack();
        }
        self.refresh_rack();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_future_documents_survive_saves() {
        assert_eq!(Editor::open(None).document(), None);
        let future = serde_json::json!({"version":2,"delays":[],"ir":"lost.wav"});
        let editor = Editor::open(Some(&future));
        assert!(editor.unsupported.is_some());
        assert_eq!(editor.document(), Some(future));
    }

    #[test]
    fn pinned_files_round_trip_without_blocks() {
        let dir = Path::new("/lib/ir");
        assert_eq!(reference(&dir.join("a/b.wav"), dir), "a/b.wav");
        assert_eq!(reference(Path::new("/x/c.wav"), dir), "/x/c.wav");
        let doc = serde_json::json!({"version":2,"blocks":[],"ir":"lost.wav"});
        let editor = Editor::open(Some(&doc));
        assert!(editor.unsupported.is_none() && !editor.dirty());
        assert_eq!(editor.assets, [None, Some("lost.wav".into())]);
        assert_eq!(editor.document(), Some(doc));
    }

    #[test]
    fn reject_invalid_racks() {
        let delay = Block::new(1, Kind::Delay);
        for blocks in [
            vec![delay, delay],
            vec![Block {
                values: [0, 0, 0],
                ..delay
            }],
            vec![Block { model: 99, ..delay }],
            (1..=5).map(|id| Block::new(id, Kind::Drive)).collect(),
        ] {
            assert!(decode(Some(&serde_json::json!({"version":2,"blocks":blocks}))).is_none());
        }
    }

    #[test]
    fn old_delays_upgrade_in_order_with_their_settings() {
        let old = serde_json::json!({"version":1,"delays":[
            {"id":5,"enabled":false,"model":8,"ms":470,"feedback":27,"mix":32},
            {"id":2,"enabled":true,"model":1,"ms":210,"feedback":9,"mix":51}
        ]});
        let editor = Editor::open(Some(&old));
        assert_eq!(
            editor.blocks[0],
            Block {
                id: 5,
                kind: Kind::Delay,
                enabled: false,
                model: 8,
                values: [470, 27, 32],
                pre: false,
            }
        );
        assert_eq!(editor.blocks[1].id, 2);
        let doc = editor.document().unwrap();
        assert_eq!(doc["version"], 2);
        assert_eq!(decode(Some(&doc)).unwrap().0, editor.blocks);
    }
}
