//! Search, favourites and audition of the gear browser.
//!
//! An audition changes what the engine plays and nothing else: the preset is changed for the
//! length of the send and put back at once, so it is never marked dirty and undo never sees it.
//! Ending it sends the preset as it is again.
use super::super::rack_ui::{model_name, reference, starts_pre, Cab, Dual, Editor, KINDS};
use super::super::{s, with_app, App};
use super::{node_of, relocate, Place, NEW_AMP, NEW_CAB, NEW_RACK, NEW_TYPE, OFF_CHAIN};
use crate::templates::Template;
use crate::{BlockChip, DragItem, GearAsset, GearModel, TemplateRow};
use haze_dsp::rack::Block;
use haze_dsp::rack::Kind;
use haze_dsp::{Cmd, Fx, Seg, Unit, P};
use katana_core::chain::Node;
use slint::{Model, VecModel};
use std::path::PathBuf;
use std::rc::Rc;

/// What has to be sent again when the audition ends.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) enum Heard {
    #[default]
    Nothing,
    /// blocks and rack
    Chain,
    /// the modelled amp
    Voicing,
    /// a capture in the amp
    Capture,
    Cab,
    Dual,
}

fn none() -> DragItem {
    DragItem {
        kind: -1,
        index: 0,
        section: 0,
        model: 0,
    }
}

fn same(a: &DragItem, b: &DragItem) -> bool {
    (a.kind, a.index, a.model) == (b.kind, b.index, b.model)
}

/// Every word of the query somewhere in the text.
pub(super) fn matches(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    let query = query.to_lowercase();
    query.split_whitespace().all(|w| text.contains(w))
}

impl App {
    /// Show the effects that the search and the favourites filter leave.
    pub(super) fn find_effects(&self) {
        let ui = self.ui();
        let mut found: Vec<GearModel> = Vec::new();
        for group in ui.get_gear_effects().iter() {
            for m in group.models.iter() {
                let text = format!("{} {} {}", m.name, group.title, m.tag);
                if (!self.gear_fav_only || m.fav) && matches(&self.gear_query, &text) {
                    found.push(m);
                }
            }
        }
        ui.set_gear_found(Rc::new(VecModel::from(found)).into());
    }

    pub(in super::super) fn find_assets(&self) {
        let ui = self.ui();
        let shown = |all: slint::ModelRc<GearAsset>| -> slint::ModelRc<GearAsset> {
            let left: Vec<GearAsset> = all
                .iter()
                .filter(|a| !self.gear_fav_only || a.fav)
                .filter(|a| matches(&self.gear_query, &format!("{} {}", a.name, a.about)))
                .collect();
            Rc::new(VecModel::from(left)).into()
        };
        ui.set_gear_amps_shown(shown(ui.get_gear_amps()));
        let size = ui.get_gear_cab_size();
        let mut cabs: Vec<GearAsset> = (ui.get_gear_cabs().iter())
            .filter(|a| {
                let stock = a.key.starts_with("haze:");
                let bass = stock && a.name.contains("Bass");
                match size {
                    1 | 2 => !bass && a.look.shape == size,
                    3 => !bass && a.look.shape == 4,
                    4 => bass,
                    5 => !stock,
                    _ => true,
                }
            })
            .collect();
        // the cabinets that came with Haze, then the files
        cabs.sort_by_key(|a| !a.key.starts_with("haze:"));
        ui.set_gear_cabs_shown(shown(Rc::new(VecModel::from(cabs)).into()));
    }

    pub(in super::super) fn gear_search(&mut self, query: &str, fav_only: bool) {
        self.audition_end();
        self.gear_query = query.to_string();
        self.gear_fav_only = fav_only;
        self.find_effects();
        self.find_assets();
    }

    /// What a favourite is stored as: names, so that a new piece of gear moves nothing.
    fn gear_key(&self, item: &DragItem) -> Option<String> {
        let ui = self.ui();
        let i = item.index as usize;
        match item.kind {
            NEW_AMP => ui
                .get_gear_amps()
                .row_data(i)
                .map(|a| format!("amp:{}", a.key)),
            NEW_CAB => ui
                .get_gear_cabs()
                .row_data(i)
                .map(|a| format!("cab:{}", a.key)),
            _ => ui.get_gear_effects().iter().find_map(|g| {
                let m = g.models.iter().find(|m| same(&m.item, item))?;
                Some(format!("{}:{}", m.tag.to_lowercase(), m.name))
            }),
        }
    }

    pub(in super::super) fn gear_favourite(&mut self, item: &DragItem) {
        let Some(key) = self.gear_key(item) else {
            return;
        };
        if !self.favs.remove(&key) {
            self.favs.insert(key);
        }
        self.save_ui();
        self.rack_action("browse", 0, 0);
    }

    /// The ear of a piece in the browser: hear it, or stop hearing it. `target`: where the
    /// browser would put it (`position`, `amp-target` or `cab-target`).
    pub(in super::super) fn gear_audition(&mut self, item: &DragItem, target: i32) {
        let ui = self.ui();
        let again = same(&ui.get_gear_heard(), item) && ui.get_gear_heard_target() == target;
        self.audition_end();
        if again || self.hw || self.sel.is_none() || self.rack.unsupported() {
            return;
        }
        let heard = match item.kind {
            NEW_RACK | NEW_TYPE | OFF_CHAIN => self.hear_effect(item, target),
            NEW_AMP if target == 0 => self.hear_amp(item.index),
            NEW_AMP => self.hear_dual(|a, d| a.voice_for(d, item.index)),
            NEW_CAB if target == 0 => self.hear_cab(item.index),
            NEW_CAB if target == 1 => self.hear_second_mic(item.index),
            NEW_CAB => self.hear_dual(|a, d| {
                d.ir = match usize::try_from(item.index) {
                    Ok(i) => Some(a.library_ir(i)?),
                    Err(_) => None,
                };
                Some(())
            }),
            _ => None,
        };
        if let Some(heard) = heard {
            self.heard = heard;
            ui.set_gear_heard(item.clone());
            ui.set_gear_heard_target(target);
        }
    }

    /// Put the engine back on the preset.
    pub(in super::super) fn audition_end(&mut self) {
        let heard = std::mem::take(&mut self.heard);
        if heard == Heard::Nothing {
            return;
        }
        self.ui().set_gear_heard(none());
        match heard {
            Heard::Nothing => {}
            Heard::Chain => {
                self.sync_dsp();
                self.send_rack();
            }
            Heard::Voicing => self.sync_dsp(),
            Heard::Capture => {
                self.heard_gen += 1;
                self.sync_dsp();
                // the engine still holds the auditioned capture: silent until ours is back
                if self.nam_on {
                    self.dsp.set(P::NamOn, 0.0);
                    if let Some(path) = self.current_asset[0].clone() {
                        self.hear_capture(path, true);
                    }
                }
            }
            Heard::Cab => {
                self.send_cab();
                self.sync_dsp();
            }
            Heard::Dual => self.send_dual(true),
        }
    }

    fn edit_eq2_on(&mut self) {
        let sw = crate::app::eq2_switch_ref(self.edit.model());
        if let Some(r) = sw {
            self.edit.set(r, 1);
        }
    }

    fn hear_effect(&mut self, item: &DragItem, side: i32) -> Option<Heard> {
        if let Err(e) = self.check(item, None) {
            self.toast(e, true);
            return None;
        }
        let edit = self.edit.clone();
        let rig = self.rack.rig.clone();
        let i = item.index as usize;
        let unit = match item.kind {
            NEW_RACK => {
                let kind = KINDS.get(i)?.0;
                let id = self.rack.free_id();
                let pre = side == 1 || (side == 0 && starts_pre(kind));
                let mut block = Block::new(id, kind);
                block.set_model(item.model);
                block.pre = pre;
                self.rack.rig.blocks.push(block);
                Unit::Rack(id)
            }
            _ => {
                let fx = if item.kind == NEW_TYPE {
                    self.block_for(item.index, item.model, None).ok()?
                } else {
                    *Fx::ALL.get(i)?
                };
                let node = node_of(fx);
                let d = self.panel.node(node);
                if item.kind == NEW_TYPE {
                    if let Some(ty) = self.panel.ty(d, &self.edit) {
                        self.edit.set(ty, item.model as i16);
                    }
                }
                if fx == Fx::Eq2 {
                    self.edit_eq2_on();
                } else if let Some(sw) = d.sw {
                    self.edit.set(sw, 1);
                }
                self.rack.rig.hidden.retain(|f| *f != fx);
                Unit::Fx(fx)
            }
        };
        if side != 0 {
            let mut route = self.route();
            let seg = if side == 1 { Seg::Pre } else { Seg::Main };
            let mut next = self.rack.rig.clone();
            relocate(&mut route, &mut next, unit, Place::At(seg, usize::MAX));
            next.order = Some(route);
            self.rack.rig = next;
        }
        self.sync_dsp();
        self.send_rack();
        self.edit = edit;
        self.rack.rig = rig;
        Some(Heard::Chain)
    }

    fn hear_amp(&mut self, index: i32) -> Option<Heard> {
        let voicings = haze_dsp::blocks::VOICINGS.len() as i32;
        if (1..=voicings).contains(&index) {
            let was = (self.rack.rig.voicing, self.nam_on);
            (self.rack.rig.voicing, self.nam_on) = (Some(index - 1), false);
            self.sync_dsp();
            (self.rack.rig.voicing, self.nam_on) = was;
            return Some(Heard::Voicing);
        }
        let i = usize::try_from(index - voicings - 1).ok()?;
        let name = self.captures().get(i)?.clone();
        self.engine.as_ref()?;
        self.heard_gen += 1;
        self.hear_capture(crate::irlib::nam_dir(self.lib.root()).join(name), false);
        Some(Heard::Capture)
    }

    /// Load a capture into the engine without telling the app. `back`: it is the preset's own.
    fn hear_capture(&mut self, path: PathBuf, back: bool) {
        let Some(fs) = self.engine.as_ref().map(|e| e.fs()) else {
            return;
        };
        let (gen, nam_gen) = (self.heard_gen, self.nam_gen);
        let rig = crate::t3k::credit(&path).map(|c| c.has_cab());
        let _ = std::thread::Builder::new()
            .name("haze-nam".into())
            .spawn(move || {
                let amp = haze_dsp::nam::NamAmp::load_with(&path, fs, rig);
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(|a| {
                        if a.heard_gen != gen || a.nam_gen != nam_gen {
                            return;
                        }
                        let amp = match amp {
                            Ok(amp) => amp,
                            Err(e) => return a.toast(e, true),
                        };
                        let Some(e) = a.engine.as_mut().filter(|e| e.fs() == fs) else {
                            return;
                        };
                        if !e.send(Cmd::SetNam(Some(Box::new(amp)))) {
                            return a.toast("Engine busy, try again", true);
                        }
                        if back {
                            a.sync_dsp();
                        } else {
                            a.dsp.set(P::NamOn, 1.0);
                        }
                    })
                });
            });
    }

    fn library_ir(&self, index: usize) -> Option<String> {
        let all = crate::irlib::cabs(self.lib.root());
        let dir = crate::irlib::dir(self.lib.root());
        all.get(index).map(|p| reference(p, &dir))
    }

    fn hear_cab(&mut self, index: i32) -> Option<Heard> {
        let fs = self.engine.as_ref().map(|e| e.fs());
        let ir = match usize::try_from(index) {
            Ok(i) => {
                let path = crate::irlib::cabs(self.lib.root()).get(i)?.clone();
                let mut x = haze_dsp::conv::load_wav(&path, fs?, Some(8192)).ok()?;
                haze_dsp::conv::level_by_band(&mut x, fs?);
                Some((crate::irlib::label(&path), x))
            }
            Err(_) => None,
        };
        let user = ir.is_some();
        let cab = std::mem::replace(&mut self.cab_a, ir);
        let was = (self.user_ir, self.cab_blended);
        self.user_ir = user;
        self.send_cab();
        self.sync_dsp();
        self.cab_a = cab;
        (self.user_ir, self.cab_blended) = was;
        Some(Heard::Cab)
    }

    fn hear_second_mic(&mut self, index: i32) -> Option<Heard> {
        let ir = self.library_ir(usize::try_from(index).ok()?)?;
        let was = self.rack.rig.cab.clone();
        let mix = was.as_ref().map_or_else(Default::default, |c| c.mix);
        self.rack.rig.cab = Some(Cab { ir, mix });
        let blended = self.cab_blended;
        self.send_cab();
        self.rack.rig.cab = was;
        self.cab_blended = blended;
        Some(Heard::Cab)
    }

    /// The voice of the second amp that an entry of `gear-amps` stands for.
    fn voice_for(&self, d: &mut Dual, index: i32) -> Option<()> {
        let modelled = haze_dsp::blocks::VOICINGS.len() as i32 + 1;
        if (0..modelled).contains(&index) {
            d.nam = None;
            d.settings.voicing = index - 1;
        } else {
            let i = usize::try_from(index - modelled).ok()?;
            d.nam = Some(self.captures().get(i)?.clone());
        }
        Some(())
    }

    fn hear_dual(&mut self, set: impl FnOnce(&App, &mut Dual) -> Option<()>) -> Option<Heard> {
        let was = self.rack.rig.dual.clone();
        let mut dual = was.clone().unwrap_or_default();
        set(self, &mut dual)?;
        self.rack.rig.dual = Some(dual);
        // the branch knows it is an audition: its load must not be followed by the preset
        self.heard = Heard::Dual;
        self.send_dual(true);
        self.rack.rig.dual = was;
        Some(Heard::Dual)
    }

    /// The card of a PC rig shows its own chain: the preset's blocks alone say little.
    pub(in super::super) fn pc_card(&self, t: &Template, mut row: TemplateRow) -> TemplateRow {
        let Some(studio) = t.studio() else {
            return row;
        };
        let rig = Editor::open(Some(&studio)).rig;
        let chip = |node: Node, on: bool| BlockChip {
            hue: self.mk2.node(node).hue,
            on,
            is_amp: node == Node::Amp,
        };
        let patch = t.build(&self.mk2);
        let lit = |n: Node| self.mk2.node(n).sw.is_some_and(|r| patch.get(r) != 0);
        let mut chips = Vec::new();
        if lit(Node::Ns) {
            chips.push(chip(Node::Ns, true));
        }
        let mut names = Vec::new();
        let mut side = |pre: bool, chips: &mut Vec<BlockChip>| {
            for b in rig.blocks.iter().filter(|b| b.pre == pre) {
                let node = match b.kind {
                    Kind::Drive => Node::Booster,
                    Kind::Delay => Node::Delay,
                    Kind::Reverb => Node::Reverb,
                    Kind::Modulation => Node::Mod,
                    Kind::Eq => Node::Eq,
                    Kind::Compressor | Kind::Filter | Kind::Pitch | Kind::Special => Node::Fx,
                };
                chips.push(chip(node, true));
                names.push(model_name(b));
            }
        };
        side(true, &mut chips);
        chips.push(chip(Node::Amp, true));
        if rig.dual.is_some() {
            chips.push(chip(Node::Amp, true));
        }
        side(false, &mut chips);
        row.blocks = Rc::new(VecModel::from(chips)).into();
        row.fx = s(names.join(" · "));
        row.chain = s(if rig.dual.is_some() {
            "Two amps"
        } else {
            "PC rack"
        });
        row
    }

    #[cfg(test)]
    pub(in super::super) fn pc_commands(&self, fs: f32, params: &haze_dsp::Params) -> Vec<Cmd> {
        use haze_dsp::rack::Rack;
        let rig = &self.rack.rig;
        let mut out = vec![Cmd::SetRack(match &rig.order {
            Some(_) => Rack::prepare_routed(fs, &rig.blocks, Some(&self.route()), params),
            None => Rack::prepare(fs, &rig.blocks),
        })];
        if let Some(d) = &rig.dual {
            let b = haze_dsp::dual::Branch::new(fs, d.settings, [true; 2], None, None);
            out.push(Cmd::SetDual(Some(Box::new(b))));
        }
        out
    }

    pub(super) fn gear_is_fav(&self, key: &str) -> bool {
        self.favs.contains(key)
    }

    pub(in super::super) fn gear_asset(
        &self,
        kind: &str,
        index: usize,
        name: &str,
        key: &str,
    ) -> GearAsset {
        GearAsset {
            name: s(name),
            key: s(key),
            look: super::super::gear_look::cabinet(name),
            index: index as i32,
            fav: self.gear_is_fav(&format!("{kind}:{key}")),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn every_word_of_a_query_has_to_match() {
        assert!(matches("", "Spring Reverb"));
        assert!(matches("rev spr", "Spring Reverb RACK"));
        assert!(!matches("spring delay", "Spring Reverb"));
    }
}
