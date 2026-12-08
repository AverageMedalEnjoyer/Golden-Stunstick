//! Map Decompiler page of the Compilers & Decompilers tab: Source engine BSP -> Hammer VMF,
//! with the same accuracy report and automatic / approved fixes as the MDL Decompiler.

use crate::app::Shared;
use crate::formats::bsp::Bsp;
use crate::mapdecompile::{self, DetailGrouping, MapDecompileOptions, MapSource};
use crate::mapfixes::{self, MapFix, MapFixJob};
use crate::mapverify;
use crate::tabs::compiler::{count_badge, log_line_color, open_folder};
use crate::verify::Check;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum MapSrc {
    #[default]
    DiskFile,
    DiskFolder,
    Game,
}

enum Msg {
    Log(String),
    /// a map's accuracy report (replaces an earlier one of the same map)
    Checks(String, Vec<Check>),
    /// a map whose verification suggested fixes ("Ask before making fixes")
    FixJob(Box<MapFixJob>),
    /// approved fixes were applied: the map's updated state and the fixes found afterwards
    FixesApplied(Box<MapFixJob>, Vec<MapFix>),
    /// the VMF a decompile wrote (for "Open VMF folder")
    Wrote(PathBuf),
    /// a fix switched to another vbsp.exe: use it for the session too
    UseVbsp(PathBuf),
    Done { maps: usize },
}

#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum Panel {
    #[default]
    Report,
    Fixes,
}

/// `--decompile-map <bsp>` from the command line (see [`MapDecompilerTab::cli_decompile`]).
struct Cli {
    map: Option<String>,
    out: Option<PathBuf>,
    reference: Option<PathBuf>,
    /// `--map-vmf-dir` (repeatable): VMF search folders for this run, on top of the saved ones
    vmf_dirs: Vec<PathBuf>,
    autofix: bool,
    ask: bool,
    approve: bool,
    shot: Option<PathBuf>,
    started: bool,
    approved: bool,
    idle_frames: u32,
    requested: bool,
}

pub struct MapDecompilerTab {
    source: MapSrc,
    input: String,
    game_filter: String,
    game_map: Option<String>,
    out: String,
    opts: MapDecompileOptions,
    /// a VMF of the same map (single map only)
    reference: String,
    verify: bool,
    autofix: bool,
    ask_fixes: bool,
    /// vbsp.exe builds found on this computer
    vbsp_list: Option<Vec<PathBuf>>,
    log: Vec<String>,
    checks: Vec<(String, Vec<Check>)>,
    running: Option<Receiver<Msg>>,
    last_out: Option<PathBuf>,
    last_vmf: Option<PathBuf>,
    fix_jobs: Vec<MapFixJob>,
    fix_queue: Vec<(String, MapFix)>,
    fix_running: Option<Receiver<Msg>>,
    panel: Panel,
    map_list: Option<Vec<String>>,
    /// the session whose saved options are loaded
    settings_for: Option<PathBuf>,
    cli: Option<Cli>,
}

impl Default for MapDecompilerTab {
    fn default() -> Self {
        MapDecompilerTab {
            source: MapSrc::DiskFile,
            input: String::new(),
            game_filter: String::new(),
            game_map: None,
            out: String::new(),
            opts: MapDecompileOptions::default(),
            reference: String::new(),
            verify: true,
            autofix: true,
            ask_fixes: false,
            vbsp_list: None,
            log: Vec::new(),
            checks: Vec::new(),
            running: None,
            last_out: None,
            last_vmf: None,
            fix_jobs: Vec::new(),
            fix_queue: Vec::new(),
            fix_running: None,
            panel: Panel::Report,
            map_list: None,
            settings_for: None,
            cli: None,
        }
    }
}

const SETTINGS_FILE: &str = "map_decompiler.txt";

fn flag(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

impl MapDecompilerTab {
    // ---------------------------------------------------------------------------------
    // Saved options (one file per session)
    // ---------------------------------------------------------------------------------

    fn load_settings(&mut self, dir: &Path) {
        self.settings_for = Some(dir.to_path_buf());
        self.opts.vmf_dirs.clear();
        let Ok(text) = std::fs::read_to_string(dir.join(SETTINGS_FILE)) else { return };
        let o = &mut self.opts;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let b = v == "1";
            match k {
                "detail" => o.detail = DetailGrouping::from_key(v).unwrap_or(o.detail),
                "visgroups" => o.visgroups = b,
                "props" => o.props = b,
                "overlays" => o.overlays = b,
                "cubemaps" => o.cubemaps = b,
                "displacements" => o.displacements = b,
                "restore_materials" => o.restore_materials = b,
                "keep_ids" => o.keep_ids = b,
                "extract_pak" => o.extract_pak = b,
                "snap" => o.snap = b,
                "auto_reference" => o.auto_reference = b,
                "vmf_dir" if !v.is_empty() => o.vmf_dirs.push(PathBuf::from(v)),
                "verify" => self.verify = b,
                "autofix" => self.autofix = b,
                "ask_fixes" => self.ask_fixes = b,
                "out" => self.out = v.to_string(),
                _ => {}
            }
        }
    }

    fn save_settings(&self, sh: &mut Shared) {
        let Some(s) = &sh.session else { return };
        let o = &self.opts;
        let mut text = format!(
            "// Golden Stunstick Map Decompiler options\ndetail = {}\nvisgroups = {}\nprops = {}\noverlays = {}\ncubemaps = {}\ndisplacements = {}\nrestore_materials = {}\nkeep_ids = {}\nextract_pak = {}\nsnap = {}\nauto_reference = {}\nverify = {}\nautofix = {}\nask_fixes = {}\nout = {}\n",
            o.detail.key(),
            flag(o.visgroups),
            flag(o.props),
            flag(o.overlays),
            flag(o.cubemaps),
            flag(o.displacements),
            flag(o.restore_materials),
            flag(o.keep_ids),
            flag(o.extract_pak),
            flag(o.snap),
            flag(o.auto_reference),
            flag(self.verify),
            flag(self.autofix),
            flag(self.ask_fixes),
            self.out.trim()
        );
        for d in &o.vmf_dirs {
            text.push_str(&format!("vmf_dir = {}\n", d.display()));
        }
        if let Err(e) = std::fs::write(s.dir.join(SETTINGS_FILE), text) {
            sh.error(format!("Could not save the Map Decompiler options: {e}"));
        }
    }

    // ---------------------------------------------------------------------------------
    // Command line
    // ---------------------------------------------------------------------------------

    /// Command line: decompile a map (`map`: a .bsp on disk, or `maps/<name>.bsp` in the
    /// mounted game) with `--autofix` / `--ask-fixes`; `--approve-fixes` approves every
    /// suggested fix; `--map-vmf-dir` adds VMF search folders for the run; `--screenshot <png>`
    /// saves the window once everything is done (or, with no map, once the tab is shown),
    /// then closes the app.
    #[allow(clippy::too_many_arguments)]
    pub fn cli_decompile(&mut self, map: Option<String>, out: Option<PathBuf>, reference: Option<PathBuf>, vmf_dirs: Vec<PathBuf>, autofix: bool, ask: bool, approve: bool, shot: Option<PathBuf>) {
        self.cli = Some(Cli { map, out, reference, vmf_dirs, autofix, ask, approve, shot, started: false, approved: false, idle_frames: 0, requested: false });
    }

    pub fn has_cli(&self) -> bool {
        self.cli.is_some()
    }

    fn cli_tick(&mut self, ui: &egui::Ui, sh: &mut Shared) {
        let Some(c) = &mut self.cli else { return };
        ui.ctx().request_repaint();
        if !c.started {
            if let (Some(_), Some(s)) = (&sh.fs, &sh.session) {
                c.started = true;
                for d in &c.vmf_dirs {
                    if !self.opts.vmf_dirs.contains(d) {
                        self.opts.vmf_dirs.push(d.clone());
                    }
                }
                if let Some(m) = c.map.clone() {
                    // the command line's choices win over the saved options
                    self.verify = true;
                    self.autofix = c.autofix;
                    self.ask_fixes = c.autofix && c.ask;
                    let disk = PathBuf::from(&m);
                    if disk.is_file() {
                        self.source = MapSrc::DiskFile;
                        self.input = disk.display().to_string();
                    } else {
                        self.source = MapSrc::Game;
                        let rel = if m.starts_with("maps/") { m.clone() } else { format!("maps/{}", m.trim_end_matches(".bsp")) + ".bsp" };
                        self.game_filter = MapSource::Game(rel.clone()).stem();
                        self.game_map = Some(rel);
                    }
                    self.out = c.out.clone().unwrap_or_else(|| s.dir.join("decompiled_maps")).display().to_string();
                    self.reference = c.reference.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
                    self.start(sh);
                }
            }
            return;
        }
        let Some(c) = &mut self.cli else { return };
        if self.running.is_some() || self.fix_running.is_some() || !self.fix_queue.is_empty() {
            c.idle_frames = 0;
            return;
        }
        if c.approve && !c.approved {
            c.approved = true;
            for job in &mut self.fix_jobs {
                for fix in job.pending.drain(..) {
                    self.fix_queue.push((job.name.clone(), fix));
                }
            }
            return;
        }
        c.idle_frames += 1;
        let Some(path) = c.shot.clone() else { return };
        if c.idle_frames == 20 && !c.requested {
            c.requested = true;
            let ctx = ui.ctx().clone();
            ui.ctx().request_screenshot(move |img| {
                let bytes: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
                if let Err(e) = image::save_buffer(&path, &bytes, img.size[0] as u32, img.size[1] as u32, image::ColorType::Rgba8) {
                    eprintln!("screenshot: {e}");
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            });
        }
    }

    // ---------------------------------------------------------------------------------
    // UI
    // ---------------------------------------------------------------------------------

    pub fn ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        if let Some(s) = &sh.session {
            if self.settings_for.as_deref() != Some(s.dir.as_path()) {
                let dir = s.dir.clone();
                self.load_settings(&dir);
            }
        }
        self.poll(sh, ui.ctx());
        self.cli_tick(ui, sh);
        let busy = self.running.is_some() || self.fix_running.is_some();
        ui.horizontal(|ui| {
            ui.label("Source:");
            ui.selectable_value(&mut self.source, MapSrc::DiskFile, "BSP file");
            ui.selectable_value(&mut self.source, MapSrc::DiskFolder, "Folder of BSPs");
            ui.selectable_value(&mut self.source, MapSrc::Game, "From mounted game");
        });
        egui::Grid::new("mapdecomp_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            self.source_rows(ui, sh);
            ui.label("Output folder");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.out).desired_width(520.0));
                if ui.button("Browse...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.out = p.display().to_string();
                    }
                }
            });
            ui.end_row();
            self.option_rows(ui);
            self.accuracy_rows(ui, sh);
        });
        if !self.autofix {
            self.ask_fixes = false;
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(RichText::new("Decompile").strong()).min_size(egui::vec2(110.0, 28.0))).clicked() {
                self.start(sh);
            }
            if busy {
                ui.spinner();
                ui.label("Working...");
            }
            if let Some(p) = &self.last_out {
                if ui.button("Open output folder").on_hover_text(p.display().to_string()).clicked() {
                    open_folder(p);
                }
            }
            if let Some(v) = &self.last_vmf {
                ui.label(RichText::new(v.display().to_string()).small().weak());
            }
        });
        ui.separator();
        self.results_ui(ui, sh);
    }

    fn source_rows(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        match self.source {
            MapSrc::DiskFile | MapSrc::DiskFolder => {
                ui.label(if self.source == MapSrc::DiskFile { "BSP file" } else { "Folder" });
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.input).desired_width(520.0));
                    if ui.button("Browse...").clicked() {
                        let pick = if self.source == MapSrc::DiskFile { rfd::FileDialog::new().add_filter("BSP", &["bsp"]).pick_file() } else { rfd::FileDialog::new().pick_folder() };
                        if let Some(p) = pick {
                            self.input = p.display().to_string();
                            if self.out.is_empty() {
                                let base = if p.is_dir() { p.clone() } else { p.parent().map(|x| x.to_path_buf()).unwrap_or_default() };
                                self.out = base.join("decompiled").display().to_string();
                            }
                        }
                    }
                });
                ui.end_row();
            }
            MapSrc::Game => {
                ui.label("Map");
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label("Filter");
                        ui.add(egui::TextEdit::singleline(&mut self.game_filter).hint_text("e.g. ctf_").desired_width(300.0));
                        ui.label(self.game_map.clone().unwrap_or_else(|| "(none selected)".into()));
                    });
                    if let Some(fs) = &sh.fs {
                        if self.map_list.is_none() {
                            self.map_list = Some(fs.list_maps());
                        }
                        let filt = self.game_filter.to_ascii_lowercase();
                        let list: Vec<&String> = self.map_list.as_ref().map(|l| l.iter().filter(|p| filt.is_empty() || p.contains(&filt)).collect()).unwrap_or_default();
                        if list.is_empty() {
                            ui.label(RichText::new("No maps/*.bsp in the mounted game matches.").weak());
                        }
                        egui::ScrollArea::vertical().id_salt("mapdecomp_maps").max_height(120.0).show_rows(ui, 18.0, list.len(), |ui, range| {
                            for p in &list[range] {
                                if ui.selectable_label(self.game_map.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                    self.game_map = Some((*p).clone());
                                    if self.out.is_empty() {
                                        if let Some(s) = &sh.session {
                                            self.out = s.dir.join("decompiled_maps").display().to_string();
                                        }
                                    }
                                }
                            }
                        });
                    } else {
                        ui.label("Game content is still mounting...");
                    }
                });
                ui.end_row();
            }
        }
        ui.label("Reference VMF");
        let mut dirs_changed = false;
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let single = self.source != MapSrc::DiskFolder;
                ui.add_enabled(single, egui::TextEdit::singleline(&mut self.reference).hint_text("optional: a VMF of the same map").desired_width(520.0))
                    .on_disabled_hover_text("A reference VMF is for one map; for a folder, each map's own VMF is looked for (below).");
                if ui.add_enabled(single, egui::Button::new("Browse...")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("VMF", &["vmf"]).pick_file() {
                        self.reference = p.display().to_string();
                    }
                }
                if !self.reference.is_empty() && ui.button("Clear").clicked() {
                    self.reference.clear();
                }
            });
            ui.checkbox(&mut self.opts.auto_reference, "Otherwise look for <map>.vmf next to the BSP, in mapsrc / sdk_content folders, in the BSP's pakfile, then in the VMF search folders")
                .on_hover_text("A BSP keeps no visgroups, Hammer groups or func_detail entities, and only the surface type of hidden sides. A VMF of the same map has them: they are carried over for every brush and entity it still matches, while the BSP's planes, materials and keys stay as they are.");
            ui.add_enabled_ui(self.opts.auto_reference, |ui| {
                ui.indent("map_vmf_dirs", |ui| {
                    let mut remove = None;
                    for (i, d) in self.opts.vmf_dirs.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.small_button("Remove").clicked() {
                                remove = Some(i);
                            }
                            ui.label(d.display().to_string());
                            if !d.is_dir() {
                                ui.label(RichText::new("(folder not found)").color(Color32::from_rgb(230, 110, 90)));
                            }
                        });
                    }
                    if let Some(i) = remove {
                        self.opts.vmf_dirs.remove(i);
                        dirs_changed = true;
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Add VMF search folder...").clicked() {
                            if let Some(p) = rfd::FileDialog::new().set_title("Folder where you keep your maps' VMFs").pick_folder() {
                                if !self.opts.vmf_dirs.contains(&p) {
                                    self.opts.vmf_dirs.push(p);
                                    dirs_changed = true;
                                }
                            }
                        }
                        let hint = if self.opts.vmf_dirs.is_empty() { "none yet: add the folder where you keep your maps' VMFs" } else { "searched with every folder under it; the newest <map>.vmf is used" };
                        ui.label(RichText::new(hint).small().weak());
                    });
                });
            });
        });
        ui.end_row();
        // (folders are saved right away, not only when Decompile is pressed)
        if dirs_changed && self.cli.is_none() {
            self.save_settings(sh);
        }
    }

    fn option_rows(&mut self, ui: &mut egui::Ui) {
        let o = &mut self.opts;
        ui.label("Write");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut o.props, "Static props");
            ui.checkbox(&mut o.overlays, "Overlays");
            ui.checkbox(&mut o.cubemaps, "Cubemaps");
            ui.checkbox(&mut o.displacements, "Displacements");
            ui.checkbox(&mut o.extract_pak, "Embedded files (pakfile)").on_hover_text("Write the files packed into the BSP (custom materials, models, sounds...) into a folder next to the VMF.");
        });
        ui.end_row();
        ui.label("func_detail");
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("mapdecomp_detail").selected_text(o.detail.label()).width(280.0).show_ui(ui, |ui| {
                for d in DetailGrouping::ALL {
                    ui.selectable_value(&mut o.detail, d, d.label());
                }
            });
            ui.label(RichText::new("used for brushes a reference VMF does not have").small().weak());
        });
        ui.end_row();
        ui.label("VMF options");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut o.visgroups, "Visgroups by category").on_hover_text("Used when there is no reference VMF: world, detail, displacements, tools, props, lights... each in a visgroup.");
            ui.checkbox(&mut o.restore_materials, "Restore cubemap-patched materials");
            ui.checkbox(&mut o.keep_ids, "Keep Hammer ids");
            ui.checkbox(&mut o.snap, "Whole-unit plane points when exact");
        });
        ui.end_row();
    }

    fn accuracy_rows(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        ui.label("Accuracy");
        ui.vertical(|ui| {
            ui.checkbox(&mut self.verify, "Verify by compiling the VMF with vbsp and comparing with the original BSP (recommended)");
            ui.label(RichText::new("Every decompile also checks its own VMF against the BSP: every side's plane as vbsp will read it, entities, props, overlays, displacements, cubemaps.").small().weak());
            if !self.verify {
                self.autofix = false;
            }
            if !self.autofix {
                self.ask_fixes = false;
            }
            ui.add_enabled(self.verify, egui::Checkbox::new(&mut self.autofix, "Automatically fix differences"))
                .on_hover_text("When the checks find something Golden Stunstick knows how to repair (parts of the map left out, cubemap-patched materials, Hammer ids, a VMF of the map to take func_detail entities and visgroups from, a vbsp.exe that writes another BSP version), the map is decompiled again and verified again.")
                .on_disabled_hover_text("Needs \"Verify by compiling\": the fixes come from that comparison.");
            ui.indent("map_ask_fixes", |ui| {
                ui.add_enabled(self.autofix, egui::Checkbox::new(&mut self.ask_fixes, "Ask before making fixes"))
                    .on_hover_text("List the fixes under \"Suggested fixes\" next to the accuracy report, to approve or deny each one, instead of applying them right away.")
                    .on_disabled_hover_text("Turn on \"Automatically fix differences\" first.");
            });
        });
        ui.end_row();
        ui.label("vbsp.exe");
        ui.horizontal(|ui| {
            if self.vbsp_list.is_none() {
                let hints: Vec<PathBuf> = sh.session.as_ref().map(|s| std::iter::once(s.gameinfo.clone()).chain(s.studiomdl.clone()).chain(s.vbsp.clone()).collect()).unwrap_or_default();
                self.vbsp_list = Some(mapverify::vbsp_candidates(&hints, 20, false));
            }
            let current = sh.session.as_ref().and_then(|s| s.vbsp.clone());
            let text = current.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "Automatic (best match for each map's BSP version)".into());
            let mut pick: Option<Option<PathBuf>> = None;
            ui.add_enabled_ui(self.verify, |ui| {
                egui::ComboBox::from_id_salt("mapdecomp_vbsp").selected_text(text).width(520.0).show_ui(ui, |ui| {
                    if ui.selectable_label(current.is_none(), "Automatic (best match for each map's BSP version)").clicked() {
                        pick = Some(None);
                    }
                    for p in self.vbsp_list.iter().flatten() {
                        let label = format!("{}{}", p.display(), mapverify::vbsp_writes(p).map(|v| format!("  (BSP v{v})")).unwrap_or_default());
                        if ui.selectable_label(current.as_deref() == Some(p.as_path()), label).clicked() {
                            pick = Some(Some(p.clone()));
                        }
                    }
                });
                if ui.button("Browse...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_title("Select vbsp.exe").add_filter("vbsp", &["exe"]).pick_file() {
                        pick = Some(Some(p));
                    }
                }
            });
            if let Some(choice) = pick {
                if let Some(s) = &mut sh.session {
                    s.vbsp = choice;
                    if let Err(e) = s.save() {
                        sh.error(format!("Could not save the session settings: {e}"));
                    }
                }
            }
        });
        ui.end_row();
    }

    fn results_ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        let avail = ui.available_size();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width((avail.x * 0.5).max(300.0));
                ui.set_min_height(avail.y - 8.0);
                ui.label(RichText::new("Log").strong());
                egui::Frame::new().fill(Color32::from_black_alpha(140)).inner_margin(6.0).show(ui, |ui| {
                    egui::ScrollArea::both().id_salt("mapdecomp_log").stick_to_bottom(true).auto_shrink([false, false]).min_scrolled_height(avail.y - 50.0).max_height(avail.y - 40.0).show(ui, |ui| {
                        for l in &self.log {
                            let t = RichText::new(l).monospace().size(12.0);
                            ui.label(match log_line_color(l) {
                                Some(c) => t.color(c),
                                None => t,
                            });
                        }
                    });
                });
            });
            ui.separator();
            ui.vertical(|ui| {
                let pending: usize = self.fix_jobs.iter().map(|j| j.pending.len()).sum();
                ui.horizontal(|ui| {
                    if pending == 0 {
                        self.panel = Panel::Report;
                        ui.label(RichText::new("Accuracy report").strong());
                    } else {
                        ui.selectable_value(&mut self.panel, Panel::Report, RichText::new("Accuracy report").strong());
                        ui.selectable_value(&mut self.panel, Panel::Fixes, RichText::new("Suggested fixes").strong());
                        count_badge(ui, pending).on_hover_text(format!("{pending} fix(es) waiting to be approved or denied"));
                    }
                    if self.fix_running.is_some() {
                        ui.spinner();
                        ui.label(RichText::new("Applying fixes and verifying again...").weak());
                    }
                });
                if self.panel == Panel::Fixes {
                    self.fixes_ui(ui, avail.y - 40.0);
                    return;
                }
                egui::ScrollArea::vertical().id_salt("mapdecomp_checks").auto_shrink([false, false]).max_height(avail.y - 40.0).show(ui, |ui| {
                    if self.checks.is_empty() {
                        ui.label(RichText::new("Run a decompile to see the verification results.").weak());
                    }
                    for (name, checks) in &self.checks {
                        let all_ok = checks.iter().all(|c| c.ok);
                        let bad_n = checks.iter().filter(|c| !c.ok).count();
                        let (good, bad) = (Color32::from_rgb(130, 220, 130), Color32::from_rgb(255, 120, 120));
                        egui::CollapsingHeader::new(RichText::new(format!("{name} \u{2013} {}", if all_ok { "all checks pass".to_string() } else { format!("{bad_n} check(s) differ") })).color(if all_ok { good } else { bad }))
                            .default_open(true)
                            .id_salt(("map", name))
                            .show(ui, |ui| {
                                for c in checks {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.add(sh.dot(if c.ok { good } else { bad }, 10.0)).on_hover_text(if c.ok { "matches" } else { "differs" });
                                        ui.label(RichText::new(&c.category).strong());
                                        ui.label(&c.detail);
                                    });
                                }
                            });
                    }
                });
            });
        });
    }

    /// "Suggested fixes": approve or deny each fix the verification found.
    fn fixes_ui(&mut self, ui: &mut egui::Ui, max_h: f32) {
        enum Decision {
            Approve(usize, usize),
            Deny(usize, usize),
            ApproveAll(usize),
            DenyAll(usize),
        }
        let mut decisions = Vec::new();
        egui::ScrollArea::vertical().id_salt("mapdecomp_fixes").auto_shrink([false, false]).max_height(max_h).show(ui, |ui| {
            ui.label(RichText::new("Approved fixes decompile the map again with the fixed options, then compile and compare it again.").small().weak());
            for (ji, job) in self.fix_jobs.iter().enumerate() {
                let queued: Vec<&MapFix> = self.fix_queue.iter().filter(|(n, _)| *n == job.name).map(|(_, f)| f).collect();
                if job.pending.is_empty() && queued.is_empty() {
                    continue;
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&job.name).strong());
                    if job.pending.len() > 1 {
                        if ui.small_button("Approve all").clicked() {
                            decisions.push(Decision::ApproveAll(ji));
                        }
                        if ui.small_button("Deny all").clicked() {
                            decisions.push(Decision::DenyAll(ji));
                        }
                    }
                });
                for (fi, fix) in job.pending.iter().enumerate() {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(&fix.title).strong().color(Color32::from_rgb(130, 220, 130)));
                            ui.label(RichText::new(format!("({})", fix.category)).weak());
                        });
                        ui.label(&fix.detail);
                        ui.horizontal(|ui| {
                            if ui.button("Approve").clicked() {
                                decisions.push(Decision::Approve(ji, fi));
                            }
                            if ui.button("Deny").clicked() {
                                decisions.push(Decision::Deny(ji, fi));
                            }
                        });
                    });
                }
                for f in queued {
                    ui.label(RichText::new(format!("Approved, waiting to be applied: {}", f.title)).weak());
                }
            }
        });
        for d in decisions.into_iter().rev() {
            match d {
                Decision::Approve(ji, fi) => {
                    let job = &mut self.fix_jobs[ji];
                    let fix = job.pending.remove(fi);
                    self.fix_queue.push((job.name.clone(), fix));
                }
                Decision::Deny(ji, fi) => {
                    let job = &mut self.fix_jobs[ji];
                    let fix = job.pending.remove(fi);
                    job.declined.push(fix.kind.tag());
                    self.log.push(format!("Denied fix for {}: {}", job.name, fix.title));
                }
                Decision::ApproveAll(ji) => {
                    let job = &mut self.fix_jobs[ji];
                    for fix in job.pending.drain(..) {
                        self.fix_queue.push((job.name.clone(), fix));
                    }
                }
                Decision::DenyAll(ji) => {
                    let job = &mut self.fix_jobs[ji];
                    for fix in job.pending.drain(..) {
                        job.declined.push(fix.kind.tag());
                        self.log.push(format!("Denied fix for {}: {}", job.name, fix.title));
                    }
                }
            }
        }
        let queue = &self.fix_queue;
        let running = self.fix_running.is_some();
        self.fix_jobs.retain(|j| !j.pending.is_empty() || queue.iter().any(|(n, _)| *n == j.name) || running);
    }

    // ---------------------------------------------------------------------------------
    // Workers
    // ---------------------------------------------------------------------------------

    fn poll(&mut self, sh: &mut Shared, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        for rx in [&self.running, &self.fix_running].into_iter().flatten() {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            self.handle(m, sh);
        }
        if self.fix_running.is_none() && self.running.is_none() && !self.fix_queue.is_empty() {
            self.start_fix_worker(sh);
        }
    }

    fn handle(&mut self, m: Msg, sh: &mut Shared) {
        match m {
            Msg::Log(l) => self.log.push(l),
            Msg::Checks(name, c) => match self.checks.iter_mut().find(|(n, _)| *n == name) {
                Some(slot) => slot.1 = c,
                None => self.checks.push((name, c)),
            },
            Msg::FixJob(job) => {
                self.fix_jobs.retain(|j| j.name != job.name);
                self.fix_jobs.push(*job);
            }
            Msg::Wrote(p) => self.last_vmf = Some(p),
            Msg::FixesApplied(done, found) => {
                self.fix_running = None;
                let name = done.name.clone();
                let still_queued = self.fix_queue.iter().any(|(n, _)| *n == name);
                self.last_vmf = Some(done.report.vmf_path.clone());
                match self.fix_jobs.iter_mut().find(|j| j.name == done.name) {
                    Some(job) => {
                        job.opts = done.opts.clone();
                        job.report = done.report.clone();
                        job.vbsp = done.vbsp.clone();
                        job.applied = done.applied.clone();
                        for t in &done.declined {
                            if !job.declined.contains(t) {
                                job.declined.push(*t);
                            }
                        }
                        for f in found {
                            if job.is_new(&f) {
                                job.pending.push(f);
                            }
                        }
                    }
                    None => {
                        let mut job = *done;
                        job.pending = found;
                        self.fix_jobs.push(job);
                    }
                }
                let n = self.fix_jobs.iter().find(|j| j.name == name).map(|j| j.pending.len()).unwrap_or(0);
                if n > 0 {
                    self.log.push(format!("{n} more suggested fix(es) for {name}: see Suggested fixes"));
                }
                if n == 0 && !still_queued {
                    self.fix_jobs.retain(|j| j.name != name);
                }
                sh.notify(format!("Fixes applied to {name}"));
            }
            Msg::UseVbsp(p) => {
                if let Some(s) = &mut sh.session {
                    if s.vbsp.as_deref().is_some_and(|cur| !cur.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy())) {
                        s.vbsp = Some(p.clone());
                        match s.save() {
                            Ok(()) => sh.notify(format!("The Map Decompiler now verifies with {}", p.display())),
                            Err(e) => sh.error(format!("Could not save the session settings: {e}")),
                        }
                    }
                }
            }
            Msg::Done { maps } => {
                self.running = None;
                self.log.push(format!("=== finished: {maps} map(s) decompiled ==="));
                let pending: usize = self.fix_jobs.iter().map(|j| j.pending.len()).sum();
                if pending > 0 {
                    self.panel = Panel::Fixes;
                    sh.notify(format!("Map decompile finished: {pending} suggested fix(es) to approve or deny"));
                } else {
                    sh.notify("Map decompile finished");
                }
            }
        }
    }

    fn start_fix_worker(&mut self, sh: &Shared) {
        let Some(name) = self.fix_queue.first().map(|(n, _)| n.clone()) else { return };
        let approved: Vec<MapFix> = self.fix_queue.iter().filter(|(n, _)| *n == name).map(|(_, f)| f.clone()).collect();
        self.fix_queue.retain(|(n, _)| *n != name);
        let Some(mut job) = self.fix_jobs.iter().find(|j| j.name == name).cloned() else { return };
        let fs = sh.fs.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.fix_running = Some(rx);
        self.log.push(format!("=== applying {} fix(es) to {name} ===", approved.len()));
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let mut log = move |s: String| {
                let _ = tx2.send(Msg::Log(s));
            };
            let before = job.vbsp.clone();
            let found = match job.source.load(fs.as_deref()) {
                Ok(input) => {
                    let (checks, found) = mapfixes::apply_approved(&mut job, &input, fs.as_deref(), approved, &mut log);
                    let bad = checks.iter().filter(|c| !c.ok).count();
                    log(if bad == 0 { format!("[ok] {}: every check passes", job.name) } else { format!("{}: {bad} check(s) differ (see Accuracy report)", job.name) });
                    let _ = tx.send(Msg::Checks(job.name.clone(), checks));
                    found
                }
                Err(e) => {
                    log(format!("ERROR: {e}"));
                    Vec::new()
                }
            };
            if job.vbsp != before {
                if let Some(p) = &job.vbsp {
                    let _ = tx.send(Msg::UseVbsp(p.clone()));
                }
            }
            let _ = tx.send(Msg::FixesApplied(Box::new(job), found));
        });
    }

    fn start(&mut self, sh: &mut Shared) {
        self.log.clear();
        self.checks.clear();
        self.fix_jobs.clear();
        self.fix_queue.clear();
        self.panel = Panel::Report;
        if self.out.trim().is_empty() {
            sh.error("Choose an output folder");
            return;
        }
        let out_root = PathBuf::from(self.out.trim().trim_matches('"'));
        let mut items: Vec<MapSource> = Vec::new();
        match self.source {
            MapSrc::DiskFile => {
                let p = PathBuf::from(self.input.trim().trim_matches('"'));
                if !p.is_file() {
                    sh.error("BSP file not found");
                    return;
                }
                items.push(MapSource::Disk(p));
            }
            MapSrc::DiskFolder => {
                let p = PathBuf::from(self.input.trim().trim_matches('"'));
                let mut v: Vec<PathBuf> = std::fs::read_dir(&p).map(|rd| rd.flatten().map(|e| e.path()).filter(|x| x.is_file() && x.extension().is_some_and(|e| e.eq_ignore_ascii_case("bsp"))).collect()).unwrap_or_default();
                v.sort();
                if v.is_empty() {
                    sh.error("No .bsp files in that folder");
                    return;
                }
                items.extend(v.into_iter().map(MapSource::Disk));
            }
            MapSrc::Game => match &self.game_map {
                Some(m) => items.push(MapSource::Game(m.clone())),
                None => {
                    sh.error("Pick a map from the list");
                    return;
                }
            },
        }
        let reference = self.reference.trim().trim_matches('"');
        if !reference.is_empty() && self.source != MapSrc::DiskFolder && !Path::new(reference).is_file() {
            sh.error("The reference VMF was not found");
            return;
        }
        // (a command-line run leaves the saved options alone)
        if self.cli.is_none() {
            self.save_settings(sh);
        }
        let mut opts = self.opts.clone();
        opts.reference = (!reference.is_empty() && self.source != MapSrc::DiskFolder).then(|| PathBuf::from(reference));
        let verify = self.verify;
        let (autofix, ask) = (self.verify && self.autofix, self.verify && self.autofix && self.ask_fixes);
        let session_vbsp = sh.session.as_ref().and_then(|s| s.vbsp.clone()).filter(|p| p.is_file());
        let hints: Vec<PathBuf> = sh.session.as_ref().map(|s| std::iter::once(s.gameinfo.clone()).chain(s.studiomdl.clone()).chain(s.vbsp.clone()).collect()).unwrap_or_default();
        if verify && sh.fs.is_none() {
            self.log.push("NOTE: the game is not mounted yet, so the vbsp comparison is skipped (vbsp needs the game's materials); the VMF self-check still runs.".into());
        }
        let gameinfo = sh.session.as_ref().map(|s| s.gameinfo.clone());
        let fs = sh.fs.clone();
        let (tx, rx): (Sender<Msg>, Receiver<Msg>) = std::sync::mpsc::channel();
        self.running = Some(rx);
        self.last_out = Some(out_root.clone());
        self.last_vmf = None;
        std::thread::spawn(move || {
            let mut n = 0;
            for source in items {
                let label = source.label();
                let input = match source.load(fs.as_deref()) {
                    Ok(i) => i,
                    Err(e) => {
                        let _ = tx.send(Msg::Log(format!("ERROR: {label}: {e}")));
                        continue;
                    }
                };
                let _ = tx.send(Msg::Log(format!("=== {label} -> {}", out_root.display())));
                let tx2 = tx.clone();
                let mut log = move |s: String| {
                    let _ = tx2.send(Msg::Log(s));
                };
                let report = match mapdecompile::decompile_map(&input, &out_root, &opts, fs.as_deref(), &mut log) {
                    Ok(r) => r,
                    Err(e) => {
                        log(format!("ERROR: {e}"));
                        continue;
                    }
                };
                let _ = tx.send(Msg::Wrote(report.vmf_path.clone()));
                // the vbsp.exe to verify with: the session's, or the best match for this BSP
                let vbsp = if verify && fs.is_some() {
                    session_vbsp.clone().or_else(|| {
                        let b = Bsp::parse(&input.data).ok()?;
                        mapverify::vbsp_candidates(&hints, b.version, b.l4d2).into_iter().next()
                    })
                } else {
                    None
                };
                if verify && fs.is_some() && vbsp.is_none() {
                    log("NOTE: no vbsp.exe was found on this computer, so the compile comparison is skipped (pick one under vbsp.exe).".into());
                }
                let mut job = MapFixJob {
                    name: input.name.clone(),
                    source: source.clone(),
                    out: out_root.clone(),
                    opts: opts.clone(),
                    vbsp: vbsp.clone(),
                    report,
                    gameinfo: gameinfo.clone(),
                    applied: Vec::new(),
                    declined: Vec::new(),
                    pending: Vec::new(),
                };
                let checks = if autofix && !ask {
                    let checks = mapfixes::auto_fix(&mut job, &input, fs.as_deref(), &mut log);
                    if !job.applied.is_empty() {
                        log(format!("Applied {} fix(es): {}", job.applied.len(), job.applied.iter().map(|f| f.title.clone()).collect::<Vec<_>>().join("; ")));
                        let _ = tx.send(Msg::Wrote(job.report.vmf_path.clone()));
                    }
                    if job.vbsp != vbsp && session_vbsp.is_some() {
                        if let Some(p) = &job.vbsp {
                            let _ = tx.send(Msg::UseVbsp(p.clone()));
                        }
                    }
                    checks
                } else {
                    let (checks, found) = mapfixes::verify(&job, &input, fs.as_deref(), autofix, &mut log);
                    if !found.is_empty() {
                        log(format!("{} suggested fix(es): approve or deny them under Suggested fixes", found.len()));
                        job.pending = found;
                        let _ = tx.send(Msg::FixJob(Box::new(job)));
                    }
                    checks
                };
                let bad = checks.iter().filter(|c| !c.ok).count();
                log(if bad == 0 { format!("[ok] {}: every check passes", input.name) } else { format!("{}: {bad} check(s) differ (see Accuracy report)", input.name) });
                let _ = tx.send(Msg::Checks(input.name.clone(), checks));
                n += 1;
            }
            let _ = tx.send(Msg::Done { maps: n });
        });
    }
}
