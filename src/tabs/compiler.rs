//! Compiler & Decompiler tab (a Crowbar-style front end for studiomdl plus
//! Golden Stunstick's own verified decompiler).

use crate::app::Shared;
use crate::compile::{self, CompileJob, CompileMsg};
use crate::decompile::{self, DecompileOptions};
use crate::fixes::{self, Fix, FixJob, Source};
use crate::formats::qc::{self, Issue, Severity};
use crate::verify::Check;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum Page {
    #[default]
    Compile,
    Decompile,
}

/// Where compiled models go.
#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum OutMode {
    /// `<game>/models/<$modelname>` (studiomdl's own behaviour)
    #[default]
    GameModels,
    /// `<qc folder>/<subfolder>`
    NextToQc,
    /// a folder of your choice
    Custom,
}

#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum DecompSource {
    #[default]
    DiskFile,
    DiskFolder,
    Game,
}

enum DecompMsg {
    Log(String),
    /// a model's accuracy report (replaces an earlier one of the same model)
    Checks(String, Vec<Check>),
    /// a model whose verification suggested fixes ("Ask before making fixes")
    FixJob(Box<FixJob>),
    /// approved fixes were applied: the model's updated state and the fixes found afterwards
    FixesApplied(Box<FixJob>, Vec<Fix>),
    /// a fix switched to another studiomdl.exe: use it for the session too
    UseStudiomdl(PathBuf),
    Done { files: usize },
}

/// Right-hand panel of the Decompile page.
#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum DecompPanel {
    #[default]
    Report,
    Fixes,
}

pub struct CompilerTab {
    page: Page,
    // compile
    qc_path: String,
    batch_folder: bool,
    recursive: bool,
    opt_verbose: bool,
    opt_nox360: bool,
    opt_fastbuild: bool,
    opt_definebones: bool,
    opt_printbones: bool,
    opt_dumpmaterials: bool,
    lint_first: bool,
    extra_args: String,
    copy_to: String,
    out_mode: OutMode,
    out_custom: String,
    out_sub: String,
    out_keep_tree: bool,
    last_out_dir: Option<PathBuf>,
    log: Vec<String>,
    issues: Vec<Issue>,
    show_fixes: bool,
    running: Option<Receiver<CompileMsg>>,
    queue: Vec<PathBuf>,
    current_qc: Option<PathBuf>,
    current_lines: Vec<String>,
    last_error_log: Option<PathBuf>,
    summary: Vec<(PathBuf, bool)>,
    // decompile
    d_source: DecompSource,
    d_input: String,
    d_game_filter: String,
    d_game_model: Option<String>,
    d_out: String,
    d_opts: DecompileOptions,
    d_verify: bool,
    /// repair the differences the verification finds
    d_autofix: bool,
    /// ...but list them under "Suggested fixes" for approval first
    d_ask_fixes: bool,
    d_log: Vec<String>,
    d_checks: Vec<(String, Vec<Check>)>,
    d_running: Option<Receiver<DecompMsg>>,
    d_last_out: Option<PathBuf>,
    /// models with fixes waiting for approval (or approved and queued)
    d_fix_jobs: Vec<FixJob>,
    /// approved fixes not applied yet: (model name, fix)
    d_fix_queue: Vec<(String, Fix)>,
    /// worker applying approved fixes and verifying again
    d_fix_running: Option<Receiver<DecompMsg>>,
    d_panel: DecompPanel,
    model_list: Option<Vec<String>>,
    cli: Option<CliDecompile>,
}

/// `--decompile <models/...mdl>` from the command line (see [`CompilerTab::cli_decompile`]).
struct CliDecompile {
    model: String,
    /// `--decompile-out <folder>` (default: the session's `decompiled` folder)
    out: Option<PathBuf>,
    approve: bool,
    shot: Option<PathBuf>,
    started: bool,
    approved: bool,
    idle_frames: u32,
    requested: bool,
}

impl Default for CompilerTab {
    fn default() -> Self {
        CompilerTab {
            page: Page::Compile,
            qc_path: String::new(),
            batch_folder: false,
            recursive: true,
            opt_verbose: true,
            opt_nox360: true,
            opt_fastbuild: false,
            opt_definebones: false,
            opt_printbones: false,
            opt_dumpmaterials: false,
            lint_first: true,
            extra_args: String::new(),
            copy_to: String::new(),
            out_mode: OutMode::GameModels,
            out_custom: String::new(),
            out_sub: "compiled".into(),
            out_keep_tree: false,
            last_out_dir: None,
            log: Vec::new(),
            issues: Vec::new(),
            show_fixes: false,
            running: None,
            queue: Vec::new(),
            current_qc: None,
            current_lines: Vec::new(),
            last_error_log: None,
            summary: Vec::new(),
            d_source: DecompSource::DiskFile,
            d_input: String::new(),
            d_game_filter: String::new(),
            d_game_model: None,
            d_out: String::new(),
            d_opts: DecompileOptions::default(),
            d_verify: true,
            d_autofix: false,
            d_ask_fixes: false,
            d_log: Vec::new(),
            d_checks: Vec::new(),
            d_running: None,
            d_last_out: None,
            d_fix_jobs: Vec::new(),
            d_fix_queue: Vec::new(),
            d_fix_running: None,
            d_panel: DecompPanel::Report,
            model_list: None,
            cli: None,
        }
    }
}

/// Private game folder studiomdl compiles into when the output is not the game's own
/// models folder (removed when the compile run ends).
fn staging_game_dir() -> PathBuf {
    std::env::temp_dir().join(format!("golden_stunstick_compile_{}", std::process::id()))
}

pub fn open_folder(p: &Path) {
    let _ = std::process::Command::new("explorer").arg(p).spawn();
}

fn sev_color(s: Severity) -> Color32 {
    match s {
        Severity::Error => Color32::from_rgb(255, 110, 110),
        Severity::Warning => Color32::from_rgb(240, 200, 90),
        Severity::Info => Color32::from_rgb(150, 190, 255),
    }
}

/// A green circle (a pill for 2+ digits) with a count in it.
pub(crate) fn count_badge(ui: &mut egui::Ui, n: usize) -> egui::Response {
    let ink = Color32::from_rgb(12, 36, 12);
    let galley = ui.painter().layout_no_wrap(n.to_string(), egui::FontId::proportional(11.5), ink);
    let size = egui::vec2((galley.size().x + 9.0).max(18.0), 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(rect, 9.0, Color32::from_rgb(96, 205, 96));
    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, ink);
    resp
}

pub(crate) fn log_line_color(l: &str) -> Option<Color32> {
    let u = l.to_ascii_uppercase();
    if u.contains("ERROR") {
        Some(Color32::from_rgb(255, 110, 110))
    } else if u.contains("WARNING") {
        Some(Color32::from_rgb(240, 200, 90))
    } else if u.starts_with("COMPLETED") || u.contains("[OK]") {
        Some(Color32::from_rgb(130, 220, 130))
    } else {
        None
    }
}

fn find_qcs(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    items.sort();
    for p in items {
        if p.is_dir() {
            if recursive {
                find_qcs(&p, recursive, out);
            }
        } else if p.extension().map(|e| e.eq_ignore_ascii_case("qc")).unwrap_or(false) {
            out.push(p);
        }
    }
}

impl CompilerTab {
    /// Command line: decompile a model of the mounted game (into the session's `decompiled`
    /// folder) with `--autofix` / `--ask-fixes`; `--approve-fixes` approves every suggested fix;
    /// `--screenshot <png>` saves the window once everything is done, then closes the app.
    pub fn cli_decompile(&mut self, model: String, out: Option<PathBuf>, autofix: bool, ask: bool, approve: bool, shot: Option<PathBuf>) {
        self.page = Page::Decompile;
        self.d_source = DecompSource::Game;
        self.d_autofix = autofix;
        self.d_ask_fixes = autofix && ask;
        self.cli = Some(CliDecompile { model, out, approve, shot, started: false, approved: false, idle_frames: 0, requested: false });
    }

    fn cli_tick(&mut self, ui: &egui::Ui, sh: &mut Shared) {
        let Some(c) = &mut self.cli else { return };
        ui.ctx().request_repaint();
        if !c.started {
            if let (Some(_), Some(s)) = (&sh.fs, &sh.session) {
                c.started = true;
                self.d_game_model = Some(c.model.clone());
                self.d_out = c.out.clone().unwrap_or_else(|| s.dir.join("decompiled").join(c.model.trim_end_matches(".mdl"))).display().to_string();
                self.d_game_filter = Path::new(&c.model).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                self.start_decompile(sh);
            }
            return;
        }
        let Some(c) = &mut self.cli else { return };
        if self.d_running.is_some() || self.d_fix_running.is_some() || !self.d_fix_queue.is_empty() {
            c.idle_frames = 0;
            return;
        }
        if c.approve && !c.approved {
            c.approved = true;
            for job in &mut self.d_fix_jobs {
                for fix in job.pending.drain(..) {
                    self.d_fix_queue.push((job.name.clone(), fix));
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

    pub fn ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        self.poll(sh, ui.ctx());
        self.cli_tick(ui, sh);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.page, Page::Compile, RichText::new("Compile").strong());
            ui.selectable_value(&mut self.page, Page::Decompile, RichText::new("Decompile").strong());
        });
        ui.separator();
        match self.page {
            Page::Compile => self.compile_ui(ui, sh),
            Page::Decompile => self.decompile_ui(ui, sh),
        }
    }

    fn poll(&mut self, sh: &mut Shared, ctx: &egui::Context) {
        // compile messages
        let mut finished: Option<bool> = None;
        if let Some(rx) = &self.running {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
            while let Ok(m) = rx.try_recv() {
                match m {
                    CompileMsg::Line(l) => {
                        self.current_lines.push(l.clone());
                        self.log.push(l);
                    }
                    CompileMsg::Finished { success, exit_code } => {
                        self.log.push(format!("--- studiomdl finished ({}) ---", if success { "success".to_string() } else { format!("FAILED, exit code {}", exit_code.map(|c| c.to_string()).unwrap_or("?".into())) }));
                        finished = Some(success);
                    }
                }
            }
        }
        if let Some(success) = finished {
            self.running = None;
            let qc_path = self.current_qc.clone().unwrap_or_default();
            let mut issues = compile::analyze_output(&self.current_lines, &qc_path);
            if !success {
                if issues.iter().all(|i| i.severity != Severity::Error) {
                    issues.insert(0, Issue { severity: Severity::Error, file: qc_path.clone(), line: 0, message: "studiomdl stopped without a recognizable error message".into(), suggestion: "Read the end of the log; enable -verbose for more detail.".into() });
                }
                if let Some(s) = &sh.session {
                    let job = self.job_for(&qc_path, sh);
                    match compile::write_error_log(&s.logs_dir(), &job, &self.current_lines, &issues) {
                        Ok(p) => {
                            self.log.push(format!("Error report written to {}", p.display()));
                            self.last_error_log = Some(p);
                        }
                        Err(e) => self.log.push(format!("Could not write the error report: {e}")),
                    }
                }
                sh.error(format!("Compile failed: {}", qc_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
            } else {
                self.copy_outputs(&qc_path, sh);
            }
            self.issues.extend(issues);
            self.summary.push((qc_path, success));
            self.start_next(sh);
        }

        // decompile messages
        let mut msgs = Vec::new();
        for rx in [&self.d_running, &self.d_fix_running].into_iter().flatten() {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            self.handle_decomp_msg(m, sh);
        }
        // approved fixes: one model at a time
        if self.d_fix_running.is_none() && self.d_running.is_none() && !self.d_fix_queue.is_empty() {
            self.start_fix_worker(sh);
        }
    }

    fn handle_decomp_msg(&mut self, m: DecompMsg, sh: &mut Shared) {
        match m {
            DecompMsg::Log(l) => self.d_log.push(l),
            DecompMsg::Checks(name, c) => match self.d_checks.iter_mut().find(|(n, _)| *n == name) {
                Some(slot) => slot.1 = c,
                None => self.d_checks.push((name, c)),
            },
            DecompMsg::FixJob(job) => {
                self.d_fix_jobs.retain(|j| j.name != job.name);
                self.d_fix_jobs.push(*job);
            }
            DecompMsg::FixesApplied(done, found) => {
                self.d_fix_running = None;
                let name = done.name.clone();
                let still_queued = self.d_fix_queue.iter().any(|(n, _)| *n == name);
                match self.d_fix_jobs.iter_mut().find(|j| j.name == done.name) {
                    // decisions made while the worker ran are kept
                    Some(job) => {
                        job.opts = done.opts.clone();
                        job.report = done.report.clone();
                        job.studiomdl = done.studiomdl.clone();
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
                        self.d_fix_jobs.push(job);
                    }
                }
                let n = self.d_fix_jobs.iter().find(|j| j.name == name).map(|j| j.pending.len()).unwrap_or(0);
                if n > 0 {
                    self.d_log.push(format!("{n} more suggested fix(es) for {name}: see Suggested fixes"));
                }
                if n == 0 && !still_queued {
                    self.d_fix_jobs.retain(|j| j.name != name);
                }
                sh.notify(format!("Fixes applied to {name}"));
            }
            DecompMsg::UseStudiomdl(p) => {
                if let Some(s) = &mut sh.session {
                    if s.studiomdl.as_deref().is_none_or(|cur| !cur.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy())) {
                        s.set_studiomdl(p.clone());
                        match s.save() {
                            Ok(()) => sh.notify(format!("This session now uses {}", p.display())),
                            Err(e) => sh.error(format!("Could not save the session settings: {e}")),
                        }
                    }
                }
            }
            DecompMsg::Done { files } => {
                self.d_running = None;
                self.d_log.push(format!("=== finished: {files} model(s) processed ==="));
                let pending: usize = self.d_fix_jobs.iter().map(|j| j.pending.len()).sum();
                if pending > 0 {
                    self.d_panel = DecompPanel::Fixes;
                    sh.notify(format!("Decompile finished: {pending} suggested fix(es) to approve or deny"));
                } else {
                    sh.notify("Decompile finished");
                }
            }
        }
    }

    /// Apply the approved fixes of the first queued model in the background, then verify again.
    fn start_fix_worker(&mut self, sh: &Shared) {
        let Some(name) = self.d_fix_queue.first().map(|(n, _)| n.clone()) else { return };
        let approved: Vec<Fix> = self.d_fix_queue.iter().filter(|(n, _)| *n == name).map(|(_, f)| f.clone()).collect();
        self.d_fix_queue.retain(|(n, _)| *n != name);
        let Some(mut job) = self.d_fix_jobs.iter().find(|j| j.name == name).cloned() else { return };
        let fs = sh.fs.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.d_fix_running = Some(rx);
        self.d_log.push(format!("=== applying {} fix(es) to {name} ===", approved.len()));
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let mut log = move |s: String| {
                let _ = tx2.send(DecompMsg::Log(s));
            };
            let before = job.studiomdl.clone();
            let found = match job.source.load(fs.as_deref()) {
                Ok(input) => {
                    let (checks, found) = fixes::apply_approved(&mut job, &input, fs.as_deref(), approved, &mut log);
                    let _ = tx.send(DecompMsg::Checks(job.name.clone(), checks));
                    found
                }
                Err(e) => {
                    log(format!("ERROR: {e}"));
                    Vec::new()
                }
            };
            if job.studiomdl != before {
                if let Some(p) = &job.studiomdl {
                    let _ = tx.send(DecompMsg::UseStudiomdl(p.clone()));
                }
            }
            let _ = tx.send(DecompMsg::FixesApplied(Box::new(job), found));
        });
    }

    fn job_for(&self, qc: &Path, sh: &Shared) -> CompileJob {
        let mut extra = Vec::new();
        if self.opt_verbose {
            extra.push("-verbose".into());
        }
        if self.opt_nox360 {
            extra.push("-nox360".into());
        }
        if self.opt_fastbuild {
            extra.push("-fastbuild".into());
        }
        if self.opt_definebones {
            extra.push("-definebones".into());
        }
        if self.opt_printbones {
            extra.push("-printbones".into());
        }
        if self.opt_dumpmaterials {
            extra.push("-dumpmaterials".into());
        }
        extra.extend(self.extra_args.split_whitespace().map(|s| s.to_string()));
        let s = sh.session.as_ref();
        CompileJob {
            studiomdl: s.and_then(|s| s.studiomdl.clone()).unwrap_or_default(),
            game_dir: if self.out_mode == OutMode::GameModels { s.map(|s| s.game_dir()).unwrap_or_default() } else { staging_game_dir() },
            qc: qc.to_path_buf(),
            extra_args: extra,
        }
    }

    /// The folder a QC's compiled files end up in (None for the game's models folder).
    fn output_root(&self, qc: &Path) -> Option<PathBuf> {
        match self.out_mode {
            OutMode::GameModels => None,
            OutMode::NextToQc => Some(qc.parent().unwrap_or(Path::new(".")).join(self.out_sub.trim())),
            OutMode::Custom => Some(PathBuf::from(self.out_custom.trim().trim_matches('"'))),
        }
    }

    fn copy_outputs(&mut self, qc_path: &Path, sh: &Shared) {
        let Ok(q) = qc::Qc::load(qc_path) else { return };
        let Some(name) = q.model_name() else { return };
        let Some(s) = &sh.session else { return };
        let rel = name.replace('\\', "/");
        let rel = rel.strip_prefix("models/").unwrap_or(&rel).to_string();
        let rel_dir = Path::new(&rel).parent().unwrap_or(Path::new("")).to_path_buf();
        const EXTS: [&str; 8] = [".mdl", ".vvd", ".dx90.vtx", ".dx80.vtx", ".sw.vtx", ".phy", ".ani", ".vtx"];
        let files_of = |stem: &Path| -> Vec<PathBuf> { EXTS.iter().map(|e| PathBuf::from(format!("{}{e}", stem.display()))).filter(|p| p.is_file()).collect() };
        let stem = match self.output_root(qc_path) {
            None => {
                let out = s.game_dir().join("models").join(&rel);
                self.log.push(format!("Output: {}", out.display()));
                self.last_out_dir = out.parent().map(|p| p.to_path_buf());
                out.with_extension("")
            }
            Some(root) => {
                // studiomdl wrote into the staging game; move the files to the chosen folder
                let staged = staging_game_dir().join("models").join(&rel).with_extension("");
                let dest = if self.out_keep_tree { root.join(&rel_dir) } else { root };
                if let Err(e) = std::fs::create_dir_all(&dest) {
                    self.log.push(format!("ERROR: could not create {}: {e}", dest.display()));
                    return;
                }
                let staged_files = files_of(&staged);
                if staged_files.is_empty() {
                    self.log.push(format!("ERROR: studiomdl reported success but no files were found in {}", staged.parent().unwrap_or(Path::new("")).display()));
                    return;
                }
                for src in staged_files {
                    let d = dest.join(src.file_name().unwrap_or_default());
                    let r = std::fs::rename(&src, &d).or_else(|_| std::fs::copy(&src, &d).and_then(|_| std::fs::remove_file(&src)));
                    match r {
                        Ok(_) => self.log.push(format!("Output: {}", d.display())),
                        Err(e) => self.log.push(format!("ERROR writing {}: {e}", d.display())),
                    }
                }
                self.last_out_dir = Some(dest.clone());
                dest.join(Path::new(&rel).file_stem().unwrap_or_default())
            }
        };
        if self.copy_to.trim().is_empty() {
            return;
        }
        let dest = PathBuf::from(self.copy_to.trim()).join(&rel_dir);
        let _ = std::fs::create_dir_all(&dest);
        for src in files_of(&stem) {
            let d = dest.join(src.file_name().unwrap_or_default());
            match std::fs::copy(&src, &d) {
                Ok(_) => self.log.push(format!("Copied {}", d.display())),
                Err(e) => self.log.push(format!("ERROR copying {}: {e}", src.display())),
            }
        }
    }

    fn start_compile(&mut self, sh: &mut Shared) {
        self.issues.clear();
        self.summary.clear();
        self.log.clear();
        self.last_error_log = None;
        let path = PathBuf::from(self.qc_path.trim().trim_matches('"'));
        let mut qcs = Vec::new();
        if self.batch_folder {
            find_qcs(&path, self.recursive, &mut qcs);
            if qcs.is_empty() {
                sh.error("No .qc files found in that folder");
                return;
            }
        } else {
            if !path.is_file() {
                sh.error("QC file not found");
                return;
            }
            qcs.push(path);
        }
        let Some(s) = &sh.session else { return };
        match &s.studiomdl {
            Some(p) if p.is_file() => {}
            _ => {
                sh.error("This session has no valid studiomdl.exe. Right-click the studiomdl.exe path at the top of the window to set one.");
                return;
            }
        }
        match self.out_mode {
            OutMode::GameModels => {}
            OutMode::Custom if self.out_custom.trim().is_empty() => {
                sh.error("Choose an output folder (or pick another output option)");
                return;
            }
            OutMode::NextToQc if self.out_sub.trim().is_empty() || self.out_sub.contains(['/', '\\', ':']) => {
                sh.error("Type a sub-folder name for 'Folder next to each QC' (a plain name, e.g. compiled)");
                return;
            }
            _ => {
                // studiomdl always writes to <game>/models, so compile into a private staging
                // game (searching the session's game content) and move the files afterwards
                let dir = staging_game_dir();
                let _ = std::fs::remove_dir_all(&dir);
                if let Err(e) = compile::make_temp_game(&dir, sh.fs.as_deref()) {
                    sh.error(format!("Could not create the staging folder {}: {e}", dir.display()));
                    return;
                }
            }
        }
        self.last_out_dir = None;
        self.queue = qcs;
        self.queue.reverse();
        self.start_next(sh);
    }

    fn start_next(&mut self, sh: &mut Shared) {
        let Some(qc) = self.queue.pop() else {
            self.current_qc = None;
            if self.out_mode != OutMode::GameModels {
                let _ = std::fs::remove_dir_all(staging_game_dir());
            }
            return;
        };
        self.current_lines.clear();
        self.log.push(format!("=== Compiling {} ===", qc.display()));
        if self.lint_first {
            match qc::Qc::load(&qc) {
                Ok(q) => {
                    let lint = qc::lint(&q);
                    let errors = lint.iter().filter(|i| i.severity == Severity::Error).count();
                    for i in &lint {
                        self.log.push(format!("[pre-check] {}: {}{}", if i.severity == Severity::Error { "ERROR" } else { "WARNING" }, i.message, if i.line > 0 { format!(" (line {})", i.line) } else { String::new() }));
                    }
                    self.issues.extend(lint.iter().cloned());
                    if errors > 0 {
                        self.log.push(format!("Pre-check found {errors} error(s); studiomdl was not started. Fix them or untick 'Check QC before compiling'."));
                        let job = self.job_for(&qc, sh);
                        if let Some(s) = &sh.session {
                            if let Ok(p) = compile::write_error_log(&s.logs_dir(), &job, &self.log, &lint) {
                                self.log.push(format!("Error report written to {}", p.display()));
                                self.last_error_log = Some(p);
                            }
                        }
                        self.summary.push((qc, false));
                        return self.start_next(sh);
                    }
                }
                Err(e) => self.log.push(format!("[pre-check] ERROR: {e}")),
            }
        }
        let job = self.job_for(&qc, sh);
        self.current_qc = Some(qc);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || compile::run(&job, &tx));
        self.running = Some(rx);
    }

    fn compile_ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        let busy = self.running.is_some();
        egui::Grid::new("compile_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label(if self.batch_folder { "QC folder" } else { "QC file" });
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.qc_path).desired_width(520.0));
                if ui.button("Browse...").clicked() {
                    let pick = if self.batch_folder { rfd::FileDialog::new().pick_folder() } else { rfd::FileDialog::new().add_filter("QC", &["qc"]).pick_file() };
                    if let Some(p) = pick {
                        self.qc_path = p.display().to_string();
                    }
                }
                ui.checkbox(&mut self.batch_folder, "Compile every QC in a folder");
                if self.batch_folder {
                    ui.checkbox(&mut self.recursive, "include sub-folders");
                }
            });
            ui.end_row();
            ui.label("Game folder");
            ui.label(sh.session.as_ref().map(|s| s.game_dir().display().to_string()).unwrap_or_default());
            ui.end_row();
            ui.label("Output");
            ui.add_enabled_ui(!busy, |ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.out_mode, OutMode::GameModels, "Game's models folder");
                        ui.radio_value(&mut self.out_mode, OutMode::NextToQc, "Folder next to each QC");
                        ui.radio_value(&mut self.out_mode, OutMode::Custom, "Custom folder");
                    });
                    match self.out_mode {
                        OutMode::GameModels => {
                            let g = sh.session.as_ref().map(|s| s.game_dir().join("models").display().to_string()).unwrap_or_default();
                            ui.label(RichText::new(format!("{g}\\<$modelname>")).small().weak());
                        }
                        OutMode::NextToQc => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("<QC folder>\\").weak());
                                ui.add(egui::TextEdit::singleline(&mut self.out_sub).desired_width(160.0));
                            });
                        }
                        OutMode::Custom => {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.out_custom).hint_text("output folder").desired_width(520.0));
                                if ui.button("Browse...").clicked() {
                                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                        self.out_custom = p.display().to_string();
                                    }
                                }
                            });
                        }
                    }
                    if self.out_mode != OutMode::GameModels {
                        ui.checkbox(&mut self.out_keep_tree, "Keep the $modelname sub-folders (e.g. player\\john\\)")
                            .on_hover_text("studiomdl compiles into a private staging folder; the finished files are moved here, so the game's models folder is not touched");
                    }
                });
            });
            ui.end_row();
            ui.label("studiomdl.exe");
            ui.label(sh.session.as_ref().and_then(|s| s.studiomdl.as_ref()).map(|p| p.display().to_string()).unwrap_or_else(|| "(not set in this session)".into()));
            ui.end_row();
            ui.label("Options");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.lint_first, "Check QC before compiling");
                ui.checkbox(&mut self.opt_verbose, "-verbose");
                ui.checkbox(&mut self.opt_nox360, "-nox360");
                ui.checkbox(&mut self.opt_fastbuild, "-fastbuild");
                ui.checkbox(&mut self.opt_definebones, "-definebones");
                ui.checkbox(&mut self.opt_printbones, "-printbones");
                ui.checkbox(&mut self.opt_dumpmaterials, "-dumpmaterials");
            });
            ui.end_row();
            ui.label("Extra arguments");
            ui.add(egui::TextEdit::singleline(&mut self.extra_args).desired_width(520.0));
            ui.end_row();
            ui.label("Also copy output to");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.copy_to).hint_text("optional folder").desired_width(520.0));
                if ui.button("Browse...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.copy_to = p.display().to_string();
                    }
                }
            });
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(RichText::new("Compile").strong()).min_size(egui::vec2(110.0, 28.0))).clicked() {
                self.start_compile(sh);
            }
            if ui.add_enabled(!busy, egui::Button::new("Check QC only")).clicked() {
                self.issues.clear();
                self.log.clear();
                match qc::Qc::load(Path::new(self.qc_path.trim().trim_matches('"'))) {
                    Ok(q) => {
                        self.issues = qc::lint(&q);
                        self.log.push(format!("Checked {} file(s): {} issue(s)", q.files.len(), self.issues.len()));
                    }
                    Err(e) => self.log.push(format!("ERROR: {e}")),
                }
            }
            if busy {
                ui.spinner();
                ui.label(format!("Compiling {}...", self.current_qc.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
            }
            if let Some(p) = &self.last_error_log {
                if ui.link(format!("Open {}", p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())).clicked() {
                    let _ = std::process::Command::new("notepad").arg(p).spawn();
                }
            }
            if let Some(d) = self.last_out_dir.clone() {
                if ui.button("Open output folder").on_hover_text(d.display().to_string()).clicked() {
                    open_folder(&d);
                }
            }
            if let Some(s) = &sh.session {
                if ui.button("Logs folder").clicked() {
                    let _ = std::fs::create_dir_all(s.logs_dir());
                    open_folder(&s.logs_dir());
                }
            }
        });
        if !self.summary.is_empty() && self.summary.len() > 1 {
            let ok = self.summary.iter().filter(|s| s.1).count();
            ui.label(format!("Batch: {ok} succeeded, {} failed", self.summary.len() - ok));
        }
        ui.separator();

        // issues + log side by side
        let avail = ui.available_size();
        ui.horizontal(|ui| {
            let log_w = (avail.x * 0.58).max(300.0);
            ui.vertical(|ui| {
                ui.set_width(log_w);
                ui.set_min_height(avail.y - 8.0);
                ui.label(RichText::new("studiomdl output").strong());
                egui::Frame::new().fill(Color32::from_black_alpha(140)).inner_margin(6.0).show(ui, |ui| {
                    egui::ScrollArea::both().id_salt("compile_log").stick_to_bottom(true).auto_shrink([false, false]).min_scrolled_height(avail.y - 50.0).max_height(avail.y - 40.0).show(ui, |ui| {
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
                ui.horizontal(|ui| {
                    let errs = self.issues.iter().filter(|i| i.severity == Severity::Error).count();
                    let warns = self.issues.iter().filter(|i| i.severity == Severity::Warning).count();
                    ui.label(RichText::new(format!("Issues: {errs} error(s), {warns} warning(s)")).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!self.issues.is_empty(), egui::Button::new("Suggested Fixes")).clicked() {
                            self.show_fixes = true;
                        }
                    });
                });
                egui::ScrollArea::vertical().id_salt("issues").auto_shrink([false, false]).max_height(avail.y - 40.0).show(ui, |ui| {
                    for i in &self.issues {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(sev_color(i.severity), match i.severity {
                                Severity::Error => "ERROR",
                                Severity::Warning => "WARN",
                                Severity::Info => "INFO",
                            });
                            if i.line > 0 {
                                let f = i.file.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                                ui.label(RichText::new(format!("{f}:{}", i.line)).monospace());
                            }
                            ui.label(&i.message);
                        });
                    }
                    if self.issues.is_empty() {
                        ui.label(RichText::new("No issues.").weak());
                    }
                });
            });
        });

        if self.show_fixes {
            let mut open = true;
            egui::Window::new("Suggested Fixes").open(&mut open).default_size([560.0, 420.0]).show(ui.ctx(), |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (n, i) in self.issues.iter().enumerate() {
                        ui.group(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(sev_color(i.severity), format!("{}.", n + 1));
                                ui.label(RichText::new(&i.message).strong());
                            });
                            if i.line > 0 {
                                ui.label(RichText::new(format!("{} line {}", i.file.display(), i.line)).small().weak());
                                if let Some(src) = std::fs::read_to_string(&i.file).ok().and_then(|t| t.lines().nth(i.line - 1).map(|s| s.to_string())) {
                                    ui.label(RichText::new(src.trim()).monospace().color(Color32::from_rgb(200, 200, 160)));
                                }
                            }
                            ui.label(format!("Fix: {}", i.suggestion));
                        });
                    }
                });
            });
            if !open {
                self.show_fixes = false;
            }
        }
    }

    fn decompile_ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) {
        let busy = self.d_running.is_some() || self.d_fix_running.is_some();
        ui.horizontal(|ui| {
            ui.label("Source:");
            ui.selectable_value(&mut self.d_source, DecompSource::DiskFile, "MDL file");
            ui.selectable_value(&mut self.d_source, DecompSource::DiskFolder, "Folder of MDLs");
            ui.selectable_value(&mut self.d_source, DecompSource::Game, "From mounted game");
        });
        egui::Grid::new("decomp_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            match self.d_source {
                DecompSource::DiskFile | DecompSource::DiskFolder => {
                    ui.label(if self.d_source == DecompSource::DiskFile { "MDL file" } else { "Folder" });
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.d_input).desired_width(520.0));
                        if ui.button("Browse...").clicked() {
                            let pick = if self.d_source == DecompSource::DiskFile { rfd::FileDialog::new().add_filter("MDL", &["mdl"]).pick_file() } else { rfd::FileDialog::new().pick_folder() };
                            if let Some(p) = pick {
                                self.d_input = p.display().to_string();
                                if self.d_out.is_empty() {
                                    let base = if p.is_dir() { p.clone() } else { p.parent().map(|x| x.to_path_buf()).unwrap_or_default() };
                                    self.d_out = base.join("decompiled").display().to_string();
                                }
                            }
                        }
                    });
                    ui.end_row();
                }
                DecompSource::Game => {
                    ui.label("Model");
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label("Filter");
                            ui.add(egui::TextEdit::singleline(&mut self.d_game_filter).hint_text("e.g. player/heavy").desired_width(300.0));
                            ui.label(self.d_game_model.clone().unwrap_or_else(|| "(none selected)".into()));
                        });
                        if let Some(fs) = &sh.fs {
                            if self.model_list.is_none() {
                                self.model_list = Some(fs.list_models().into_iter().map(|m| m.path).collect());
                            }
                            let filt = self.d_game_filter.to_ascii_lowercase();
                            let list: Vec<&String> = self.model_list.as_ref().map(|l| l.iter().filter(|p| filt.is_empty() || p.contains(&filt)).collect()).unwrap_or_default();
                            egui::ScrollArea::vertical().id_salt("decomp_models").max_height(140.0).show_rows(ui, 18.0, list.len(), |ui, range| {
                                for p in &list[range] {
                                    if ui.selectable_label(self.d_game_model.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                        self.d_game_model = Some((*p).clone());
                                        if let Some(s) = &sh.session {
                                            self.d_out = s.dir.join("decompiled").join(p.trim_end_matches(".mdl")).display().to_string();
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
            ui.label("Output folder");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.d_out).desired_width(520.0));
                if ui.button("Browse...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.d_out = p.display().to_string();
                    }
                }
            });
            ui.end_row();
            ui.label("Write");
            ui.horizontal_wrapped(|ui| {
                let o = &mut self.d_opts;
                ui.checkbox(&mut o.write_qc, "QC");
                ui.checkbox(&mut o.reference_smd, "Reference SMDs");
                ui.checkbox(&mut o.lod_smd, "LOD SMDs");
                ui.checkbox(&mut o.physics_smd, "Physics SMD");
                ui.checkbox(&mut o.anim_smd, "Animation SMDs");
                ui.checkbox(&mut o.flex_vta, "Flex VTA");
                ui.checkbox(&mut o.procedural_vrd, "Procedural bones VRD");
            });
            ui.end_row();
            ui.label("QC options");
            ui.horizontal_wrapped(|ui| {
                let o = &mut self.d_opts;
                ui.checkbox(&mut o.definebones, "Always write $definebone");
                ui.checkbox(&mut o.group_into_qci, "Group into QCI files");
                ui.checkbox(&mut o.prefix_with_model_name, "Prefix file names with model name");
                ui.checkbox(&mut o.skip_hitboxes_if_auto, "Skip auto-generated hitboxes");
                ui.label("Animations sub-folder");
                ui.add(egui::TextEdit::singleline(&mut o.anims_subfolder).desired_width(80.0));
            });
            ui.end_row();
            ui.label("Accuracy");
            ui.vertical(|ui| {
                ui.checkbox(&mut self.d_verify, "Verify by recompiling with studiomdl and comparing with the original (recommended)");
                ui.label(RichText::new("Every decompile also re-reads its own SMDs and compares them with the MDL frame by frame.").small().weak());
                // each option needs the one above it: turning one off turns off the ones below
                if !self.d_verify {
                    self.d_autofix = false;
                }
                if !self.d_autofix {
                    self.d_ask_fixes = false;
                }
                ui.add_enabled(self.d_verify, egui::Checkbox::new(&mut self.d_autofix, "Automatically fix differences"))
                    .on_hover_text("When the comparison finds a difference Golden Stunstick knows how to repair (half-float rounding of animation data, bones studiomdl removed, skipped hitboxes, a studiomdl.exe that writes the wrong MDL version), the decompiled files are fixed and verified again.")
                    .on_disabled_hover_text("Needs \"Verify by recompiling\": the fixes come from that comparison.");
                ui.indent("ask_fixes", |ui| {
                    ui.add_enabled(self.d_autofix, egui::Checkbox::new(&mut self.d_ask_fixes, "Ask before making fixes"))
                        .on_hover_text("List the fixes under \"Suggested fixes\" next to the accuracy report, to approve or deny each one, instead of applying them right away.")
                        .on_disabled_hover_text("Turn on \"Automatically fix differences\" first.");
                });
            });
            ui.end_row();
        });
        if !self.d_autofix {
            self.d_ask_fixes = false;
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(RichText::new("Decompile").strong()).min_size(egui::vec2(110.0, 28.0))).clicked() {
                self.start_decompile(sh);
            }
            if busy {
                ui.spinner();
                ui.label("Working...");
            }
            if let Some(p) = &self.d_last_out {
                if ui.button("Open output folder").clicked() {
                    open_folder(p);
                }
            }
        });
        ui.separator();
        let avail = ui.available_size();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width((avail.x * 0.5).max(300.0));
                ui.set_min_height(avail.y - 8.0);
                ui.label(RichText::new("Log").strong());
                egui::Frame::new().fill(Color32::from_black_alpha(140)).inner_margin(6.0).show(ui, |ui| {
                    egui::ScrollArea::both().id_salt("decomp_log").stick_to_bottom(true).auto_shrink([false, false]).min_scrolled_height(avail.y - 50.0).max_height(avail.y - 40.0).show(ui, |ui| {
                        for l in &self.d_log {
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
                let pending: usize = self.d_fix_jobs.iter().map(|j| j.pending.len()).sum();
                ui.horizontal(|ui| {
                    if pending == 0 {
                        // nothing to decide: "Suggested fixes" is hidden
                        self.d_panel = DecompPanel::Report;
                        ui.label(RichText::new("Accuracy report").strong());
                    } else {
                        ui.selectable_value(&mut self.d_panel, DecompPanel::Report, RichText::new("Accuracy report").strong());
                        ui.selectable_value(&mut self.d_panel, DecompPanel::Fixes, RichText::new("Suggested fixes").strong());
                        count_badge(ui, pending).on_hover_text(format!("{pending} fix(es) waiting to be approved or denied"));
                    }
                    if self.d_fix_running.is_some() {
                        ui.spinner();
                        ui.label(RichText::new("Applying fixes and verifying again...").weak());
                    }
                });
                if self.d_panel == DecompPanel::Fixes {
                    self.fixes_ui(ui, avail.y - 40.0);
                    return;
                }
                egui::ScrollArea::vertical().id_salt("decomp_checks").auto_shrink([false, false]).max_height(avail.y - 40.0).show(ui, |ui| {
                    if self.d_checks.is_empty() {
                        ui.label(RichText::new("Run a decompile to see the verification results.").weak());
                    }
                    for (name, checks) in &self.d_checks {
                        let all_ok = checks.iter().all(|c| c.ok);
                        let (good, bad) = (Color32::from_rgb(130, 220, 130), Color32::from_rgb(255, 120, 120));
                        egui::CollapsingHeader::new(RichText::new(format!("{name} \u{2013} {}", if all_ok { "all checks pass" } else { "differences found" })).color(if all_ok { good } else { bad }))
                            .default_open(true)
                            .id_salt(name)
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
        egui::ScrollArea::vertical().id_salt("decomp_fixes").auto_shrink([false, false]).max_height(max_h).show(ui, |ui| {
            ui.label(RichText::new("Approved fixes are applied to the decompiled files, which are then recompiled and compared again.").small().weak());
            for (ji, job) in self.d_fix_jobs.iter().enumerate() {
                let queued: Vec<&Fix> = self.d_fix_queue.iter().filter(|(n, _)| *n == job.name).map(|(_, f)| f).collect();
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
                    let job = &mut self.d_fix_jobs[ji];
                    let fix = job.pending.remove(fi);
                    self.d_fix_queue.push((job.name.clone(), fix));
                }
                Decision::Deny(ji, fi) => {
                    let job = &mut self.d_fix_jobs[ji];
                    let fix = job.pending.remove(fi);
                    job.declined.push(fix.kind.tag());
                    self.d_log.push(format!("Denied fix for {}: {}", job.name, fix.title));
                }
                Decision::ApproveAll(ji) => {
                    let job = &mut self.d_fix_jobs[ji];
                    for fix in job.pending.drain(..) {
                        self.d_fix_queue.push((job.name.clone(), fix));
                    }
                }
                Decision::DenyAll(ji) => {
                    let job = &mut self.d_fix_jobs[ji];
                    for fix in job.pending.drain(..) {
                        job.declined.push(fix.kind.tag());
                        self.d_log.push(format!("Denied fix for {}: {}", job.name, fix.title));
                    }
                }
            }
        }
        // models with nothing left to decide or apply
        let queue = &self.d_fix_queue;
        let running = self.d_fix_running.is_some();
        self.d_fix_jobs.retain(|j| !j.pending.is_empty() || queue.iter().any(|(n, _)| *n == j.name) || running);
    }

    fn start_decompile(&mut self, sh: &mut Shared) {
        self.d_log.clear();
        self.d_checks.clear();
        self.d_fix_jobs.clear();
        self.d_fix_queue.clear();
        self.d_panel = DecompPanel::Report;
        let out_root = PathBuf::from(self.d_out.trim().trim_matches('"'));
        if self.d_out.trim().is_empty() {
            sh.error("Choose an output folder");
            return;
        }
        enum Item {
            Disk(PathBuf),
            Game(String),
        }
        let mut items: Vec<Item> = Vec::new();
        match self.d_source {
            DecompSource::DiskFile => {
                let p = PathBuf::from(self.d_input.trim().trim_matches('"'));
                if !p.is_file() {
                    sh.error("MDL file not found");
                    return;
                }
                items.push(Item::Disk(p));
            }
            DecompSource::DiskFolder => {
                let p = PathBuf::from(self.d_input.trim().trim_matches('"'));
                let mut v = Vec::new();
                fn walk(d: &Path, out: &mut Vec<PathBuf>) {
                    if let Ok(rd) = std::fs::read_dir(d) {
                        for e in rd.flatten() {
                            let p = e.path();
                            if p.is_dir() {
                                walk(&p, out);
                            } else if p.extension().map(|x| x.eq_ignore_ascii_case("mdl")).unwrap_or(false) {
                                out.push(p);
                            }
                        }
                    }
                }
                walk(&p, &mut v);
                v.sort();
                if v.is_empty() {
                    sh.error("No .mdl files in that folder");
                    return;
                }
                items.extend(v.into_iter().map(Item::Disk));
            }
            DecompSource::Game => match &self.d_game_model {
                Some(m) => items.push(Item::Game(m.clone())),
                None => {
                    sh.error("Pick a model from the list");
                    return;
                }
            },
        }
        let multi = items.len() > 1;
        let opts = self.d_opts.clone();
        let verify = self.d_verify;
        let (autofix, ask) = (self.d_verify && self.d_autofix, self.d_verify && self.d_autofix && self.d_ask_fixes);
        let studiomdl = sh.session.as_ref().and_then(|s| s.studiomdl.clone()).filter(|p| p.is_file());
        if verify && studiomdl.is_none() {
            self.d_log.push("NOTE: no studiomdl.exe in this session, so the recompile comparison is skipped (the SMD self-check still runs).".into());
        }
        let gameinfo = sh.session.as_ref().map(|s| s.gameinfo.clone());
        let fs = sh.fs.clone();
        let (tx, rx): (Sender<DecompMsg>, Receiver<DecompMsg>) = std::sync::mpsc::channel();
        self.d_running = Some(rx);
        self.d_last_out = Some(out_root.clone());
        std::thread::spawn(move || {
            let mut n = 0;
            for it in items {
                let (source, label) = match it {
                    Item::Disk(p) => (Source::Disk(p.clone()), p.display().to_string()),
                    Item::Game(g) => (Source::Game(g.clone()), g),
                };
                let input = match source.load(fs.as_deref()) {
                    Ok(i) => i,
                    Err(e) => {
                        let _ = tx.send(DecompMsg::Log(format!("ERROR: {label}: {e}")));
                        continue;
                    }
                };
                let out = if multi { out_root.join(&input.stem) } else { out_root.clone() };
                let _ = tx.send(DecompMsg::Log(format!("=== {label} -> {}", out.display())));
                let tx2 = tx.clone();
                let mut log = move |s: String| {
                    let _ = tx2.send(DecompMsg::Log(s));
                };
                match decompile::decompile(&input, &out, &opts, &mut log) {
                    Ok(report) => {
                        let mut job = FixJob {
                            name: input.stem.clone(),
                            source,
                            out: out.clone(),
                            opts: opts.clone(),
                            studiomdl: if verify { studiomdl.clone() } else { None },
                            report,
                            gameinfo: gameinfo.clone(),
                            applied: Vec::new(),
                            declined: Vec::new(),
                            pending: Vec::new(),
                        };
                        let checks = if autofix && !ask {
                            // fix before the output is final, then report the fixed decompile
                            let checks = fixes::auto_fix(&mut job, &input, fs.as_deref(), &mut log);
                            if !job.applied.is_empty() {
                                log(format!("Applied {} fix(es): {}", job.applied.len(), job.applied.iter().map(|f| f.title.clone()).collect::<Vec<_>>().join("; ")));
                            }
                            if job.studiomdl != studiomdl && verify {
                                if let Some(p) = &job.studiomdl {
                                    let _ = tx.send(DecompMsg::UseStudiomdl(p.clone()));
                                }
                            }
                            checks
                        } else {
                            let (checks, found) = fixes::verify(&job, &input, fs.as_deref(), autofix, &mut log);
                            if !found.is_empty() {
                                log(format!("{} suggested fix(es): approve or deny them under Suggested fixes", found.len()));
                                job.pending = found;
                                let _ = tx.send(DecompMsg::FixJob(Box::new(job)));
                            }
                            checks
                        };
                        let _ = tx.send(DecompMsg::Checks(input.stem.clone(), checks));
                    }
                    Err(e) => {
                        let _ = tx.send(DecompMsg::Log(format!("ERROR: {e}")));
                    }
                }
                n += 1;
            }
            let _ = tx.send(DecompMsg::Done { files: n });
        });
    }
}
