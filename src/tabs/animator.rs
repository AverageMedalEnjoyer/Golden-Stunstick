//! Animator tab: frame-by-frame / pose-by-pose animation of a QC's skeleton.

use crate::anim::{self, AnimDoc, Ease, IkChain, Keyframe, Rig};
use crate::app::Shared;
use crate::formats::mdl::{euler_to_quat, quat_to_euler};
use crate::render::{self, Blend, DrawCall, FlyCamera, FrameData, GpuVertex, RenderMode, TextureUpload};
use eframe::egui::{self, Color32, RichText};
use glam::{Affine3A, Quat, Vec3};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

enum Modal {
    None,
    SaveAs(String),
    OpenList(Vec<PathBuf>),
    QcMissing { doc: AnimDoc, path: PathBuf },
    RigMismatch { doc: AnimDoc, diffs: Vec<String>, path: PathBuf },
    ImportMismatch { smd: Box<crate::formats::smd::Smd>, m: Box<anim::SmdMatch>, path: PathBuf },
    ConfirmDiscard(Box<PendingAction>),
}

/// Rotation that makes the root -> head direction of `pose` point up (+Z); identity when it
/// already does.
fn stand_up_rotation(rig: &Rig, pose: &[(Vec3, Quat)]) -> Quat {
    match rig.body_up(pose) {
        Some(v) if v.dot(Vec3::Z) <= 0.7 => Quat::from_rotation_arc(v, Vec3::Z),
        _ => Quat::IDENTITY,
    }
}

/// "Stand the model up" for an animation of `rig` whose first frame is `first`. Rigs authored
/// lying down (TF2's reference skeletons are Y-up) are stood up, but only while the animation
/// still lies like the reference pose: animations made in animation space (an SMD from a
/// decompiled model, say) are upright already, and rotating them again would lay them down.
fn display_rotation(rig: &Rig, first: Option<&[(Vec3, Quat)]>) -> Quat {
    let bind = stand_up_rotation(rig, &rig.bind);
    match first {
        Some(p) if bind != Quat::IDENTITY && stand_up_rotation(rig, p) == Quat::IDENTITY => Quat::IDENTITY,
        _ => bind,
    }
}

fn rotated_bounds(q: Quat, mn: Vec3, mx: Vec3) -> (Vec3, Vec3) {
    let mut a = Vec3::splat(f32::MAX);
    let mut b = Vec3::splat(f32::MIN);
    for i in 0..8 {
        let c = Vec3::new(if i & 1 != 0 { mx.x } else { mn.x }, if i & 2 != 0 { mx.y } else { mn.y }, if i & 4 != 0 { mx.z } else { mn.z });
        let r = q * c;
        a = a.min(r);
        b = b.max(r);
    }
    (a, b)
}

enum PendingAction {
    NewAnim,
    OpenQc(PathBuf),
    OpenAnim(PathBuf),
    ImportSmd(PathBuf),
}

/// Posing tool: Move (arrows) or Rotate (rings). Right-click a bone to switch.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Move,
    Rotate,
}

/// Gizmo handle being dragged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Handle {
    /// centre: move freely in the view plane
    Free,
    MoveH,
    MoveV,
    /// turn left / right (around the vertical axis)
    RotH,
    /// tilt up / down (around the camera's horizontal axis)
    RotV,
    /// twist around the view direction
    Twist,
}

const GZ_LEN: f32 = 72.0;
const GZ_RING: f32 = 60.0;
const GZ_FLAT: f32 = 0.34;
const GZ_TWIST: f32 = 84.0;
const GZ_CENTER: f32 = 8.0;

/// Screen-space layout of the gizmo on the selected bone.
struct Gizmo {
    c: egui::Pos2,
    /// screen direction of the horizontal / vertical move axes
    h: egui::Vec2,
    v: egui::Vec2,
    /// screen pixels per world unit along those axes
    h_ppu: f32,
    v_ppu: f32,
    /// world units per screen pixel at the bone
    upp: f32,
}

fn seg_dist(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t).distance(p)
}

fn ellipse_points(c: egui::Pos2, rx: f32, ry: f32) -> Vec<egui::Pos2> {
    (0..=48).map(|i| i as f32 / 48.0 * std::f32::consts::TAU).map(|t| c + egui::vec2(t.cos() * rx, t.sin() * ry)).collect()
}

fn poly_dist(p: egui::Pos2, pts: &[egui::Pos2]) -> f32 {
    pts.windows(2).map(|w| seg_dist(p, w[0], w[1])).fold(f32::MAX, f32::min)
}

impl Gizmo {
    fn hit(&self, tool: Tool, p: egui::Pos2) -> Option<Handle> {
        if p.distance(self.c) <= GZ_CENTER + 3.0 {
            return Some(Handle::Free);
        }
        let mut best: Option<(f32, Handle)> = None;
        let mut consider = |d: f32, h: Handle| {
            if d < 7.0 && best.map(|b| d < b.0).unwrap_or(true) {
                best = Some((d, h));
            }
        };
        match tool {
            Tool::Move => {
                consider(seg_dist(p, self.c + self.h * 10.0, self.c + self.h * (GZ_LEN + 6.0)), Handle::MoveH);
                consider(seg_dist(p, self.c + self.v * 10.0, self.c + self.v * (GZ_LEN + 6.0)), Handle::MoveV);
            }
            Tool::Rotate => {
                consider(poly_dist(p, &ellipse_points(self.c, GZ_RING, GZ_RING * GZ_FLAT)), Handle::RotH);
                consider(poly_dist(p, &ellipse_points(self.c, GZ_RING * GZ_FLAT, GZ_RING)), Handle::RotV);
                consider((p.distance(self.c) - GZ_TWIST).abs(), Handle::Twist);
            }
        }
        best.map(|b| b.1)
    }

    fn paint(&self, painter: &egui::Painter, tool: Tool, hot: Option<Handle>) {
        let col = |base: Color32, h: Handle| if hot == Some(h) { Color32::from_rgb(255, 245, 140) } else { base };
        let width = |h: Handle| if hot == Some(h) { 3.5 } else { 2.5 };
        let red = Color32::from_rgb(235, 85, 80);
        let green = Color32::from_rgb(95, 220, 100);
        let shadow = egui::Stroke::new(5.0, Color32::from_black_alpha(110));
        match tool {
            Tool::Move => {
                for (dir, h, base) in [(self.h, Handle::MoveH, red), (self.v, Handle::MoveV, green)] {
                    let tip = self.c + dir * GZ_LEN;
                    let from = self.c + dir * (GZ_CENTER + 3.0);
                    painter.line_segment([from, tip], shadow);
                    painter.line_segment([from, tip], egui::Stroke::new(width(h), col(base, h)));
                    let n = egui::vec2(-dir.y, dir.x);
                    painter.add(egui::Shape::convex_polygon(vec![tip + dir * 12.0, tip + n * 6.0, tip - n * 6.0], col(base, h), egui::Stroke::new(1.0, Color32::from_black_alpha(150))));
                }
            }
            Tool::Rotate => {
                let twist = Color32::from_rgb(200, 200, 210);
                painter.circle_stroke(self.c, GZ_TWIST, shadow);
                painter.circle_stroke(self.c, GZ_TWIST, egui::Stroke::new(width(Handle::Twist) - 0.5, col(twist, Handle::Twist)));
                for (rx, ry, h, base) in [(GZ_RING, GZ_RING * GZ_FLAT, Handle::RotH, red), (GZ_RING * GZ_FLAT, GZ_RING, Handle::RotV, green)] {
                    let pts = ellipse_points(self.c, rx, ry);
                    painter.add(egui::Shape::line(pts.clone(), shadow));
                    painter.add(egui::Shape::line(pts, egui::Stroke::new(width(h), col(base, h))));
                }
            }
        }
        let cc = if hot == Some(Handle::Free) { Color32::from_rgb(255, 245, 140) } else { Color32::from_rgb(240, 200, 70) };
        painter.circle(self.c, GZ_CENTER, cc, egui::Stroke::new(1.5, Color32::from_black_alpha(170)));
    }
}

pub struct AnimatorTab {
    rig: Option<Rig>,
    doc: Option<AnimDoc>,
    doc_path: Option<PathBuf>,
    dirty: bool,
    materials: HashMap<String, (Option<String>, bool, Option<f32>)>,
    /// eye materials (Eyes / EyeRefract) by SMD material name
    irises: HashMap<String, crate::scene::IrisMaterial>,
    cli_shot: Option<CliShot>,
    uploads: Vec<TextureUpload>,
    camera: FlyCamera,
    /// rough size of the model (focus distance for F on a bone)
    model_radius: f32,
    model_center: Vec3,
    tool: Tool,
    /// the gizmo handle being dragged
    drag_handle: Option<Handle>,
    /// moving a non-IK bone translates it instead of turning its parent
    move_translates: bool,
    frame: f32,
    playing: bool,
    last_tick: Option<Instant>,
    /// keyframe track view: how far it is zoomed in (1 = every frame fits) and the first
    /// frame shown
    tl_zoom: f32,
    tl_start: f32,
    /// the frame the track last saw (it follows the playhead when something else moves it)
    tl_last_frame: f32,
    /// the key held with the left button on the track: its frame now, and where on it it was
    /// grabbed (in frames)
    drag_key: Option<(u32, f32)>,
    sel_bone: Option<usize>,
    /// timeline shows only the keys that move the selected bone
    keys_for_bone: bool,
    bone_filter: String,
    chains: Vec<IkChain>,
    easy_rig: bool,
    /// easy rig: moving the body leaves the hands and feet where they are (like SFM)
    ik_pin: bool,
    /// the limbs held in place during the current drag: (edited bone, frame, pins)
    pins: Option<(usize, u32, Vec<anim::LimbPin>)>,
    show_mesh: bool,
    show_bones: bool,
    bone_names: bool,
    mode: RenderMode,
    clipboard: Option<Vec<(Vec3, Quat)>>,
    undo: Vec<std::collections::BTreeMap<u32, Keyframe>>,
    redo: Vec<std::collections::BTreeMap<u32, Keyframe>>,
    in_gesture: bool,
    fade_from: u32,
    fade_to: u32,
    fade_ease: Ease,
    modal: Modal,
    status: String,
    materials_with_fs: bool,
    /// display-only rotation (rig data is never changed by it)
    display_rot: Quat,
    auto_stand: bool,
}

/// A `--screenshot` request from the command line (with `--qc`).
struct CliShot {
    path: std::path::PathBuf,
    focus: Option<(String, f32)>,
    frames: u32,
    taken: bool,
}

impl Default for AnimatorTab {
    fn default() -> Self {
        AnimatorTab {
            rig: None,
            doc: None,
            doc_path: None,
            dirty: false,
            materials: HashMap::new(),
            irises: HashMap::new(),
            cli_shot: None,
            uploads: Vec::new(),
            camera: FlyCamera::default(),
            model_radius: 40.0,
            model_center: Vec3::ZERO,
            tool: Tool::Move,
            drag_handle: None,
            move_translates: false,
            frame: 0.0,
            playing: false,
            last_tick: None,
            tl_zoom: 1.0,
            tl_start: 0.0,
            tl_last_frame: 0.0,
            drag_key: None,
            sel_bone: None,
            keys_for_bone: false,
            bone_filter: String::new(),
            chains: Vec::new(),
            easy_rig: false,
            ik_pin: true,
            pins: None,
            show_mesh: true,
            show_bones: true,
            bone_names: false,
            mode: RenderMode::Textured,
            clipboard: None,
            undo: Vec::new(),
            redo: Vec::new(),
            in_gesture: false,
            fade_from: 0,
            fade_to: 10,
            fade_ease: Ease::Smooth,
            modal: Modal::None,
            status: String::new(),
            materials_with_fs: false,
            display_rot: Quat::IDENTITY,
            auto_stand: true,
        }
    }
}

impl AnimatorTab {
    pub fn load_qc(&mut self, path: &Path, sh: &mut Shared) -> bool {
        match Rig::load(path) {
            Ok(rig) => {
                for w in &rig.warnings {
                    sh.error(w.clone());
                }
                self.load_materials(&rig, sh);
                // a new animation starts from the reference pose
                self.display_rot = if self.auto_stand { display_rotation(&rig, None) } else { Quat::IDENTITY };
                // frame camera on the mesh
                let mut mn = Vec3::splat(f32::MAX);
                let mut mx = Vec3::splat(f32::MIN);
                for m in &rig.meshes {
                    for t in &m.tris {
                        for v in &t.verts {
                            mn = mn.min(v.pos);
                            mx = mx.max(v.pos);
                        }
                    }
                }
                if mn.x > mx.x {
                    let w = rig.world(&rig.bind);
                    for x in &w {
                        mn = mn.min(x.translation.into());
                        mx = mx.max(x.translation.into());
                    }
                }
                self.camera = FlyCamera::default();
                let (dmn, dmx) = rotated_bounds(self.display_rot, mn, mx);
                self.camera.frame_bounds(dmn, dmx);
                self.model_radius = ((dmx - dmn).length() * 0.5).max(1.0);
                self.model_center = (dmn + dmx) * 0.5;
                self.chains.clear();
                self.easy_rig = false;
                self.sel_bone = None;
                self.doc = Some(AnimDoc::new(&rig));
                self.doc_path = None;
                self.dirty = false;
                self.undo.clear();
                self.redo.clear();
                self.frame = 0.0;
                self.status = format!("Loaded {} ({} bones, {} mesh file(s))", path.display(), rig.bones.len(), rig.meshes.len());
                self.rig = Some(rig);
                true
            }
            Err(e) => {
                sh.error(format!("Could not load QC: {e}"));
                false
            }
        }
    }

    /// Work "Stand the model up" out again for the current animation (when one is opened,
    /// created or imported; not while it is edited, so the view does not jump).
    fn update_display_rot(&mut self) {
        self.display_rot = match (&self.rig, self.auto_stand) {
            (Some(rig), true) => display_rotation(rig, self.doc.as_ref().map(|d| d.sample(0.0, &rig.bind)).as_deref()),
            _ => Quat::IDENTITY,
        };
    }

    pub fn easy_rig_now(&mut self) {
        if let Some(rig) = &self.rig {
            self.chains = anim::detect_chains(rig);
            self.easy_rig = !self.chains.is_empty();
        }
    }

    /// `--screenshot <png> [--focus-bone <bone> [--focus-dist <units>]]` with `--qc`: save the
    /// animator viewport once it has settled, then close the app.
    pub fn cli_screenshot(&mut self, path: std::path::PathBuf, focus: Option<(String, f32)>) {
        self.cli_shot = Some(CliShot { path, focus, frames: 0, taken: false });
    }

    /// `--import-smd <file>` with `--qc`: import an SMD animation, accepting skeleton differences.
    pub fn cli_import_smd(&mut self, path: &Path, sh: &mut Shared) {
        self.import_smd(path, sh);
        match std::mem::replace(&mut self.modal, Modal::None) {
            Modal::ImportMismatch { smd, m, path } => self.finish_import(&smd, &m, &path),
            other => self.modal = other,
        }
    }

    /// `--bone <name>` selects a bone, `--tool move|rotate` picks the posing tool.
    pub fn cli_select(&mut self, bone: Option<&str>, tool: Option<&str>) {
        if let (Some(rig), Some(b)) = (&self.rig, bone) {
            self.sel_bone = rig.bone_index(b);
        }
        if let Some(t) = tool {
            self.tool = if t.eq_ignore_ascii_case("rotate") { Tool::Rotate } else { Tool::Move };
        }
    }

    fn load_materials(&mut self, rig: &Rig, sh: &Shared) {
        self.materials.clear();
        self.irises.clear();
        self.uploads.clear();
        self.materials_with_fs = sh.fs.is_some();
        let Some(fs) = &sh.fs else { return };
        let mut names: Vec<String> = rig.meshes.iter().flat_map(|m| m.tris.iter().map(|t| t.material.clone())).collect();
        names.sort();
        names.dedup();
        for name in names {
            let clean = name.trim_end_matches(".bmp").trim_end_matches(".tga").trim_end_matches(".vmt").to_string();
            let mut entry = (None, false, None);
            if let Some(vmt) = fs.find_material(&rig.cdmaterials, &clean) {
                if let Some(kv) = crate::scene::load_vmt(fs, &vmt, 0) {
                    entry.1 = kv.get_str("$translucent").map(|v| v.trim() == "1").unwrap_or(false);
                    if kv.get_str("$alphatest").map(|v| v.trim() == "1").unwrap_or(false) {
                        entry.2 = Some(0.5);
                    }
                    if let Some(bt) = kv.get_str("$basetexture") {
                        let tp = format!("materials/{}.vtf", bt.replace('\\', "/").trim_end_matches(".vtf"));
                        if let Some(data) = fs.read(&tp) {
                            if let Ok(img) = crate::formats::vtf::decode(&data, 2048) {
                                self.uploads.push(TextureUpload { key: tp.clone(), width: img.width, height: img.height, rgba: Arc::new(img.pixels), clamp: false });
                                entry.0 = Some(tp);
                            }
                        }
                    }
                    if let Some(Ok(iris)) = crate::scene::load_iris(fs, &kv, &mut self.uploads) {
                        self.irises.insert(name.clone(), iris);
                    }
                }
            }
            self.materials.insert(name, entry);
        }
    }

    fn push_textures(&self, sh: &Shared) {
        let Ok(mut r) = sh.renderer.lock() else { return };
        let Some(r) = r.as_mut() else { return };
        for up in &self.uploads {
            if !r.has_texture(&up.key) {
                r.queue_upload(TextureUpload { key: up.key.clone(), width: up.width, height: up.height, rgba: up.rgba.clone(), clamp: up.clamp });
            }
        }
    }

    fn current_frame(&self) -> u32 {
        self.frame.round().max(0.0) as u32
    }

    fn begin_edit(&mut self) {
        if !self.in_gesture {
            if let Some(d) = &self.doc {
                self.undo.push(d.keys.clone());
                if self.undo.len() > 200 {
                    self.undo.remove(0);
                }
                self.redo.clear();
            }
            self.in_gesture = true;
        }
    }

    /// Pose at the current frame, ready to be edited (creates the key if missing).
    fn edit_pose(&mut self) -> Option<&mut Vec<(Vec3, Quat)>> {
        let f = self.current_frame();
        let rig = self.rig.as_ref()?;
        let doc = self.doc.as_mut()?;
        if !doc.keys.contains_key(&f) {
            let pose = doc.sample(f as f32, &rig.bind);
            let ease = doc.keys.range(..f).next_back().map(|(_, k)| k.ease).unwrap_or(Ease::Smooth);
            doc.keys.insert(f, Keyframe { pose, ease });
        }
        self.dirty = true;
        doc.keys.get_mut(&f).map(|k| &mut k.pose)
    }

    fn animations_dir(sh: &Shared) -> Option<PathBuf> {
        sh.session.as_ref().map(|s| s.animations_dir())
    }

    fn save(&mut self, sh: &mut Shared, name: Option<String>) {
        let (Some(rig), Some(doc)) = (&self.rig, &mut self.doc) else { return };
        let Some(dir) = Self::animations_dir(sh) else { return };
        let _ = sh.files.ensure();
        let _ = std::fs::create_dir_all(&dir);
        let name = name.or_else(|| doc.name.clone()).unwrap_or_else(|| anim::next_auto_name(&dir, &rig.qc_name));
        let clean: String = name.chars().map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
        doc.name = Some(clean.clone());
        let path = dir.join(format!("{clean}.txt"));
        match std::fs::write(&path, doc.to_text()) {
            Ok(()) => {
                self.dirty = false;
                self.doc_path = Some(path.clone());
                sh.notify(format!("Saved {}", path.display()));
            }
            Err(e) => sh.error(format!("Could not save animation: {e}")),
        }
    }

    fn export(&mut self, sh: &mut Shared, dmx: bool) {
        let (Some(rig), Some(doc)) = (&self.rig, &self.doc) else { return };
        let ext = if dmx { "dmx" } else { "smd" };
        let default = format!("{}.{ext}", doc.name.clone().unwrap_or_else(|| format!("{}_animation", rig.qc_name)));
        let dlg = rfd::FileDialog::new().set_directory(rig.qc_path.parent().unwrap_or(Path::new("."))).set_file_name(&default).add_filter(if dmx { "DMX animation" } else { "SMD animation" }, &[ext]);
        if let Some(p) = dlg.save_file() {
            let text = if dmx { doc.export_dmx(rig) } else { doc.export_smd(rig) };
            match std::fs::write(&p, text) {
                Ok(()) => sh.notify(format!("Exported {}", p.display())),
                Err(e) => sh.error(format!("Export failed: {e}")),
            }
        }
    }

    fn open_anim_file(&mut self, path: &Path, sh: &mut Shared) {
        let doc = match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| AnimDoc::from_text(&t)) {
            Ok(d) => d,
            Err(e) => {
                sh.error(format!("Could not open {}: {e}", path.display()));
                return;
            }
        };
        if !doc.qc_path.is_file() {
            self.modal = Modal::QcMissing { doc, path: path.to_path_buf() };
            return;
        }
        self.finish_open(doc, path.to_path_buf(), sh);
    }

    fn finish_open(&mut self, doc: AnimDoc, path: PathBuf, sh: &mut Shared) {
        let same_qc = self.rig.as_ref().map(|r| r.qc_path == doc.qc_path).unwrap_or(false);
        if !same_qc && !self.load_qc(&doc.qc_path.clone(), sh) {
            return;
        }
        let Some(rig) = &self.rig else { return };
        let diffs = doc.rig_differences(rig);
        if !diffs.is_empty() {
            self.modal = Modal::RigMismatch { doc, diffs, path };
            return;
        }
        self.apply_doc(doc, path);
    }

    fn apply_doc(&mut self, mut doc: AnimDoc, path: PathBuf) {
        if let Some(rig) = &self.rig {
            // map bones by name in case of a (confirmed) mismatch
            if doc.rig_differences(rig).is_empty() {
                doc.bones = rig.bone_signature();
            } else {
                let names: Vec<String> = doc.bones.iter().map(|b| b.0.clone()).collect();
                for k in doc.keys.values_mut() {
                    let old = k.pose.clone();
                    k.pose = rig.bones.iter().enumerate().map(|(i, b)| names.iter().position(|n| n.eq_ignore_ascii_case(&b.name)).and_then(|j| old.get(j).copied()).unwrap_or(rig.bind[i])).collect();
                }
                doc.bones = rig.bone_signature();
            }
            doc.qc_path = rig.qc_path.clone();
        }
        self.doc = Some(doc);
        self.doc_path = Some(path);
        self.dirty = false;
        self.undo.clear();
        self.redo.clear();
        self.frame = 0.0;
        self.update_display_rot();
    }

    fn run_or_confirm(&mut self, action: PendingAction, sh: &mut Shared) {
        if self.dirty {
            self.modal = Modal::ConfirmDiscard(Box::new(action));
        } else {
            self.run_action(action, sh);
        }
    }

    fn run_action(&mut self, action: PendingAction, sh: &mut Shared) {
        match action {
            PendingAction::NewAnim => {
                if let Some(rig) = &self.rig {
                    self.doc = Some(AnimDoc::new(rig));
                    self.doc_path = None;
                    self.dirty = false;
                    self.undo.clear();
                    self.frame = 0.0;
                    self.update_display_rot();
                }
            }
            PendingAction::OpenQc(p) => {
                self.load_qc(&p, sh);
            }
            PendingAction::OpenAnim(p) => self.open_anim_file(&p, sh),
            PendingAction::ImportSmd(p) => self.import_smd(&p, sh),
        }
    }

    /// Is a QC open?
    pub fn has_rig(&self) -> bool {
        self.rig.is_some()
    }

    /// Import an SMD as a new animation, the way Import SMD... does (asks about unsaved
    /// changes and skeleton differences first). Used by the Animation Retargeter.
    pub fn request_import_smd(&mut self, path: PathBuf, sh: &mut Shared) {
        self.run_or_confirm(PendingAction::ImportSmd(path), sh);
    }

    /// Import an SMD animation: warn first if its bones differ from the QC's.
    fn import_smd(&mut self, path: &Path, sh: &mut Shared) {
        let Some(rig) = &self.rig else { return };
        let smd = match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| crate::formats::smd::Smd::parse(&t)) {
            Ok(s) => s,
            Err(e) => {
                sh.error(format!("Could not read {}: {e}", path.display()));
                return;
            }
        };
        if smd.frames.is_empty() || smd.nodes.is_empty() {
            sh.error(format!("{} has no skeleton animation (no 'nodes' / 'skeleton' frames).", path.display()));
            return;
        }
        let m = anim::match_smd(&smd, rig);
        if m.diffs.is_empty() {
            self.finish_import(&smd, &m, path);
        } else {
            self.modal = Modal::ImportMismatch { smd: Box::new(smd), m: Box::new(m), path: path.to_path_buf() };
        }
    }

    fn finish_import(&mut self, smd: &crate::formats::smd::Smd, m: &anim::SmdMatch, path: &Path) {
        let Some(rig) = &self.rig else { return };
        let (fps, looping) = anim::qc_sequence_settings(&rig.qc_path, path);
        let mut doc = anim::import_smd(smd, rig, m, fps.unwrap_or(30.0), looping.unwrap_or(false));
        // the SMD has one pose per frame; turn it back into pose-to-pose keys
        anim::reduce_keys(&mut doc, rig);
        let file = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        self.status = format!(
            "Imported {file}: {} frames at {} fps{}, {} keys (frames between keys are reproduced within {}\u{00b0}). Not saved yet: Save adds it to the session's animations.",
            doc.frames,
            doc.fps,
            if fps.is_some() { " (from the QC's $sequence)" } else { "" },
            doc.keys.len(),
            anim::REDUCE_ROT_TOL_DEG,
        );
        self.doc = Some(doc);
        self.doc_path = None;
        self.dirty = true;
        self.undo.clear();
        self.redo.clear();
        self.frame = 0.0;
        self.playing = false;
        self.update_display_rot();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        if self.rig.is_some() && !self.materials_with_fs && sh.fs.is_some() {
            // game finished mounting after the QC was opened: retry materials
            if let Some(rig) = self.rig.take() {
                self.load_materials(&rig, sh);
                self.rig = Some(rig);
            }
        }
        self.push_textures(sh);
        if !ui.input(|i| i.pointer.any_down()) {
            self.in_gesture = false;
            self.pins = None;
        }
        self.shortcuts(ui, sh);
        self.toolbar(ui, sh);
        ui.separator();
        if self.rig.is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.heading("Animator");
                ui.label("Open the .QC of a decompiled (or your own) model to start. Its reference SMDs, skeleton and textures are loaded automatically.");
                ui.add_space(8.0);
                if ui.button("Open QC...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("QC", &["qc"]).pick_file() {
                        self.load_qc(&p, sh);
                    }
                }
                if ui.button("Open saved animation...").clicked() {
                    self.open_list(sh);
                }
            });
            self.modals(ui.ctx(), sh);
            return;
        }
        egui::Panel::left("anim_left").resizable(true).default_size(290.0).frame(egui::Frame::new().inner_margin(4.0)).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("anim_left_scroll").show(ui, |ui| self.left_panel(ui));
        });
        egui::Panel::bottom("anim_timeline").resizable(true).default_size(150.0).frame(egui::Frame::new().inner_margin(4.0)).show(ui, |ui| self.timeline(ui));
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| self.viewport(ui, sh));
        self.modals(ui.ctx(), sh);
    }

    fn open_list(&mut self, sh: &Shared) {
        let mut files: Vec<PathBuf> = Self::animations_dir(sh)
            .and_then(|d| std::fs::read_dir(d).ok())
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().map(|e| e.eq_ignore_ascii_case("txt")).unwrap_or(false)).collect())
            .unwrap_or_default();
        files.sort();
        self.modal = Modal::OpenList(files);
    }

    fn shortcuts(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        if self.rig.is_none() || ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (ctrl, s, z, y, k, space, del) = ui.input(|i| (i.modifiers.ctrl, i.key_pressed(egui::Key::S), i.key_pressed(egui::Key::Z), i.key_pressed(egui::Key::Y), i.key_pressed(egui::Key::K), i.key_pressed(egui::Key::Space), i.key_pressed(egui::Key::Delete)));
        if ctrl && s {
            self.save(sh, None);
        }
        if ctrl && z {
            self.undo_step(true);
        }
        if ctrl && y {
            self.undo_step(false);
        }
        if k && !ctrl {
            self.begin_edit();
            let _ = self.edit_pose();
        }
        if space {
            self.playing = !self.playing;
        }
        if del {
            self.delete_key();
        }
    }

    fn undo_step(&mut self, undo: bool) {
        let Some(doc) = &mut self.doc else { return };
        let (from, to) = if undo { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(state) = from.pop() {
            to.push(std::mem::replace(&mut doc.keys, state));
            self.dirty = true;
        }
    }

    fn delete_key(&mut self) {
        let f = self.current_frame();
        if self.doc.as_ref().map(|d| d.keys.contains_key(&f) && d.keys.len() > 1).unwrap_or(false) {
            self.begin_edit();
            self.in_gesture = false;
            if let Some(d) = &mut self.doc {
                d.keys.remove(&f);
            }
            self.dirty = true;
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open QC...").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("QC", &["qc"]).pick_file() {
                    self.run_or_confirm(PendingAction::OpenQc(p), sh);
                }
            }
            let has = self.rig.is_some();
            if ui.add_enabled(has, egui::Button::new("New animation")).clicked() {
                self.run_or_confirm(PendingAction::NewAnim, sh);
            }
            if ui.button("Open animation...").clicked() {
                self.open_list(sh);
            }
            if ui.add_enabled(has, egui::Button::new("Save")).on_hover_text("Ctrl+S. Unnamed animations are saved as <qc>_animation_N in the session's animations folder").clicked() {
                self.save(sh, None);
            }
            if ui.add_enabled(has, egui::Button::new("Save as...")).clicked() {
                let current = self.doc.as_ref().and_then(|d| d.name.clone()).unwrap_or_default();
                self.modal = Modal::SaveAs(current);
            }
            if ui.add_enabled(has, egui::Button::new("Import SMD...")).on_hover_text("Open an SMD animation on this QC's skeleton (one key per frame). It is not saved until you press Save.").clicked() {
                let dir = self.rig.as_ref().and_then(|r| r.qc_path.parent().map(|p| p.to_path_buf())).unwrap_or_default();
                if let Some(p) = rfd::FileDialog::new().set_directory(dir).add_filter("SMD animation", &["smd"]).pick_file() {
                    self.run_or_confirm(PendingAction::ImportSmd(p), sh);
                }
            }
            ui.separator();
            if ui.add_enabled(has, egui::Button::new("Export SMD...")).clicked() {
                self.export(sh, false);
            }
            if ui.add_enabled(has, egui::Button::new("Export DMX...")).clicked() {
                self.export(sh, true);
            }
            ui.separator();
            if let (Some(rig), Some(doc)) = (&self.rig, &self.doc) {
                ui.label(RichText::new(format!("{}{}", doc.display_name(), if self.dirty { " *" } else { "" })).strong().color(sh.theme.accent));
                ui.label(RichText::new(format!("QC: {}", rig.qc_path.display())).weak());
            }
        });
        if !self.status.is_empty() {
            ui.label(RichText::new(&self.status).small().weak());
        }
    }

    fn left_panel(&mut self, ui: &mut egui::Ui) {
        if self.rig.is_none() {
            return;
        }
        ui.label(RichText::new("Display").strong());
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.show_mesh, "Mesh");
            ui.checkbox(&mut self.show_bones, "Bones");
            ui.checkbox(&mut self.bone_names, "Names");
            ui.selectable_value(&mut self.mode, RenderMode::Textured, "Textured");
            ui.selectable_value(&mut self.mode, RenderMode::Smooth, "Shaded");
            ui.selectable_value(&mut self.mode, RenderMode::Wireframe, "Wire");
        });
        let mut stand_changed = false;
        ui.horizontal(|ui| {
            stand_changed = ui
                .checkbox(&mut self.auto_stand, "Stand the model up")
                .on_hover_text("Display only: some rigs (e.g. TF2 characters) have a reference pose that lies down; it is stood up while an animation still lies like it. Animations that are upright already (e.g. imported from a decompiled model) are left as they are. Exported animations are not affected.")
                .changed();
        });
        if stand_changed {
            self.update_display_rot();
        }
        let Some(rig) = &self.rig else { return };
        ui.separator();
        // ---- posing tool
        ui.label(RichText::new("Posing tool").strong());
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tool, Tool::Move, "Move").on_hover_text("Arrows: move sideways (red) or up/down (green). Centre: move freely");
            ui.selectable_value(&mut self.tool, Tool::Rotate, "Rotate").on_hover_text("Rings: turn left/right (red), tilt up/down (green), twist (outer). Centre: move freely");
            ui.label(RichText::new("right-click a bone to switch").small().weak());
        });
        ui.checkbox(&mut self.move_translates, "Moving a bone stretches it").on_hover_text("Off: moving a bone that isn't an IK hand/foot (or, with the easy rig, the pelvis) swings it around its parent's joint, so bone lengths stay the same.\nOn: the bone itself is translated (like Source Filmmaker's move tool).");
        ui.separator();
        // ---- easy rig
        ui.label(RichText::new("Easy rig (IK)").strong());
        if self.chains.is_empty() {
            if ui.button("Create easy rig").on_hover_text("Finds arms and legs by bone name so that moving a hand or foot moves the whole limb").clicked() {
                self.chains = anim::detect_chains(rig);
                self.easy_rig = !self.chains.is_empty();
                self.status = if self.chains.is_empty() { "No hand/foot chains found from the bone names. Add one manually below.".into() } else { format!("Easy rig: {} chain(s) found", self.chains.len()) };
            }
        } else {
            ui.checkbox(&mut self.easy_rig, "Easy rig enabled");
            ui.checkbox(&mut self.ik_pin, "Hands and feet stay put").on_hover_text(
                "Like Source Filmmaker's easy rig: moving or turning the pelvis, the spine, a clavicle or any other bone above a limb leaves its hand/foot where it is (rotation included), and the elbow/knee keeps pointing the same way.\nBones above the pelvis (a separate root bone) still carry the whole model.\nOff: the hands and feet move with the body.",
            );
            let mut remove = None;
            for (i, c) in self.chains.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut c.enabled, &c.name);
                    if ui.small_button("x").clicked() {
                        remove = Some(i);
                    }
                });
                ui.label(RichText::new(c.bones.iter().map(|&b| rig.bones[b].name.clone()).collect::<Vec<_>>().join(" > ")).small().weak());
            }
            if let Some(i) = remove {
                self.chains.remove(i);
            }
        }
        if let Some(b) = self.sel_bone {
            if ui.button(format!("Add IK chain ending at '{}'", rig.bones[b].name)).on_hover_text("Uses the selected bone and its two parents").clicked() {
                let mut chain = vec![b];
                let mut p = rig.bones[b].parent;
                while p >= 0 && chain.len() < 3 {
                    chain.push(p as usize);
                    p = rig.bones[p as usize].parent;
                }
                chain.reverse();
                if chain.len() >= 2 {
                    self.chains.push(IkChain { name: format!("Custom ({})", rig.bones[b].name), bones: chain, enabled: true });
                    self.easy_rig = true;
                }
            }
        }
        ui.label(RichText::new("Drag a joint or the gizmo to pose: an IK hand/foot (green) pulls the whole limb, an elbow/knee (blue) swings it while the hand/foot stays put, Rotate turns the bone itself. Moving the pelvis or spine leaves the hands and feet where they are. Drag empty space to orbit. Ctrl+drag moves the selected bone from anywhere.").small().weak());
        ui.separator();

        // ---- selected bone transform
        if let Some(b) = self.sel_bone {
            ui.label(RichText::new(format!("Bone: {}", rig.bones[b].name)).strong());
            let f = self.current_frame();
            let sampled = self.doc.as_ref().map(|d| d.sample(f as f32, &rig.bind)).unwrap_or_default();
            if let Some(&(p, q)) = sampled.get(b) {
                let e = quat_to_euler(q);
                let mut pos = [p.x, p.y, p.z];
                let mut rot = [e.x.to_degrees(), e.y.to_degrees(), e.z.to_degrees()];
                let (mut pos_changed, mut rot_changed) = (false, false);
                egui::Grid::new("bone_xf").num_columns(4).show(ui, |ui| {
                    ui.label("Position");
                    for v in &mut pos {
                        pos_changed |= ui.add(egui::DragValue::new(v).speed(0.05).max_decimals(3)).changed();
                    }
                    ui.end_row();
                    ui.label("Rotation °");
                    for v in &mut rot {
                        rot_changed |= ui.add(egui::DragValue::new(v).speed(0.5).max_decimals(2)).changed();
                    }
                    ui.end_row();
                });
                if pos_changed || rot_changed {
                    let mut pose = sampled.clone();
                    let fresh = self.fresh_pins(rig, &sampled, Some((b, !rot_changed)));
                    pose[b] = (Vec3::from_array(pos), euler_to_quat(Vec3::new(rot[0].to_radians(), rot[1].to_radians(), rot[2].to_radians())));
                    anim::restore_limbs(rig, &mut pose, self.current_pins(&fresh));
                    if let Some(p) = fresh {
                        self.pins = Some(p);
                    }
                    self.begin_edit();
                    if let Some(p) = self.edit_pose() {
                        *p = pose;
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Reset bone").clicked() {
                        let bind = self.rig.as_ref().map(|r| r.bind[b]);
                        self.begin_edit();
                        self.in_gesture = false;
                        if let (Some(bind), Some(pose)) = (bind, self.edit_pose()) {
                            pose[b] = bind;
                        }
                    }
                    if ui.button("Reset whole pose").clicked() {
                        let bind = self.rig.as_ref().map(|r| r.bind.clone());
                        self.begin_edit();
                        self.in_gesture = false;
                        if let (Some(bind), Some(pose)) = (bind, self.edit_pose()) {
                            *pose = bind;
                        }
                    }
                });
            }
            ui.separator();
        }

        // ---- bone list
        let Some(rig) = &self.rig else { return };
        ui.label(RichText::new(format!("Bones ({})", rig.bones.len())).strong());
        ui.add(egui::TextEdit::singleline(&mut self.bone_filter).hint_text("filter"));
        let f = self.bone_filter.to_ascii_lowercase();
        let depth = |mut i: usize| {
            let mut d = 0;
            while rig.bones[i].parent >= 0 && d < 40 {
                i = rig.bones[i].parent as usize;
                d += 1;
            }
            d
        };
        for (i, b) in rig.bones.iter().enumerate() {
            if !f.is_empty() && !b.name.to_ascii_lowercase().contains(&f) {
                continue;
            }
            let indent = if f.is_empty() { "  ".repeat(depth(i).min(12)) } else { String::new() };
            let is_eff = self.chains.iter().any(|c| c.enabled && c.bones.last() == Some(&i));
            let label = format!("{indent}{}{}", b.name, if is_eff { "  [IK]" } else { "" });
            if ui.selectable_label(self.sel_bone == Some(i), label).clicked() {
                self.sel_bone = Some(i);
            }
        }
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let Some(rig) = &self.rig else { return };
        let Some(doc) = &mut self.doc else { return };
        let mut changed_doc = false;
        // "Selected bone's keys": the keys where the selected bone changes from the key before.
        // Keys stay whole-pose (pose to pose); this only filters what the track shows.
        let bone_filter = self.sel_bone.filter(|_| self.keys_for_bone);
        let moves_bone: std::collections::BTreeSet<u32> = match bone_filter {
            Some(b) => {
                let mut prev: Option<(Vec3, Quat)> = None;
                let mut set = std::collections::BTreeSet::new();
                for (f, k) in &doc.keys {
                    let cur = k.pose.get(b).copied().unwrap_or(rig.bind[b]);
                    if prev.is_none_or(|p| p.0.distance(cur.0) > 1e-3 || p.1.angle_between(cur.1).to_degrees() > 0.05) {
                        set.insert(*f);
                    }
                    prev = Some(cur);
                }
                set
            }
            None => doc.keys.keys().copied().collect(),
        };
        ui.horizontal_wrapped(|ui| {
            if ui.button(if self.playing { "Pause" } else { "Play" }).clicked() {
                self.playing = !self.playing;
            }
            if ui.button("|<").clicked() {
                self.frame = 0.0;
            }
            if ui.button("< key").clicked() {
                let f = self.frame.round() as u32;
                if let Some(k) = moves_bone.range(..f).next_back() {
                    self.frame = *k as f32;
                }
            }
            if ui.button("<").clicked() {
                self.frame = (self.frame.round() - 1.0).max(0.0);
            }
            if ui.button(">").clicked() {
                self.frame = (self.frame.round() + 1.0).min((doc.frames.max(1) - 1) as f32);
            }
            if ui.button("key >").clicked() {
                let f = self.frame.round() as u32;
                if let Some(k) = moves_bone.range(f + 1..).next() {
                    self.frame = *k as f32;
                }
            }
            ui.label(format!("Frame {:.0} / {}", self.frame.round(), doc.frames.max(1) - 1))
                .on_hover_text("On the track below: mouse wheel up zooms in and down zooms out (around the mouse), Shift + wheel pans, and holding the left button on a key moves it.");
            let last = (doc.frames.max(1) - 1) as f32;
            if self.tl_zoom > 1.01 && last > 1.0 {
                let span = (last / self.tl_zoom).max(1.0);
                ui.label(RichText::new(format!("showing {:.0}-{:.0}", self.tl_start, (self.tl_start + span).min(last))).weak());
                if ui.small_button("Fit").on_hover_text("Zoom out to every frame").clicked() {
                    self.tl_zoom = 1.0;
                    self.tl_start = 0.0;
                }
            }
            ui.separator();
            ui.label("FPS");
            changed_doc |= ui.add(egui::DragValue::new(&mut doc.fps).range(1.0..=240.0).speed(0.2)).changed();
            ui.label("Frames");
            changed_doc |= ui.add(egui::DragValue::new(&mut doc.frames).range(1..=100_000)).changed();
            changed_doc |= ui.checkbox(&mut doc.looping, "Loop").changed();
            ui.label("Smoothing");
            changed_doc |= ui.add(egui::Slider::new(&mut doc.smoothing, 0.0..=1.0)).on_hover_text("Blends every transition toward a smooth spline through the keys").changed();
            ui.separator();
            ui.checkbox(&mut self.keys_for_bone, "Selected bone's keys").on_hover_text(
                "Show only the keys where the selected bone moves (< key / key > jump between them). The other keys stay as small dots: keys still hold the whole pose.",
            );
            if self.keys_for_bone {
                match self.sel_bone.and_then(|b| rig.bones.get(b)) {
                    Some(b) => ui.label(RichText::new(format!("{}: {} of {} keys", b.name, moves_bone.len(), doc.keys.len())).weak()),
                    None => ui.label(RichText::new("select a bone").weak()),
                };
            }
        });
        // track with key markers. The mouse wheel zooms it around the mouse (up: in, down:
        // out) and Shift + wheel pans; a key held with the left button moves along it (green
        // while held); anywhere else, click or drag to pick the frame
        let max = (doc.frames.max(1) - 1) as f32;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click_and_drag());
        let inner = (rect.width() - 16.0).max(1.0);
        let min_span = max.clamp(1.0, 8.0);
        let mut span = (max / self.tl_zoom.max(1.0)).clamp(min_span, max.max(1.0));
        if resp.hovered() {
            let (d, mouse) = ui.input(|i| (i.smooth_scroll_delta, i.pointer.hover_pos()));
            if d.y != 0.0 && max > min_span {
                if let Some(m) = mouse {
                    // the frame under the mouse stays under it
                    let t = ((m.x - rect.left() - 8.0) / inner).clamp(0.0, 1.0);
                    let anchor = self.tl_start + t * span;
                    span = (span * (-d.y * 0.004).exp()).clamp(min_span, max);
                    self.tl_zoom = max / span;
                    self.tl_start = anchor - t * span;
                }
            }
            if d.x != 0.0 {
                self.tl_start -= d.x / inner * span;
            }
        }
        // follow the playhead when playback or the buttons take it out of view
        if self.frame != self.tl_last_frame && self.drag_key.is_none() && (self.frame < self.tl_start || self.frame > self.tl_start + span) {
            self.tl_start = if self.playing { self.frame } else { self.frame - span * 0.5 };
        }
        self.tl_start = self.tl_start.clamp(0.0, (max - span).max(0.0));
        let start = self.tl_start;
        let x_of = |f: f32| rect.left() + 8.0 + inner * if max > 0.0 { (f - start) / span } else { 0.0 };
        let f_of = |x: f32| start + (x - rect.left() - 8.0) / inner * span;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, Color32::from_black_alpha(150));
        // frame numbers at least ~45 pixels apart
        let px = inner / span;
        let step = [1u32, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10_000, 20_000, 50_000].into_iter().find(|s| *s as f32 * px >= 45.0).unwrap_or(100_000);
        let mut f = (start / step as f32).ceil() as u32 * step;
        while f as f32 <= (start + span).min(max) {
            let x = x_of(f as f32);
            painter.line_segment([egui::pos2(x, rect.bottom() - 8.0), egui::pos2(x, rect.bottom())], egui::Stroke::new(1.0, Color32::GRAY));
            painter.text(egui::pos2(x + 2.0, rect.bottom() - 8.0), egui::Align2::LEFT_BOTTOM, f.to_string(), egui::FontId::proportional(9.0), Color32::GRAY);
            f += step;
        }
        // grabbing and moving a key
        let (pointer, pressed, down) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_pressed(), i.pointer.primary_down()));
        let key_at = |p: egui::Pos2| -> Option<u32> {
            if !rect.contains(p) || p.y > rect.top() + 22.0 {
                return None;
            }
            let lo = f_of(p.x - 7.0).floor().max(0.0) as u32;
            let hi = f_of(p.x + 7.0).ceil().max(0.0) as u32;
            let dist = |k: u32| (x_of(k as f32) - p.x).abs();
            doc.keys.range(lo..=hi).map(|(k, _)| *k).filter(|&k| dist(k) <= 7.0).min_by(|a, b| dist(*a).total_cmp(&dist(*b)))
        };
        let was_held = self.drag_key.is_some();
        if pressed && resp.hovered() {
            if let Some((p, k)) = pointer.and_then(|p| Some((p, key_at(p)?))) {
                self.drag_key = Some((k, k as f32 - f_of(p.x)));
                self.playing = false;
                self.frame = k as f32;
            }
        }
        if !down {
            self.drag_key = None;
        }
        let mut key_move: Option<(u32, u32)> = None;
        if let (Some((cur, grab)), Some(p)) = (self.drag_key, pointer) {
            let target = (f_of(p.x) + grab).round().clamp(0.0, max) as u32;
            // (it never lands on another key: drag past it to the frames beyond)
            if target != cur && !doc.keys.contains_key(&target) {
                key_move = Some((cur, target));
                self.drag_key = Some((target, grab));
            }
        }
        let held = self.drag_key.map(|d| d.0);
        if held.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.hovered() && pointer.and_then(key_at).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        let held_color = Color32::from_rgb(80, 220, 90);
        let lo = start.floor().max(0.0) as u32;
        let hi = (start + span).ceil() as u32;
        for (k, key) in doc.keys.range(lo..=hi).chain(key_move.and_then(|(a, _)| doc.keys.get_key_value(&a)).filter(|(a, _)| !(lo..=hi).contains(*a))) {
            // (the held key is drawn where it is going this frame)
            let at = match key_move {
                Some((a, b)) if a == *k => b,
                _ => *k,
            };
            let x = x_of(at as f32);
            let is_held = held == Some(at);
            if !moves_bone.contains(k) && !is_held {
                // a key that leaves the selected bone where it was
                painter.circle_filled(egui::pos2(x, rect.top() + 11.0), 1.8, Color32::from_gray(110));
                continue;
            }
            let c = if is_held {
                held_color
            } else {
                match key.ease {
                    Ease::Hold => Color32::from_rgb(200, 120, 120),
                    Ease::Linear => Color32::from_rgb(200, 200, 200),
                    _ => Color32::from_rgb(232, 200, 90),
                }
            };
            painter.add(egui::Shape::convex_polygon(vec![egui::pos2(x, rect.top() + 4.0), egui::pos2(x + 5.0, rect.top() + 11.0), egui::pos2(x, rect.top() + 18.0), egui::pos2(x - 5.0, rect.top() + 11.0)], c, egui::Stroke::NONE));
        }
        let cx = x_of(key_move.map(|m| m.1 as f32).unwrap_or(self.frame));
        painter.line_segment([egui::pos2(cx, rect.top()), egui::pos2(cx, rect.bottom())], egui::Stroke::new(2.0, Color32::from_rgb(255, 90, 90)));
        if held.is_none() && !was_held && (resp.dragged() || resp.clicked()) {
            if let Some(p) = resp.interact_pointer_pos() {
                self.frame = f_of(p.x).clamp(0.0, max).round();
                self.playing = false;
            }
        }
        self.tl_last_frame = key_move.map(|m| m.1 as f32).unwrap_or(self.frame);
        // key operations
        let f = self.frame.round() as u32;
        let mut new_key = false;
        let mut del = false;
        let mut copy = false;
        let mut paste = false;
        ui.horizontal_wrapped(|ui| {
            new_key = ui.button("Set key (K)").clicked();
            del = ui.add_enabled(doc.keys.contains_key(&f) && doc.keys.len() > 1, egui::Button::new("Delete key")).clicked();
            copy = ui.button("Copy pose").clicked();
            paste = ui.add_enabled(self.clipboard.is_some(), egui::Button::new("Paste pose")).clicked();
            ui.separator();
            // ease of the segment that starts at or before this frame
            let seg_key = doc.keys.range(..=f).next_back().map(|(k, _)| *k);
            if let Some(sk) = seg_key {
                let cur = doc.keys[&sk].ease;
                ui.label(format!("Transition from key {sk}:"));
                egui::ComboBox::from_id_salt("ease").selected_text(cur.label()).show_ui(ui, |ui| {
                    for e in Ease::ALL {
                        if ui.selectable_label(cur == e, e.label()).clicked() {
                            if let Some(k) = doc.keys.get_mut(&sk) {
                                k.ease = e;
                            }
                            changed_doc = true;
                        }
                    }
                });
            }
            ui.separator();
            ui.label("Fade frame");
            ui.add(egui::DragValue::new(&mut self.fade_from).range(0..=doc.frames.max(1) - 1));
            ui.label("into frame");
            ui.add(egui::DragValue::new(&mut self.fade_to).range(0..=doc.frames.max(1) - 1));
            egui::ComboBox::from_id_salt("fade_ease").selected_text(self.fade_ease.label()).show_ui(ui, |ui| {
                for e in [Ease::Smooth, Ease::Linear, Ease::EaseIn, Ease::EaseOut, Ease::Spline] {
                    ui.selectable_value(&mut self.fade_ease, e, e.label());
                }
            });
            if ui.button("Apply fade").on_hover_text("Replaces the keys between the two frames with a smooth blend from the first pose into the second").clicked() && self.fade_to > self.fade_from {
                self.undo.push(doc.keys.clone());
                doc.crossfade(self.fade_from, self.fade_to, self.fade_ease, &rig.bind);
                changed_doc = true;
            }
        });
        if changed_doc {
            self.dirty = true;
        }
        if copy {
            self.clipboard = Some(doc.sample(f as f32, &rig.bind));
        }
        if new_key {
            self.begin_edit();
            self.in_gesture = false;
            let _ = self.edit_pose();
        }
        if del {
            self.delete_key();
        }
        if paste {
            if let Some(c) = self.clipboard.clone() {
                self.begin_edit();
                self.in_gesture = false;
                if let Some(p) = self.edit_pose() {
                    *p = c;
                }
            }
        }
        if let Some((from, to)) = key_move {
            // one undo step for the whole drag (the gesture ends when the button is let go)
            self.begin_edit();
            if let Some(d) = &mut self.doc {
                if let Some(k) = d.keys.remove(&from) {
                    d.keys.insert(to, k);
                }
            }
            self.dirty = true;
            self.frame = to as f32;
        }
    }

    fn viewport(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
        let aspect = rect.width() / rect.height().max(1.0);
        // playback
        let now = Instant::now();
        let dt = self.last_tick.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(0.0).min(0.1);
        self.last_tick = Some(now);
        if let Some(doc) = &self.doc {
            let max = (doc.frames.max(1) - 1) as f32;
            if self.playing {
                self.frame += dt * doc.fps;
                if self.frame > max {
                    // the preview always loops; `Loop` controls how the last key blends back to the first
                    self.frame = 0.0;
                }
                ui.ctx().request_repaint();
            }
        }
        let shown_frame = if self.playing { self.frame } else { self.frame.round() };
        let world_now = match (&self.rig, &self.doc) {
            (Some(rig), Some(doc)) => rig.world(&doc.sample(shown_frame, &rig.bind)),
            _ => return,
        };
        let vp = self.camera.view_proj(aspect) * glam::Mat4::from_quat(self.display_rot);
        let gizmo = self.gizmo(&world_now, vp, rect);
        // A left drag that starts on a gizmo handle uses it; on a joint it selects the bone and
        // moves it freely; anywhere else it orbits. Ctrl + left drag moves the selected bone
        // from anywhere.
        if resp.drag_started_by(egui::PointerButton::Primary) {
            self.drag_handle = None;
            if let Some(origin) = ui.input(|i| i.pointer.press_origin()) {
                if ctrl && self.sel_bone.is_some() {
                    self.drag_handle = Some(Handle::Free);
                } else if !shift {
                    if let Some(h) = gizmo.as_ref().and_then(|g| g.hit(self.tool, origin)) {
                        self.drag_handle = Some(h);
                    } else if self.show_bones {
                        if let Some(b) = pick_joint(&world_now, vp, rect, origin) {
                            self.sel_bone = Some(b);
                            self.drag_handle = Some(Handle::Free);
                        }
                    }
                }
            }
            if self.drag_handle.is_some() {
                self.playing = false;
            }
        }
        if !resp.dragged() {
            self.drag_handle = None;
        }
        // right-click a bone: select it and switch between Move and Rotate
        if resp.secondary_clicked() && self.show_bones {
            if let Some(pos) = resp.interact_pointer_pos() {
                let on_centre = gizmo.as_ref().map(|g| g.hit(self.tool, pos) == Some(Handle::Free)).unwrap_or(false);
                let b = if on_centre { self.sel_bone } else { pick_joint(&world_now, vp, rect, pos) };
                if let Some(b) = b {
                    self.sel_bone = Some(b);
                    self.tool = if self.tool == Tool::Move { Tool::Rotate } else { Tool::Move };
                }
            }
        }
        let manip = self.drag_handle.is_some() && self.sel_bone.is_some() && resp.dragged_by(egui::PointerButton::Primary);
        if self.camera.handle_input(&resp, ui, !manip) {
            ui.ctx().request_repaint();
        }
        // F: fly to the selected bone (or frame the whole model)
        if resp.hovered() && !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::F)) {
            match self.sel_bone.and_then(|b| world_now.get(b)) {
                Some(w) => self.camera.fly_to(self.display_rot * Vec3::from(w.translation), self.model_radius * 0.8),
                None => self.camera.fly_to(self.model_center, self.model_radius / (self.camera.fov.to_radians() * 0.5).tan() * 1.1),
            }
            ui.ctx().request_repaint();
        }
        if manip {
            let d = resp.drag_delta();
            if d != egui::Vec2::ZERO {
                if let Some(h) = self.drag_handle {
                    self.apply_gizmo(h, d, resp.interact_pointer_pos(), rect, vp);
                }
            }
        }
        let (Some(rig), Some(doc)) = (&self.rig, &self.doc) else { return };
        let pose = doc.sample(shown_frame, &rig.bind);
        let world = rig.world(&pose);
        let mut cli_capture = None;
        if let Some(shot) = &mut self.cli_shot {
            // wait for the game to mount (materials come from it)
            if sh.fs.is_some() {
                shot.frames += 1;
            }
            if shot.frames == 2 {
                // --focus-bone: fly to that bone
                if let Some((b, dist)) = shot.focus.as_ref().and_then(|(n, d)| Some((rig.bone_index(n)?, *d))) {
                    // face the model: look against the eyes' forward direction when it has eyes
                    if let Some(e) = rig.eyeballs.first() {
                        let fwd = self.display_rot * world[e.bone].transform_vector3(e.forward);
                        self.camera.yaw = (-fwd.y).atan2(-fwd.x);
                        self.camera.pitch = 0.0;
                    }
                    self.camera.fly_to(self.display_rot * Vec3::from(world[b].translation), dist);
                }
            }
            if shot.taken {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            } else if shot.frames >= 120 {
                cli_capture = Some(shot.path.clone());
                shot.taken = true;
            }
            ui.ctx().request_repaint();
        }
        let vp = self.camera.view_proj(aspect) * glam::Mat4::from_quat(self.display_rot);
        let bg = sh.theme.viewport_bg;
        let mut f = FrameData {
            view_proj: vp,
            clear: Some([bg.r() as f32 / 255.0, bg.g() as f32 / 255.0, bg.b() as f32 / 255.0, 1.0]),
            light_dir: Vec3::new(0.6, 0.4, 0.7),
            ambient: 0.35,
            mode: Some(self.mode),
            screenshot: cli_capture,
            ..Default::default()
        };
        {
            // the ground stays level in display space
            let inv = self.display_rot.inverse();
            let mut g = Vec::new();
            render::grid(&mut g, 128.0, 8.0);
            for v in &mut g {
                v.pos = (inv * Vec3::from_array(v.pos)).to_array();
            }
            f.lines.extend(g);
        }
        if self.show_mesh {
            for m in &rig.meshes {
                let skin: Vec<Affine3A> = m.bone_map.iter().enumerate().map(|(i, rb)| rb.and_then(|rb| world.get(rb)).copied().unwrap_or(Affine3A::IDENTITY) * m.inv_bind.get(i).copied().unwrap_or(Affine3A::IDENTITY)).collect();
                let mut cur_mat: Option<&str> = None;
                let mut first = f.indices.len() as u32;
                let flush = |f: &mut FrameData, mat: Option<&str>, first: u32| {
                    let count = f.indices.len() as u32 - first;
                    if count == 0 {
                        return;
                    }
                    let info = mat.and_then(|m| self.materials.get(m));
                    let texture = info.and_then(|i| i.0.clone());
                    let blend = if info.map(|i| i.1).unwrap_or(false) { Blend::Translucent } else if info.and_then(|i| i.2).is_some() { Blend::AlphaTest } else { Blend::Opaque };
                    // eyes: project the iris from the QC eyeball that uses this material
                    let iris = mat.and_then(|m| {
                        let ir = self.irises.get(m)?;
                        let clean = m.trim_end_matches(".bmp").trim_end_matches(".tga").trim_end_matches(".vmt");
                        let e = rig.eyeballs.iter().find(|e| e.material.eq_ignore_ascii_case(clean) || e.material.rsplit('/').next().is_some_and(|s| s.eq_ignore_ascii_case(clean)))?;
                        let bw = world.get(e.bone)?;
                        let (u, v) = crate::scene::iris_projection(bw.transform_point3(e.org), bw.transform_vector3(e.forward), bw.transform_vector3(e.up), e.iris_scale, e.radius);
                        Some(crate::render::IrisDraw { texture: ir.texture.clone(), u, v, replace: ir.mode == crate::scene::IrisMode::Replace, dilation: ir.dilation })
                    });
                    let texture = if iris.as_ref().is_some_and(|i| i.replace) { None } else { texture };
                    f.draws.push(DrawCall { first, count, texture, blend, alpha_ref: info.and_then(|i| i.2).unwrap_or(0.0), cull: false, tint: [1.0; 4], selfillum: false, iris });
                };
                for t in &m.tris {
                    if cur_mat != Some(t.material.as_str()) {
                        flush(&mut f, cur_mat, first);
                        cur_mat = Some(t.material.as_str());
                        first = f.indices.len() as u32;
                    }
                    for v in &t.verts {
                        let mut p = Vec3::ZERO;
                        let mut n = Vec3::ZERO;
                        let mut ws = 0.0f32;
                        if v.links.is_empty() {
                            if let Some(s) = skin.get(v.bone.max(0) as usize) {
                                p = s.transform_point3(v.pos);
                                n = s.transform_vector3(v.normal);
                                ws = 1.0;
                            }
                        } else {
                            for (b, w) in &v.links {
                                if let Some(s) = skin.get((*b).max(0) as usize) {
                                    p += s.transform_point3(v.pos) * *w;
                                    n += s.transform_vector3(v.normal) * *w;
                                    ws += *w;
                                }
                            }
                        }
                        if ws > 0.0 && (ws - 1.0).abs() > 1e-3 {
                            p /= ws;
                        }
                        if ws == 0.0 {
                            p = v.pos;
                            n = v.normal;
                        }
                        f.indices.push(f.vertices.len() as u32);
                        f.vertices.push(GpuVertex { pos: p.to_array(), normal: n.normalize_or(Vec3::Z).to_array(), uv: [v.uv[0], 1.0 - v.uv[1]] });
                    }
                }
                flush(&mut f, cur_mat, first);
            }
        }
        let mut labels = Vec::new();
        let ik_effectors: Vec<usize> = if self.easy_rig { self.chains.iter().filter(|c| c.enabled).filter_map(|c| c.bones.last().copied()).collect() } else { Vec::new() };
        // elbows / knees: dragging them swings the limb (pole control)
        let ik_joints: Vec<usize> = if self.easy_rig { self.chains.iter().filter(|c| c.enabled && c.bones.len() >= 3).map(|c| c.bones[c.bones.len() - 2]).collect() } else { Vec::new() };
        let sel_chain: Vec<usize> = self.sel_bone.and_then(|b| self.ik_chain_for(b).or_else(|| self.ik_chain_with_joint(b))).unwrap_or_default();
        if self.show_bones {
            for (i, b) in rig.bones.iter().enumerate() {
                let p: Vec3 = world[i].translation.into();
                let sel = self.sel_bone == Some(i);
                let in_chain = sel_chain.contains(&i);
                if b.parent >= 0 {
                    let pp: Vec3 = world[b.parent as usize].translation.into();
                    let c = if sel || in_chain { [1.0, 0.95, 0.2, 1.0] } else { [0.9, 0.75, 0.25, 0.85] };
                    render::line(&mut f.overlay_lines, pp, p, c);
                }
                // joint marker
                // a few pixels on screen, whatever the distance
                let depth = (self.display_rot * p - self.camera.eye).dot(self.camera.forward());
                let s = self.camera.units_per_pixel(depth, rect.height()) * 4.0;
                let c = if sel {
                    [1.0, 0.3, 0.3, 1.0]
                } else if ik_effectors.contains(&i) {
                    [0.3, 1.0, 0.5, 1.0]
                } else if ik_joints.contains(&i) {
                    [0.35, 0.8, 1.0, 1.0]
                } else {
                    [1.0, 1.0, 1.0, 0.7]
                };
                for ax in [Vec3::X, Vec3::Y, Vec3::Z] {
                    render::line(&mut f.overlay_lines, p - ax * s, p + ax * s, c);
                }
                if sel {
                    render::axes(&mut f.overlay_lines, world[i], s * 5.0);
                }
                if self.bone_names || sel {
                    if let Some(sp) = render::project(vp, rect, p) {
                        labels.push((sp, b.name.clone()));
                    }
                }
            }
        }
        // selection by click
        if resp.clicked() && !ctrl {
            if let Some(b) = resp.interact_pointer_pos().and_then(|pos| pick_joint(&world, vp, rect, pos)) {
                self.sel_bone = Some(b);
            }
        }
        render::paint_viewport(ui, rect, sh.renderer.clone(), f);
        let painter = ui.painter_at(rect);
        for (p, t) in labels {
            painter.text(p + egui::vec2(5.0, -3.0), egui::Align2::LEFT_BOTTOM, t, egui::FontId::proportional(12.0), Color32::from_rgb(240, 220, 130));
        }
        painter.text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP, format!("{}  frame {:.0}", doc.display_name(), self.frame.round()), egui::FontId::proportional(13.0), Color32::from_white_alpha(200));
        // gizmo on the selected bone
        if let Some(g) = self.gizmo(&world, vp, rect) {
            let hot = self.drag_handle.or_else(|| resp.hover_pos().and_then(|p| g.hit(self.tool, p)));
            g.paint(&painter, self.tool, hot);
        }
        let hint = match self.tool {
            Tool::Move => "MOVE: drag the red arrow to move sideways, the green arrow up/down, the yellow centre freely",
            Tool::Rotate => "ROTATE: red ring turns left/right, green ring tilts up/down, outer ring twists, centre moves freely",
        };
        painter.text(
            rect.left_bottom() + egui::vec2(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{hint}\nRight-click a bone: switch Move / Rotate.  Fly: WASD + Q/E (Shift fast, Alt slow), right-drag to look, scroll to dolly, F to focus the selected bone.\nLeft-drag empty space: orbit.  Middle-drag: pan."),
            egui::FontId::proportional(11.5),
            Color32::from_white_alpha(170),
        );
    }

    /// The IK chain whose hand/foot is bone `b` (when the easy rig is on).
    fn ik_chain_for(&self, b: usize) -> Option<Vec<usize>> {
        if !self.easy_rig {
            return None;
        }
        self.chains.iter().find(|c| c.enabled && c.bones.last() == Some(&b)).map(|c| c.bones.clone())
    }

    /// The IK chain whose elbow/knee (the bone before the hand/foot) is bone `b`.
    fn ik_chain_with_joint(&self, b: usize) -> Option<Vec<usize>> {
        if !self.easy_rig {
            return None;
        }
        self.chains.iter().find(|c| c.enabled && c.bones.len() >= 3 && c.bones[c.bones.len() - 2] == b).map(|c| c.bones.clone())
    }

    /// The easy rig's pelvis (moving it translates it, like Source Filmmaker's rig_pelvis).
    fn pelvis(&self, rig: &Rig) -> Option<usize> {
        if self.easy_rig {
            anim::pelvis_bone(rig, &self.chains)
        } else {
            None
        }
    }

    /// The bone whose own transform dragging handle `h` of bone `b` changes, and whether only
    /// its position changes (see [`Self::move_bone`]); `None` for an IK hand/foot or
    /// elbow/knee, whose limb the IK solve poses itself.
    fn edited_bone(&self, rig: &Rig, world: &[Affine3A], b: usize, h: Handle) -> Option<(usize, bool)> {
        if matches!(h, Handle::RotH | Handle::RotV | Handle::Twist) {
            return Some((b, false));
        }
        if self.ik_chain_for(b).is_some() || self.ik_chain_with_joint(b).is_some() {
            return None;
        }
        let parent = rig.bones[b].parent;
        if parent < 0 || self.move_translates || self.pelvis(rig) == Some(b) {
            return Some((b, true));
        }
        let (p, pp): (Vec3, Vec3) = (world[b].translation.into(), world[parent as usize].translation.into());
        Some(if (p - pp).length() > 1e-3 { (parent as usize, false) } else { (b, true) })
    }

    /// Pins for an edit of `edited` (bone, position only) starting from `pose`, unless the
    /// current drag already pinned the limbs for it: `None` then (see [`Self::current_pins`]).
    fn fresh_pins(&self, rig: &Rig, pose: &[(Vec3, Quat)], edited: Option<(usize, bool)>) -> Option<(usize, u32, Vec<anim::LimbPin>)> {
        let key = edited.map(|e| e.0).unwrap_or(usize::MAX);
        let frame = self.current_frame();
        if self.pins.as_ref().is_some_and(|(k, f, _)| *k == key && *f == frame) {
            return None;
        }
        let pins = match edited {
            Some((e, position_only)) if self.easy_rig && self.ik_pin => anim::pin_limbs(rig, pose, &self.chains, e, position_only),
            _ => Vec::new(),
        };
        Some((key, frame, pins))
    }

    /// The limbs to hold in place: `fresh` ones, else the current drag's.
    fn current_pins<'a>(&'a self, fresh: &'a Option<(usize, u32, Vec<anim::LimbPin>)>) -> &'a [anim::LimbPin] {
        fresh.as_ref().or(self.pins.as_ref()).map(|p| p.2.as_slice()).unwrap_or_default()
    }

    /// Screen layout of the gizmo for the selected bone in pose `world`.
    fn gizmo(&self, world: &[Affine3A], vp: glam::Mat4, rect: egui::Rect) -> Option<Gizmo> {
        if !self.show_bones {
            return None;
        }
        let p: Vec3 = world.get(self.sel_bone?)?.translation.into();
        let c = render::project(vp, rect, p)?;
        let depth = (self.display_rot * p - self.camera.eye).dot(self.camera.forward());
        if depth <= self.camera.near * 2.0 {
            return None;
        }
        let upp = self.camera.units_per_pixel(depth, rect.height());
        let inv = self.display_rot.inverse();
        let axis = |a: Vec3, fallback: egui::Vec2| -> (egui::Vec2, f32) {
            let len = upp * GZ_LEN;
            match render::project(vp, rect, p + inv * a * len) {
                Some(q) if (q - c).length() > 8.0 => ((q - c).normalized(), (q - c).length() / len),
                _ => (fallback, 1.0 / upp),
            }
        };
        let (h, h_ppu) = axis(self.camera.right(), egui::vec2(1.0, 0.0));
        let (v, v_ppu) = axis(Vec3::Z, egui::vec2(0.0, -1.0));
        Some(Gizmo { c, h, v, h_ppu, v_ppu, upp })
    }

    /// Apply one frame of dragging handle `h` by `d` screen pixels to the selected bone.
    fn apply_gizmo(&mut self, h: Handle, d: egui::Vec2, pos: Option<egui::Pos2>, rect: egui::Rect, vp: glam::Mat4) {
        let Some(b) = self.sel_bone else { return };
        let (new_pose, fresh) = {
            let (Some(rig), Some(doc)) = (&self.rig, &self.doc) else { return };
            let mut pose = doc.sample(self.current_frame() as f32, &rig.bind);
            let world = rig.world(&pose);
            // easy rig: the limbs this edit would carry along stay where they were when the
            // drag started
            let fresh = self.fresh_pins(rig, &pose, self.edited_bone(rig, &world, b, h));
            let Some(g) = self.gizmo(&world, vp, rect).or_else(|| {
                // gizmo hidden (bones off): free moves still work
                let p: Vec3 = world.get(b)?.translation.into();
                let depth = (self.display_rot * p - self.camera.eye).dot(self.camera.forward());
                Some(Gizmo { c: egui::Pos2::ZERO, h: egui::vec2(1.0, 0.0), v: egui::vec2(0.0, -1.0), h_ppu: 1.0, v_ppu: 1.0, upp: self.camera.units_per_pixel(depth, rect.height()) })
            }) else {
                return;
            };
            // camera directions in rig space
            let inv = self.display_rot.inverse();
            let right = inv * self.camera.right();
            let up = inv * self.camera.up();
            let vertical = inv * Vec3::Z;
            let toward_camera = inv * -self.camera.forward();
            match h {
                Handle::Free => self.move_bone(rig, &mut pose, &world, b, (right * d.x - up * d.y) * g.upp),
                Handle::MoveH => self.move_bone(rig, &mut pose, &world, b, right * (d.dot(g.h) / g.h_ppu)),
                Handle::MoveV => self.move_bone(rig, &mut pose, &world, b, vertical * (d.dot(g.v) / g.v_ppu)),
                Handle::RotH => rotate_bone(rig, &mut pose, &world, b, Quat::from_axis_angle(vertical, d.x / GZ_RING)),
                Handle::RotV => rotate_bone(rig, &mut pose, &world, b, Quat::from_axis_angle(right, d.y / GZ_RING)),
                Handle::Twist => {
                    let Some(p) = pos else { return };
                    let mut da = (p - g.c).angle() - ((p - d) - g.c).angle();
                    if da > std::f32::consts::PI {
                        da -= std::f32::consts::TAU;
                    } else if da < -std::f32::consts::PI {
                        da += std::f32::consts::TAU;
                    }
                    // screen y points down: a clockwise drag is a positive screen angle
                    rotate_bone(rig, &mut pose, &world, b, Quat::from_axis_angle(toward_camera, -da));
                }
            }
            anim::restore_limbs(rig, &mut pose, self.current_pins(&fresh));
            (pose, fresh)
        };
        if let Some(p) = fresh {
            self.pins = Some(p);
        }
        self.begin_edit();
        if let Some(p) = self.edit_pose() {
            *p = new_pose;
        }
    }

    /// Move bone `b` by `delta` (rig space): an IK hand/foot drags its limb, the root and the
    /// easy rig's pelvis translate, any other bone swings around its parent's joint (or
    /// translates when "Move stretches bones" is on).
    fn move_bone(&self, rig: &Rig, pose: &mut [(Vec3, Quat)], world: &[Affine3A], b: usize, delta: Vec3) {
        if delta == Vec3::ZERO {
            return;
        }
        let p: Vec3 = world[b].translation.into();
        if let Some(chain) = self.ik_chain_for(b) {
            anim::solve_ik(rig, pose, &chain, p + delta);
            return;
        }
        if let Some(chain) = self.ik_chain_with_joint(b) {
            // elbow / knee: swing it around the shoulder-hand (hip-foot) line, hand/foot stays
            anim::swing_limb(rig, pose, &chain, p + delta);
            return;
        }
        let parent = rig.bones[b].parent;
        if parent < 0 {
            pose[b].0 += delta;
            return;
        }
        let pw = world[parent as usize];
        if !self.move_translates && self.pelvis(rig) != Some(b) {
            let pp: Vec3 = pw.translation.into();
            let (v0, v1) = (p - pp, p + delta - pp);
            if v0.length() > 1e-3 && v1.length() > 1e-3 {
                rotate_bone(rig, pose, world, parent as usize, Quat::from_rotation_arc(v0.normalize(), v1.normalize()));
                return;
            }
        }
        pose[b].0 = pw.inverse().transform_point3(p + delta);
    }
    fn modals(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        let center = egui::Align2::CENTER_CENTER;
        self.modal = match modal {
            Modal::None => Modal::None,
            Modal::SaveAs(mut name) => {
                let mut keep = true;
                let mut save = false;
                egui::Window::new("Save animation as").collapsible(false).resizable(false).anchor(center, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
                    ui.label("Name (saved into the session's animations folder):");
                    let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(280.0));
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        save = true;
                    }
                    ui.horizontal(|ui| {
                        save |= ui.button("Save").clicked();
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
                if save && !name.trim().is_empty() {
                    self.save(sh, Some(name.trim().to_string()));
                    Modal::None
                } else if keep {
                    Modal::SaveAs(name)
                } else {
                    Modal::None
                }
            }
            Modal::OpenList(files) => {
                let mut keep = true;
                let mut chosen: Option<PathBuf> = None;
                egui::Window::new("Open animation").collapsible(false).default_size([420.0, 360.0]).anchor(center, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
                    if files.is_empty() {
                        ui.label("No saved animations in this session yet.");
                    }
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for f in &files {
                            if ui.button(f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()).clicked() {
                                chosen = Some(f.clone());
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Browse...").clicked() {
                            chosen = rfd::FileDialog::new().add_filter("Golden Stunstick animation", &["txt"]).pick_file();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
                if let Some(p) = chosen {
                    self.run_or_confirm(PendingAction::OpenAnim(p), sh);
                    std::mem::replace(&mut self.modal, Modal::None)
                } else if keep {
                    Modal::OpenList(files)
                } else {
                    Modal::None
                }
            }
            Modal::QcMissing { mut doc, path } => {
                let mut keep = true;
                let mut pick = false;
                egui::Window::new("QC not found").collapsible(false).resizable(false).anchor(center, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
                    ui.label(format!("The QC this animation was made with no longer exists:\n{}", doc.qc_path.display()));
                    ui.label("Choose where the QC is now.");
                    ui.horizontal(|ui| {
                        pick = ui.button("Choose QC...").clicked();
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
                if pick {
                    match rfd::FileDialog::new().add_filter("QC", &["qc"]).pick_file() {
                        Some(q) => {
                            doc.qc_path = q;
                            self.finish_open(doc, path, sh);
                            std::mem::replace(&mut self.modal, Modal::None)
                        }
                        None => Modal::QcMissing { doc, path },
                    }
                } else if keep {
                    Modal::QcMissing { doc, path }
                } else {
                    Modal::None
                }
            }
            Modal::RigMismatch { doc, diffs, path } => {
                let mut choice = None;
                egui::Window::new("Skeleton mismatch").collapsible(false).anchor(center, egui::vec2(0.0, 0.0)).default_size([480.0, 320.0]).show(ctx, |ui| {
                    ui.colored_label(Color32::from_rgb(240, 200, 90), "The bones / rig of this model do not match the animation:");
                    egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                        for d in &diffs {
                            ui.label(format!("- {d}"));
                        }
                    });
                    ui.label("Continue opens the animation anyway, matching bones by name (unmatched bones use the model's bind pose).");
                    ui.horizontal(|ui| {
                        if ui.button("Continue").clicked() {
                            choice = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            choice = Some(false);
                        }
                    });
                });
                match choice {
                    Some(true) => {
                        self.apply_doc(doc, path);
                        Modal::None
                    }
                    Some(false) => Modal::None,
                    None => Modal::RigMismatch { doc, diffs, path },
                }
            }
            Modal::ImportMismatch { smd, m, path } => {
                let mut choice = None;
                egui::Window::new("SMD bones don't match the QC").collapsible(false).anchor(center, egui::vec2(0.0, 0.0)).default_size([560.0, 340.0]).show(ctx, |ui| {
                    ui.colored_label(Color32::from_rgb(240, 200, 90), format!("The skeleton in {} is not the same as this QC's:", path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for d in &m.diffs {
                            ui.label(format!("- {d}"));
                        }
                    });
                    ui.label(RichText::new("Continue imports it anyway, matching bones by name as described above.").weak());
                    ui.horizontal(|ui| {
                        if ui.button("Continue").clicked() {
                            choice = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            choice = Some(false);
                        }
                    });
                });
                match choice {
                    Some(true) => {
                        self.finish_import(&smd, &m, &path);
                        Modal::None
                    }
                    Some(false) => Modal::None,
                    None => Modal::ImportMismatch { smd, m, path },
                }
            }
            Modal::ConfirmDiscard(action) => {
                let mut choice = None;
                egui::Window::new("Unsaved changes").collapsible(false).resizable(false).anchor(center, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
                    ui.label("The current animation has unsaved changes.");
                    ui.horizontal(|ui| {
                        if ui.button("Save first").clicked() {
                            choice = Some(0);
                        }
                        if ui.button("Discard").clicked() {
                            choice = Some(1);
                        }
                        if ui.button("Cancel").clicked() {
                            choice = Some(2);
                        }
                    });
                });
                match choice {
                    Some(0) => {
                        self.save(sh, None);
                        self.run_action(*action, sh);
                        std::mem::replace(&mut self.modal, Modal::None)
                    }
                    Some(1) => {
                        self.dirty = false;
                        self.run_action(*action, sh);
                        std::mem::replace(&mut self.modal, Modal::None)
                    }
                    Some(_) => Modal::None,
                    None => Modal::ConfirmDiscard(action),
                }
            }
        };
    }
}

/// Turn bone `b` by world rotation `q` (rig space) about its own joint.
fn rotate_bone(rig: &Rig, pose: &mut [(Vec3, Quat)], world: &[Affine3A], b: usize, q: Quat) {
    let parent = rig.bones[b].parent;
    let parent_rot = if parent >= 0 { world[parent as usize].to_scale_rotation_translation().1.normalize() } else { Quat::IDENTITY };
    let world_rot = world[b].to_scale_rotation_translation().1.normalize();
    pose[b].1 = (parent_rot.inverse() * (q * world_rot)).normalize();
}

/// The joint whose screen position is nearest `pos` (within 14 px), if any.
fn pick_joint(world: &[Affine3A], vp: glam::Mat4, rect: egui::Rect, pos: egui::Pos2) -> Option<usize> {
    let mut best = (14.0f32, None);
    for (i, w) in world.iter().enumerate() {
        if let Some(sp) = render::project(vp, rect, w.translation.into()) {
            let d = sp.distance(pos);
            if d < best.0 {
                best = (d, Some(i));
            }
        }
    }
    best.1
}
