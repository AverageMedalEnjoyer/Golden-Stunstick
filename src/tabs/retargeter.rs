//! Animation Retargeter page of the Animator tab: an animation of one model played on another
//! (a Half-Life 2 citizen's idle on TF2's scout, say), before and after side by side, with an
//! editable bone map; export as SMD / DMX or hand it to the Animation Editor. The retargeting
//! itself is in [`crate::retarget`].

use crate::app::Shared;
use crate::gamefs::{GameFs, ModelEntry};
use crate::render::{self, FrameData, OrbitCamera, RenderMode};
use crate::retarget::{self, Correction, RestMatch, Retarget, Role, Side, Skeleton};
use crate::scene::{ModelOrigin, ModelScene};
use eframe::egui::{self, Color32, RichText};
use glam::{Affine3A, Quat, Vec3};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

/// Bones corrected by hand (bone map names, After view).
const CORRECTED: Color32 = Color32::from_rgb(110, 200, 255);

/// A loaded model with its skeleton and bone roles.
struct Loaded {
    scene: ModelScene,
    skel: Skeleton,
    roles: Vec<Option<Role>>,
    center: Vec3,
    radius: f32,
}

impl Loaded {
    fn new(scene: ModelScene) -> Loaded {
        let skel = Skeleton::from_mdl(scene.main());
        let roles = retarget::roles(&skel);
        let (mn, mx) = scene.frame_bounds();
        Loaded { center: (mn + mx) * 0.5, radius: ((mx - mn).length() * 0.5).max(8.0), skel, roles, scene }
    }

    fn name(&self) -> String {
        let file = self.scene.path.replace('\\', "/");
        let file = file.rsplit('/').next().unwrap_or(&file);
        file.trim_end_matches(".mdl").trim_end_matches(".MDL").to_string()
    }
}

/// `--retarget-source <mdl> --retarget-target <mdl> [--retarget-seq <name>]
/// [--retarget-match limbs|all|off] [--retarget-correct <bone>=<tilt>,<lean>,<turn>[,<fwd>,
/// <left>,<up>][,carry]]... [--retarget-export <file.smd|file.dmx>] [--retarget-send]`
pub struct RetargetCli {
    pub source: Option<String>,
    pub target: Option<String>,
    pub seq: Option<String>,
    pub export: Option<PathBuf>,
    /// press Send to Animation Editor once the result is ready
    pub send: bool,
    pub match_rest: Option<String>,
    /// `<bone>=<tilt>,<lean>,<turn>[,<fwd>,<left>,<up>][,carry]`
    pub corrections: Vec<String>,
    /// false: the models have not been requested yet
    pub started: bool,
}

/// `<bone>=<tilt>,<lean>,<turn>[,<fwd>,<left>,<up>][,carry]` (degrees, units).
fn parse_correction(s: &str) -> Result<(String, Correction), String> {
    let bad = || format!("--retarget-correct {s}: expected <bone>=<tilt>,<lean>,<turn>[,<forward>,<left>,<up>][,carry]");
    let (bone, vals) = s.split_once('=').ok_or_else(bad)?;
    let mut nums = Vec::new();
    let mut carry = false;
    for v in vals.split(',').map(str::trim) {
        if v.eq_ignore_ascii_case("carry") {
            carry = true;
        } else {
            nums.push(v.parse::<f32>().map_err(|_| bad())?);
        }
    }
    if nums.len() != 3 && nums.len() != 6 {
        return Err(bad());
    }
    let shift = if nums.len() == 6 { Vec3::new(nums[3], nums[4], nums[5]) } else { Vec3::ZERO };
    Ok((bone.trim().to_string(), Correction { turn: Vec3::new(nums[0], nums[1], nums[2]), shift, carry }))
}

pub struct RetargeterTab {
    /// 0: source (the animation comes from it), 1: target (it gets the animation)
    models: [Option<Loaded>; 2],
    loading: [Option<(Receiver<Result<ModelScene, String>>, String)>; 2],
    seq: usize,
    seq_filter: String,
    /// target bone -> source bone
    map: Vec<Option<usize>>,
    /// hand-made fixes per target bone
    corrections: Vec<Correction>,
    /// corrections from the command line, applied when the target has loaded
    pending_corrections: Vec<(String, Correction)>,
    match_rest: RestMatch,
    root_motion: bool,
    auto_scale: bool,
    scale: f32,
    /// source local poses, one per frame of the sequence
    src_frames: Vec<Vec<(Vec3, Quat)>>,
    /// retargeted target local poses
    frames: Vec<Vec<(Vec3, Quat)>>,
    fps: f32,
    looping: bool,
    src_dirty: bool,
    dirty: bool,
    status: String,
    frame: f32,
    playing: bool,
    speed: f32,
    last_tick: Option<Instant>,
    cam: OrbitCamera,
    cam_framed: bool,
    show_mesh: bool,
    show_bones: bool,
    /// selected target bone
    sel: Option<usize>,
    map_filter: String,
    picker: Option<usize>,
    model_list: Option<Arc<Vec<ModelEntry>>>,
    pick_name: String,
    pick_folder: String,
    /// an SMD written for the Animation Editor to import (taken by the app)
    pub send_to_editor: Option<PathBuf>,
    cli: Option<RetargetCli>,
}

impl Default for RetargeterTab {
    fn default() -> Self {
        RetargeterTab {
            models: [None, None],
            loading: [None, None],
            seq: 0,
            seq_filter: String::new(),
            map: Vec::new(),
            corrections: Vec::new(),
            pending_corrections: Vec::new(),
            match_rest: RestMatch::default(),
            root_motion: false,
            auto_scale: true,
            scale: 1.0,
            src_frames: Vec::new(),
            frames: Vec::new(),
            fps: 30.0,
            looping: true,
            src_dirty: false,
            dirty: false,
            status: String::new(),
            frame: 0.0,
            playing: true,
            speed: 1.0,
            last_tick: None,
            cam: OrbitCamera { yaw: 0.45, target: Vec3::ZERO, ..OrbitCamera::default() },
            cam_framed: false,
            show_mesh: true,
            show_bones: true,
            sel: None,
            map_filter: String::new(),
            picker: None,
            model_list: None,
            pick_name: String::new(),
            pick_folder: String::new(),
            send_to_editor: None,
            cli: None,
        }
    }
}

fn spawn_load(fs: Option<Arc<GameFs>>, path: String, from_disk: bool) -> Receiver<Result<ModelScene, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let origin = if from_disk { ModelOrigin::Disk(Path::new(&path)) } else { ModelOrigin::Game(&path) };
        let _ = tx.send(ModelScene::load(fs.as_deref(), origin));
    });
    rx
}

/// Pose parameters at rest: 0 when the range includes it, else the middle.
fn default_pose_params(scene: &ModelScene) -> Vec<f32> {
    scene.pose_params.iter().map(|p| if p.start <= 0.0 && p.end >= 0.0 { 0.0 } else { (p.start + p.end) * 0.5 }).collect()
}

/// Every frame of a sequence as local poses (blends at their rest pose parameters, layers
/// included), optionally with the sequence's root motion (walk / run movement) added.
fn source_frames(scene: &ModelScene, seq: usize, root_motion: bool) -> Vec<Vec<(Vec3, Quat)>> {
    let Some(sq) = scene.seqs.get(seq) else { return vec![scene.bind_pose()] };
    let pp = default_pose_params(scene);
    let motion = if root_motion {
        let src = &scene.sources[sq.source];
        src.mdl.seqs.get(sq.index).and_then(|s| s.anim_indices.first()).and_then(|&a| usize::try_from(a).ok()).filter(|&a| src.mdl.anims.get(a).is_some_and(|ad| !ad.movements.is_empty())).map(|a| (sq.source, a))
    } else {
        None
    };
    (0..sq.frames.max(1))
        .map(|f| {
            let mut p = scene.sequence_pose(seq, f as f32, &pp);
            if let Some((si, ai)) = motion {
                let (mpos, myaw) = scene.sources[si].mdl.movement_at(ai, f as f32);
                let mq = Quat::from_rotation_z(myaw.to_radians());
                for (i, b) in scene.bones().iter().enumerate() {
                    if b.parent < 0 {
                        p[i] = (mq * p[i].0 + mpos, (mq * p[i].1).normalize());
                    }
                }
            }
            p
        })
        .collect()
}

fn sanitize(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if n.is_empty() { "animation".into() } else { n }
}

impl RetargeterTab {
    /// Start loading the source (`k` = 0) or target (1) model: a path of the mounted game, or a
    /// file on disk.
    fn request_model(&mut self, k: usize, sh: &Shared, path: &str) {
        let disk = Path::new(path).is_file();
        self.loading[k] = Some((spawn_load(sh.fs.clone(), path.to_string(), disk), path.to_string()));
    }

    /// Still loading models (or running the command line)?
    pub fn busy(&self) -> bool {
        self.cli.is_some() || self.loading.iter().any(|l| l.is_some())
    }

    /// Command line: load both models once the game is mounted, pick the sequence and
    /// optionally export the result.
    pub fn cli_setup(&mut self, cli: RetargetCli) -> Result<(), String> {
        if let Some(m) = &cli.match_rest {
            self.match_rest = match m.to_ascii_lowercase().as_str() {
                "limbs" => RestMatch::Limbs,
                "all" => RestMatch::All,
                "off" => RestMatch::Off,
                _ => return Err(format!("--retarget-match {m}: expected limbs, all or off")),
            };
        }
        self.pending_corrections = cli.corrections.iter().map(|c| parse_correction(c)).collect::<Result<_, _>>()?;
        self.cli = Some(RetargetCli { started: false, ..cli });
        Ok(())
    }

    fn cli_tick(&mut self, sh: &mut Shared) {
        let Some(c) = &mut self.cli else { return };
        if !c.started {
            if sh.fs.is_none() {
                return;
            }
            c.started = true;
            let (s, t) = (c.source.clone(), c.target.clone());
            if let Some(s) = s {
                self.request_model(0, sh, &s);
            }
            if let Some(t) = t {
                self.request_model(1, sh, &t);
            }
            return;
        }
        let ready = self.loading.iter().all(|l| l.is_none()) && self.models.iter().all(|m| m.is_some()) && !self.frames.is_empty() && !self.dirty && !self.src_dirty;
        if !ready {
            return;
        }
        if let Some(p) = self.cli.as_mut().and_then(|c| c.export.take()) {
            let dmx = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dmx"));
            match self.write_export(&p, dmx) {
                Ok(msg) => {
                    println!("{msg}");
                    sh.notify(msg);
                }
                Err(e) => {
                    eprintln!("{e}");
                    sh.error(e);
                }
            }
        }
        if self.cli.as_ref().is_some_and(|c| c.send) {
            self.send(sh);
        }
        self.cli = None;
    }

    fn poll(&mut self, ui: &egui::Ui, sh: &mut Shared) {
        for k in 0..2 {
            let res = match self.loading[k].as_ref().map(|(rx, _)| rx.try_recv()) {
                None => continue,
                Some(Err(TryRecvError::Empty)) => {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                    continue;
                }
                Some(Err(TryRecvError::Disconnected)) => Err("the model loader stopped".to_string()),
                Some(Ok(r)) => r,
            };
            self.loading[k] = None;
            match res {
                Ok(scene) => self.on_loaded(k, scene),
                Err(e) => sh.error(e),
            }
        }
    }

    fn on_loaded(&mut self, k: usize, scene: ModelScene) {
        let l = Loaded::new(scene);
        if k == 0 {
            let wanted = self.cli.as_ref().and_then(|c| c.seq.clone());
            let seqs = &l.scene.seqs;
            // a plain idle to start with (not a transition such as "idle_to_sit")
            let pick = |f: &dyn Fn(&crate::scene::SeqRef, &str) -> bool| seqs.iter().position(|q| !q.delta && q.frames > 10 && f(q, &q.name.to_ascii_lowercase()));
            let plain = |n: &str| !n.contains("to_") && !n.contains("_to") && !n.contains("2");
            self.seq = wanted
                .and_then(|w| seqs.iter().position(|q| q.name.eq_ignore_ascii_case(&w)))
                .or_else(|| pick(&|q, n| q.activity.eq_ignore_ascii_case("ACT_IDLE") && plain(n)))
                .or_else(|| pick(&|_, n| (n.starts_with("idle") || n.starts_with("stand_")) && plain(n)))
                .or_else(|| pick(&|q, n| (q.activity.contains("IDLE") || n.contains("idle")) && plain(n)))
                .or_else(|| seqs.iter().position(|q| !q.delta))
                .unwrap_or(0);
            self.src_dirty = true;
            self.frame = 0.0;
        } else {
            // corrections belong to the target's bones
            self.corrections = vec![Correction::default(); l.skel.len()];
            for (bone, c) in std::mem::take(&mut self.pending_corrections) {
                match l.skel.names.iter().position(|n| n.eq_ignore_ascii_case(&bone)) {
                    Some(t) => self.corrections[t] = c,
                    None => eprintln!("--retarget-correct: {} has no bone {bone}", l.name()),
                }
            }
        }
        self.models[k] = Some(l);
        self.cam_framed = false;
        self.auto_map();
        if self.sel.is_none() {
            // show the first corrected bone's settings
            self.sel = self.corrections.iter().position(|c| !c.is_none());
        }
    }

    fn auto_map(&mut self) {
        if let (Some(s), Some(t)) = (&self.models[0], &self.models[1]) {
            self.map = retarget::auto_map(&s.skel, &s.roles, &t.skel, &t.roles);
            self.sel = None;
            self.dirty = true;
        }
    }

    fn push_textures(&self, sh: &Shared) {
        let Ok(mut r) = sh.renderer.lock() else { return };
        let Some(r) = r.as_mut() else { return };
        for m in self.models.iter().flatten() {
            for up in &m.scene.uploads {
                if !r.has_texture(&up.key) {
                    r.queue_upload(crate::render::TextureUpload { key: up.key.clone(), width: up.width, height: up.height, rgba: up.rgba.clone(), clamp: up.clamp });
                }
            }
        }
    }

    /// Recompute the source frames / the retargeted frames after a change.
    fn rebuild(&mut self) {
        let Some(src) = &self.models[0] else { return };
        if self.src_dirty {
            self.src_frames = source_frames(&src.scene, self.seq, self.root_motion);
            let sq = src.scene.seqs.get(self.seq);
            self.fps = sq.map(|s| s.fps).unwrap_or(30.0).max(1.0);
            self.looping = sq.map(|s| s.looping).unwrap_or(true);
            self.src_dirty = false;
            self.dirty = true;
        }
        let Some(tgt) = &self.models[1] else { return };
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let mut rt = Retarget::new(&src.skel, &src.roles, &tgt.skel, &tgt.roles, self.map.clone(), self.match_rest, (!self.auto_scale).then_some(self.scale));
        if self.auto_scale {
            self.scale = rt.auto_scale;
        }
        self.corrections.resize(tgt.skel.len(), Correction::default());
        rt.corrections = self.corrections.clone();
        self.frames = self.src_frames.iter().map(|p| rt.frame(&tgt.skel, &src.skel.world(p))).collect();
        let sq = src.scene.seqs.get(self.seq);
        let mut s = format!(
            "{} ({} frames at {} fps{}): {} of {} bones of {} follow {}; root motion scaled by {:.2}.",
            sq.map(|q| q.name.as_str()).unwrap_or("reference pose"),
            self.frames.len(),
            self.fps,
            if self.looping { ", looping" } else { "" },
            rt.mapped(),
            tgt.skel.len(),
            tgt.name(),
            src.name(),
            rt.scale
        );
        if sq.is_some_and(|q| q.delta) {
            s.push_str(" This is a delta (additive) sequence: it is shown on top of the source's reference pose.");
        }
        if rt.mapped() == 0 {
            s.push_str(" No bones are mapped: pick source bones in the bone map.");
        }
        let corrected = self.corrections.iter().filter(|c| !c.is_none()).count();
        if corrected > 0 {
            s.push_str(&format!(" {corrected} bone{} corrected by hand.", if corrected == 1 { "" } else { "s" }));
        }
        self.status = s;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        self.poll(ui, sh);
        self.cli_tick(sh);
        self.push_textures(sh);
        self.rebuild();
        self.toolbar(ui, sh);
        ui.separator();
        egui::Panel::left("rt_map").resizable(true).default_size(380.0).frame(egui::Frame::new().inner_margin(4.0)).show(ui, |ui| self.map_panel(ui));
        egui::Panel::bottom("rt_play").frame(egui::Frame::new().inner_margin(4.0)).show(ui, |ui| self.playback(ui));
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| self.views(ui, sh));
        self.picker_ui(ui.ctx(), sh);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        let mut pick_seq: Option<usize> = None;
        egui::Grid::new("rt_models").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
            for k in 0..2 {
                ui.label(RichText::new(if k == 0 { "Source (animation from)" } else { "Target (animation onto)" }).strong());
                ui.horizontal(|ui| {
                    if ui.button("Choose model...").on_hover_text("A model of the mounted game").clicked() {
                        self.picker = Some(k);
                    }
                    if ui.button("Browse...").on_hover_text("An .mdl file on disk").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Model", &["mdl"]).pick_file() {
                            self.request_model(k, sh, &p.display().to_string());
                        }
                    }
                    match (&self.loading[k], &self.models[k]) {
                        (Some((_, label)), _) => {
                            ui.spinner();
                            ui.label(format!("Loading {label}..."));
                        }
                        (None, Some(m)) => {
                            ui.label(&m.scene.path);
                            ui.label(RichText::new(format!("{} bones, {} recognised", m.skel.len(), m.roles.iter().flatten().count())).small().weak());
                        }
                        _ => {
                            ui.label(RichText::new("no model").weak());
                        }
                    }
                    if k == 0 {
                        if let Some(src) = &self.models[0] {
                            ui.separator();
                            ui.label("Animation");
                            let seqs = &src.scene.seqs;
                            let filter = self.seq_filter.to_ascii_lowercase();
                            let cur = seqs.get(self.seq).map(|s| s.name.clone()).unwrap_or_else(|| "(reference pose)".into());
                            egui::ComboBox::from_id_salt("rt_seq").width(280.0).height(420.0).selected_text(cur).show_ui(ui, |ui| {
                                for (i, s) in seqs.iter().enumerate().filter(|(_, s)| filter.is_empty() || s.name.to_ascii_lowercase().contains(&filter)) {
                                    let label = format!("{}{}  ({} frames)", s.name, if s.delta { " [delta]" } else { "" }, s.frames);
                                    if ui.selectable_label(i == self.seq, label).clicked() {
                                        pick_seq = Some(i);
                                    }
                                }
                            });
                            ui.add(egui::TextEdit::singleline(&mut self.seq_filter).hint_text("filter").desired_width(110.0));
                        }
                    }
                });
                ui.end_row();
            }
        });
        if let Some(i) = pick_seq {
            self.seq = i;
            self.src_dirty = true;
            self.frame = 0.0;
        }
        let ready = self.models.iter().all(|m| m.is_some()) && !self.frames.is_empty();
        ui.horizontal_wrapped(|ui| {
            ui.label("Match rest poses").on_hover_text(
                "Bend the target's reference pose so mapped bones point the way their source bones do before the motion is copied (A-pose against T-pose arms, say).\n\n\
                 Arms and legs: the pelvis, spine, neck and head keep the target's own posture and only take the motion (a straight Half-Life 2 spine would tilt a TF2 pelvis back).\n\
                 Every bone: the torso too.\n\
                 Off: the rotations are copied onto the target's own reference pose.",
            );
            let before = self.match_rest;
            egui::ComboBox::from_id_salt("rt_match").selected_text(self.match_rest.label()).show_ui(ui, |ui| {
                for m in RestMatch::ALL {
                    ui.selectable_value(&mut self.match_rest, m, m.label());
                }
            });
            if self.match_rest != before {
                self.dirty = true;
            }
            if ui.checkbox(&mut self.root_motion, "Root motion").on_hover_text("Add the sequence's movement (walks and runs move forward). Off: the animation plays in place.").changed() {
                self.src_dirty = true;
            }
            ui.label("Hip height scale").on_hover_text("How far the pelvis moves compared with the source: the target's hip height over the source's.");
            if ui.add_enabled(!self.auto_scale, egui::DragValue::new(&mut self.scale).speed(0.005).range(0.05..=20.0).max_decimals(3)).changed() {
                self.dirty = true;
            }
            if ui.checkbox(&mut self.auto_scale, "Auto").changed() {
                self.dirty = true;
            }
            ui.separator();
            if ui.add_enabled(ready, egui::Button::new("Export SMD...")).clicked() {
                self.export(sh, false);
            }
            if ui.add_enabled(ready, egui::Button::new("Export DMX...")).clicked() {
                self.export(sh, true);
            }
            if ui.add_enabled(ready, egui::Button::new("Send to Animation Editor")).on_hover_text("Open it as a new animation in the Animation Editor. The editor needs the target model's QC open (decompile the target with the MDL Decompiler to get one).").clicked() {
                self.send(sh);
            }
        });
        if !self.status.is_empty() {
            ui.label(RichText::new(&self.status).small().weak());
        }
    }

    fn map_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Bone map");
        let (Some(src), Some(tgt)) = (&self.models[0], &self.models[1]) else {
            ui.label("Choose a source and a target model. Their bones are matched automatically: by name, then by what each bone is (pelvis, spine, upper arm, fingers...).");
            return;
        };
        let mapped = self.map.iter().filter(|m| m.is_some()).count();
        ui.label(format!("{mapped} of {} bones of {} follow a bone of {}.", tgt.skel.len(), tgt.name(), src.name()));
        ui.label(RichText::new("Pick another source bone for any bone that does not move right; unmapped bones keep the target's reference pose. Click a bone here or a joint in the After view to select it; Ctrl+click a joint in the Before view to map the selected bone to it.").small().weak());
        let mut action: Option<u8> = None;
        ui.horizontal(|ui| {
            if ui.button("Auto-map").on_hover_text("Same names first, then the same body part").clicked() {
                action = Some(0);
            }
            if ui.button("Same names only").clicked() {
                action = Some(1);
            }
            if ui.button("Clear all").clicked() {
                action = Some(2);
            }
        });
        if Self::correction_ui(ui, &mut self.corrections, self.sel, tgt) {
            self.dirty = true;
        }
        ui.add(egui::TextEdit::singleline(&mut self.map_filter).hint_text("filter bones").desired_width(f32::INFINITY));
        let filter = self.map_filter.to_ascii_lowercase();
        let rows: Vec<usize> = (0..tgt.skel.len())
            .filter(|&t| filter.is_empty() || tgt.skel.names[t].to_ascii_lowercase().contains(&filter) || self.map.get(t).copied().flatten().is_some_and(|s| src.skel.names[s].to_ascii_lowercase().contains(&filter)))
            .collect();
        let mut change: Option<(usize, Option<usize>)> = None;
        let mut select: Option<usize> = None;
        let row_h = ui.spacing().interact_size.y + 2.0;
        let name_w = (ui.available_width() * 0.45).clamp(120.0, 220.0);
        egui::ScrollArea::vertical().id_salt("rt_map_rows").auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
            for &t in &rows[range] {
                let cur = self.map.get(t).copied().flatten();
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(name_w, row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add_space((tgt.skel.depth(t).min(12) as f32) * 5.0);
                        let text = RichText::new(&tgt.skel.names[t]);
                        let corrected = self.corrections.get(t).is_some_and(|c| !c.is_none());
                        let text = if corrected {
                            text.color(CORRECTED)
                        } else if cur.is_some() {
                            text
                        } else {
                            text.weak()
                        };
                        let mut r = ui.selectable_label(self.sel == Some(t), text);
                        let hover = [tgt.roles[t].map(|r| r.label()), corrected.then(|| "corrected by hand".to_string())].into_iter().flatten().collect::<Vec<_>>().join(", ");
                        if !hover.is_empty() {
                            r = r.on_hover_text(hover);
                        }
                        if r.clicked() {
                            select = Some(t);
                        }
                        // fill the column so every combo box starts at the same place
                        ui.add_space(ui.available_width());
                    });
                    let shown = cur.map(|s| src.skel.names[s].clone()).unwrap_or_else(|| "(reference pose)".into());
                    egui::ComboBox::from_id_salt(("rt_map", t)).width(ui.available_width().max(80.0) - 4.0).height(360.0).selected_text(shown).show_ui(ui, |ui| {
                        if ui.selectable_label(cur.is_none(), "(none: keep the reference pose)").clicked() {
                            change = Some((t, None));
                        }
                        for s in 0..src.skel.len() {
                            let label = match src.roles[s] {
                                Some(r) => format!("{}  ({})", src.skel.names[s], r.label()),
                                None => src.skel.names[s].clone(),
                            };
                            if ui.selectable_label(cur == Some(s), label).clicked() {
                                change = Some((t, Some(s)));
                            }
                        }
                    });
                });
            }
        });
        match action {
            Some(0) => self.auto_map(),
            Some(1) => {
                if let (Some(s), Some(t)) = (&self.models[0], &self.models[1]) {
                    self.map = retarget::name_map(&s.skel, &t.skel);
                    self.dirty = true;
                }
            }
            Some(2) => {
                self.map.iter_mut().for_each(|m| *m = None);
                self.dirty = true;
            }
            _ => {}
        }
        if let Some((t, v)) = change {
            if let Some(m) = self.map.get_mut(t) {
                *m = v;
                self.dirty = true;
                self.sel = Some(t);
            }
        }
        if let Some(t) = select {
            self.sel = Some(t);
        }
    }

    /// Turn / move the selected target bone by hand. Returns true when something changed.
    fn correction_ui(ui: &mut egui::Ui, corrections: &mut [Correction], sel: Option<usize>, tgt: &Loaded) -> bool {
        let mut changed = false;
        let mut mirror: Option<(usize, usize)> = None;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let corrected = corrections.iter().filter(|c| !c.is_none()).count();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Pose correction").strong());
                if corrected > 0 {
                    ui.label(RichText::new(format!("{corrected} bone{} corrected", if corrected == 1 { "" } else { "s" })).small().color(CORRECTED));
                    if ui.small_button("Reset all").clicked() {
                        corrections.iter_mut().for_each(|c| *c = Correction::default());
                        changed = true;
                    }
                }
            });
            let Some(t) = sel.filter(|&t| t < corrections.len()) else {
                ui.label(RichText::new("Select a bone (click its name below, or its joint in the After view) to turn or move it by hand on every frame: tilt the pelvis forward if the hips lean back, say.").small().weak());
                return;
            };
            let role = tgt.roles[t].map(|r| format!("  ({})", r.label())).unwrap_or_default();
            ui.label(RichText::new(format!("{}{role}", tgt.skel.names[t])).color(Color32::from_rgb(240, 220, 120)));
            let c = &mut corrections[t];
            ui.spacing_mut().slider_width = (ui.available_width() - 150.0).clamp(80.0, 260.0);
            egui::Grid::new("rt_correct").num_columns(3).spacing([6.0, 3.0]).show(ui, |ui| {
                for (i, (name, hint)) in [("Tilt", "forward + / back -"), ("Lean", "left + / right -"), ("Turn", "left + / right -")].into_iter().enumerate() {
                    ui.label(name);
                    changed |= ui.add(egui::Slider::new(&mut c.turn[i], -90.0..=90.0).step_by(0.5).max_decimals(1).suffix("\u{00B0}").clamping(egui::SliderClamping::Never)).changed();
                    ui.label(RichText::new(hint).small().weak());
                    ui.end_row();
                }
                ui.label("Move");
                ui.horizontal(|ui| {
                    for (i, n) in ["fwd", "left", "up"].into_iter().enumerate() {
                        changed |= ui.add(egui::DragValue::new(&mut c.shift[i]).speed(0.05).max_decimals(2).prefix(format!("{n} "))).changed();
                    }
                });
                ui.label(RichText::new("units").small().weak());
                ui.end_row();
            });
            ui.horizontal(|ui| {
                changed |= ui
                    .checkbox(&mut c.carry, "Bones below follow")
                    .on_hover_text("On: everything below this bone turns with it (turning a spine bone bends the whole upper body). Off: only this bone turns; the bones below keep the source's motion.")
                    .changed();
                if ui.add_enabled(!c.is_none() || c.carry, egui::Button::new("Reset bone")).clicked() {
                    *c = Correction::default();
                    changed = true;
                }
                // the same bone on the other side, by role
                let other = tgt.roles[t].filter(|r| r.side != Side::Center).and_then(|r| {
                    let side = if r.side == Side::Left { Side::Right } else { Side::Left };
                    tgt.roles.iter().position(|o| o.is_some_and(|o| o.part == r.part && o.index == r.index && o.side == side))
                });
                if let Some(o) = other {
                    if ui.button(format!("Mirror to {}", tgt.skel.names[o])).on_hover_text("Copy this correction to the other side, mirrored (lean, turn and the left move flip)").clicked() {
                        mirror = Some((t, o));
                    }
                }
            });
        });
        if let Some((from, to)) = mirror {
            let c = corrections[from];
            corrections[to] = Correction { turn: Vec3::new(c.turn.x, -c.turn.y, -c.turn.z), shift: Vec3::new(c.shift.x, -c.shift.y, c.shift.z), carry: c.carry };
            changed = true;
        }
        changed
    }

    fn playback(&mut self, ui: &mut egui::Ui) {
        let n = self.src_frames.len().max(self.frames.len()).max(1);
        let max = (n - 1) as f32;
        let now = Instant::now();
        let dt = self.last_tick.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(0.0).min(0.1);
        self.last_tick = Some(now);
        if self.playing && max > 0.0 {
            self.frame += dt * self.fps * self.speed;
            if self.frame > max {
                self.frame %= max;
            }
            ui.ctx().request_repaint();
        }
        self.frame = self.frame.clamp(0.0, max);
        ui.horizontal(|ui| {
            if ui.button(if self.playing { "Pause" } else { "Play" }).clicked() {
                self.playing = !self.playing;
            }
            ui.label("Frame");
            ui.spacing_mut().slider_width = (ui.available_width() - 420.0).max(120.0);
            if ui.add(egui::Slider::new(&mut self.frame, 0.0..=max).max_decimals(1).suffix(format!(" / {}", n - 1))).dragged() {
                self.playing = false;
            }
            ui.label("Speed");
            ui.add(egui::DragValue::new(&mut self.speed).speed(0.01).range(0.05..=4.0).suffix("x"));
            ui.checkbox(&mut self.show_mesh, "Mesh");
            ui.checkbox(&mut self.show_bones, "Bones");
            if ui.button("Frame models").clicked() {
                self.cam_framed = false;
            }
        });
    }

    fn views(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        let rect = ui.available_rect_before_wrap();
        let w = ((rect.width() - 4.0) / 2.0).max(10.0);
        let left = egui::Rect::from_min_size(rect.min, egui::vec2(w, rect.height()));
        let right = egui::Rect::from_min_size(rect.min + egui::vec2(w + 4.0, 0.0), egui::vec2(w, rect.height()));
        if !self.cam_framed {
            if let Some(r) = self.models.iter().flatten().map(|m| m.radius).reduce(f32::max) {
                self.cam.target = Vec3::ZERO;
                self.cam.distance = r / (self.cam.fov.to_radians() * 0.5).tan() * 1.1;
                self.cam_framed = true;
            }
        }
        self.view(ui, sh, left, 0);
        self.view(ui, sh, right, 1);
    }

    fn view(&mut self, ui: &mut egui::Ui, sh: &mut Shared, rect: egui::Rect, k: usize) {
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        self.cam.handle_input(&resp, ui);
        let bg = sh.theme.viewport_bg;
        let mut f = FrameData {
            clear: Some([bg.r() as f32 / 255.0, bg.g() as f32 / 255.0, bg.b() as f32 / 255.0, 1.0]),
            light_dir: Vec3::new(0.6, 0.4, 0.7),
            ambient: 0.35,
            mode: Some(RenderMode::Textured),
            ..Default::default()
        };
        let painter = ui.painter_at(rect);
        let title = if k == 0 { "Before" } else { "After" };
        let Some(m) = &self.models[k] else {
            render::paint_viewport(ui, rect, sh.renderer.clone(), f);
            painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP, title, egui::FontId::proportional(15.0), Color32::from_white_alpha(220));
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, if k == 0 { "Choose the source model" } else { "Choose the target model" }, egui::FontId::proportional(16.0), Color32::from_white_alpha(120));
            return;
        };
        let mut cam = self.cam.clone();
        cam.target += m.center;
        f.view_proj = cam.view_proj(rect.width() / rect.height().max(1.0));
        let size = (m.radius * 3.0).max(64.0);
        let step = if size > 512.0 { 32.0 } else { 8.0 };
        render::grid(&mut f.lines, (size / step).ceil() * step, step);
        let frames = if k == 0 { &self.src_frames } else { &self.frames };
        let world: Vec<Affine3A> = match retarget::sample(frames, self.frame) {
            Some(pose) => m.skel.world(&pose),
            // no animation yet: the reference pose, stood up the way the retargeter sees it
            None => {
                let g = Affine3A::from_quat(retarget::body_frame(&m.skel, &m.roles));
                m.skel.world(&m.skel.bind).into_iter().map(|w| g * w).collect()
            }
        };
        if self.show_mesh {
            m.scene.build_geometry(&world, 0, 0, 0, None, None, &mut f.vertices, &mut f.indices, &mut f.draws, None);
        }
        let vp = f.view_proj;
        let selected = if k == 1 { self.sel } else { self.sel.and_then(|t| self.map.get(t).copied().flatten()) };
        let mut label: Option<(egui::Pos2, String)> = None;
        if self.show_bones || selected.is_some() {
            for i in 0..m.skel.len() {
                let p: Vec3 = world[i].translation.into();
                let sel = selected == Some(i);
                let used = if k == 1 { self.map.get(i).copied().flatten().is_some() } else { self.map.contains(&Some(i)) };
                let corrected = k == 1 && self.corrections.get(i).is_some_and(|c| !c.is_none());
                if let Some(pi) = m.skel.parent(i) {
                    if self.show_bones || sel {
                        let c = if sel {
                            [1.0, 1.0, 0.2, 1.0]
                        } else if corrected {
                            CORRECTED.to_normalized_gamma_f32()
                        } else if used {
                            [0.9, 0.75, 0.2, 0.9]
                        } else {
                            [0.55, 0.55, 0.6, 0.55]
                        };
                        render::line(&mut f.overlay_lines, world[pi].translation.into(), p, c);
                    }
                }
                if sel {
                    render::axes(&mut f.overlay_lines, world[i], 3.0);
                    label = render::project(vp, rect, p).map(|sp| (sp, m.skel.names[i].clone()));
                }
            }
        }
        // click a joint: select it (After view), or Ctrl+click: map the selected bone to it
        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let hit = (0..m.skel.len()).filter_map(|i| render::project(vp, rect, world[i].translation.into()).map(|sp| (sp.distance(pos), i))).filter(|(d, _)| *d < 12.0).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, i)| i);
                if let Some(i) = hit {
                    if k == 1 {
                        self.sel = Some(i);
                    } else if ui.input(|inp| inp.modifiers.ctrl) && self.sel.is_some() {
                        if let Some(slot) = self.sel.and_then(|t| self.map.get_mut(t)) {
                            *slot = Some(i);
                            self.dirty = true;
                        }
                    } else if let Some(t) = self.map.iter().position(|s| *s == Some(i)) {
                        self.sel = Some(t);
                    }
                }
            }
        }
        render::paint_viewport(ui, rect, sh.renderer.clone(), f);
        let sub = if k == 0 { self.models[0].as_ref().and_then(|s| s.scene.seqs.get(self.seq)).map(|q| q.name.clone()).unwrap_or_default() } else if self.frames.is_empty() { "reference pose".into() } else { "retargeted".into() };
        painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP, format!("{title}: {}\n{sub}", m.scene.path), egui::FontId::proportional(13.0), Color32::from_white_alpha(210));
        if let Some((p, t)) = label {
            painter.text(p + egui::vec2(4.0, -4.0), egui::Align2::LEFT_BOTTOM, t, egui::FontId::proportional(12.0), Color32::from_rgb(240, 220, 120));
        }
    }

    // -----------------------------------------------------------------------------------
    // Model picker
    // -----------------------------------------------------------------------------------

    fn picker_ui(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        let Some(k) = self.picker else { return };
        let Some(fs) = sh.fs.clone() else {
            self.picker = None;
            sh.error("Game content is still being mounted; try again in a moment.");
            return;
        };
        if self.model_list.is_none() {
            self.model_list = Some(Arc::new(fs.list_models()));
        }
        let models = self.model_list.clone().unwrap_or_default();
        let mut open = true;
        let mut chosen: Option<String> = None;
        egui::Window::new(if k == 0 { "Choose the source model (animation from)" } else { "Choose the target model (animation onto)" }).open(&mut open).default_size([700.0, 480.0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut self.pick_name).hint_text("contains...").desired_width(180.0));
                ui.label("Folder");
                ui.add(egui::TextEdit::singleline(&mut self.pick_folder).hint_text("e.g. models/player").desired_width(180.0));
            });
            let name = self.pick_name.to_ascii_lowercase();
            let folder = self.pick_folder.to_ascii_lowercase().replace('\\', "/");
            let list: Vec<&ModelEntry> = models
                .iter()
                .filter(|m| {
                    let file = m.path.rsplit('/').next().unwrap_or(&m.path);
                    (name.is_empty() || file.contains(&name)) && (folder.is_empty() || m.path.starts_with(folder.trim_start_matches('/')))
                })
                .collect();
            ui.label(RichText::new(format!("{} of {} models (double-click to open)", list.len(), models.len())).small().weak());
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 18.0, list.len(), |ui, range| {
                for m in &list[range] {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(false, &m.path).double_clicked() {
                            chosen = Some(m.path.clone());
                        }
                        if ui.small_button("Open").clicked() {
                            chosen = Some(m.path.clone());
                        }
                    });
                }
            });
        });
        if let Some(p) = chosen {
            self.picker = None;
            self.request_model(k, sh, &p);
        } else if !open {
            self.picker = None;
        }
    }

    // -----------------------------------------------------------------------------------
    // Export
    // -----------------------------------------------------------------------------------

    /// `<target>_<sequence>`, e.g. `scout_idle_all_01`.
    fn out_name(&self) -> String {
        let tgt = self.models[1].as_ref().map(|m| m.name()).unwrap_or_else(|| "model".into());
        let seq = self.models[0].as_ref().and_then(|m| m.scene.seqs.get(self.seq)).map(|q| q.name.clone()).unwrap_or_else(|| "pose".into());
        sanitize(&format!("{tgt}_{seq}"))
    }

    fn out_dir(sh: &Shared) -> Option<PathBuf> {
        let d = sh.session.as_ref()?.dir.join("retargeted");
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    }

    /// Write the retargeted animation; returns a message for the user.
    fn write_export(&self, path: &Path, dmx: bool) -> Result<String, String> {
        let tgt = self.models[1].as_ref().ok_or("No target model")?;
        if self.frames.is_empty() {
            return Err("Nothing to export yet".into());
        }
        let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| self.out_name());
        let text = if dmx { retarget::to_dmx(tgt.scene.main(), &tgt.name(), &name, self.fps, &self.frames) } else { retarget::to_smd(tgt.scene.main(), &self.frames).write() };
        std::fs::write(path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        let file = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        Ok(format!("Exported {}. In {}'s QC: $sequence \"{name}\" \"{file}\" fps {}{}", path.display(), tgt.name(), self.fps, if self.looping { " loop" } else { "" }))
    }

    fn export(&mut self, sh: &mut Shared, dmx: bool) {
        let ext = if dmx { "dmx" } else { "smd" };
        let mut dlg = rfd::FileDialog::new().set_file_name(format!("{}.{ext}", self.out_name())).add_filter(if dmx { "DMX animation" } else { "SMD animation" }, &[ext]);
        if let Some(d) = Self::out_dir(sh) {
            dlg = dlg.set_directory(d);
        }
        if let Some(p) = dlg.save_file() {
            match self.write_export(&p, dmx) {
                Ok(m) => sh.notify(m),
                Err(e) => sh.error(e),
            }
        }
    }

    /// Write the SMD into the session's `retargeted` folder and hand it to the Animation Editor.
    fn send(&mut self, sh: &mut Shared) {
        let Some(dir) = Self::out_dir(sh) else {
            sh.error("Open a session first.");
            return;
        };
        let p = dir.join(format!("{}.smd", self.out_name()));
        match self.write_export(&p, false) {
            Ok(_) => self.send_to_editor = Some(p),
            Err(e) => sh.error(e),
        }
    }
}
