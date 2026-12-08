//! Suggested fixes for what a map decompile's accuracy report finds.
//!
//! A decompiled map is checked against the BSP it came from ([`mapverify::self_check`]) and,
//! with a vbsp.exe, compiled again and compared with the original ([`mapverify::compare`]).
//! [`find`] turns failed checks into fixes it knows how to make: decompiling again with
//! options that keep more of the BSP, taking a VMF of the same map as the reference, or
//! compiling with another vbsp.exe build. [`MapFixJob`] keeps what is needed to do that
//! later, when the user approves a fix, and to verify again.

use crate::formats::bsp::Bsp;
use crate::gamefs::GameFs;
use crate::mapdecompile::{self, DetailGrouping, MapDecompileOptions, MapInput, MapReport, MapSource};
use crate::mapverify::{self, Recompiled};
use crate::verify::Check;
use std::path::{Path, PathBuf};

/// Parts of the map a decompile can leave out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Props,
    Overlays,
    Cubemaps,
    Displacements,
}

impl Content {
    pub fn label(self) -> &'static str {
        match self {
            Content::Props => "static props",
            Content::Overlays => "overlays",
            Content::Cubemaps => "cubemaps",
            Content::Displacements => "displacements",
        }
    }

    fn enabled(self, o: &MapDecompileOptions) -> bool {
        match self {
            Content::Props => o.props,
            Content::Overlays => o.overlays,
            Content::Cubemaps => o.cubemaps,
            Content::Displacements => o.displacements,
        }
    }

    fn enable(self, o: &mut MapDecompileOptions) {
        match self {
            Content::Props => o.props = true,
            Content::Overlays => o.overlays = true,
            Content::Cubemaps => o.cubemaps = true,
            Content::Displacements => o.displacements = true,
        }
    }
}

/// What a fix does.
#[derive(Clone, Debug, PartialEq)]
pub enum MapFixKind {
    /// Decompile again writing these parts of the map (the option was off).
    EnableContent(Vec<Content>),
    /// Decompile again turning cubemap-patched materials back into the mapper's materials.
    RestoreMaterials,
    /// Decompile again keeping the Hammer ids the BSP holds.
    KeepIds,
    /// Decompile again grouping func_detail brushes by their side ids and contact.
    BestGuessDetail,
    /// Decompile again with plane points written in full (no rounding to whole units).
    ExactPlanes,
    /// Decompile again taking what the BSP cannot hold from this VMF of the same map.
    UseReference(PathBuf),
    /// Decompile again without the reference VMF (it could not be used).
    DropReference,
    /// Compile with another vbsp.exe build that writes the original's BSP version.
    OtherVbsp { version: i32 },
}

/// A [`MapFixKind`] without its data, to remember which kinds of fix were declined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapFixTag {
    EnableContent,
    RestoreMaterials,
    KeepIds,
    BestGuessDetail,
    ExactPlanes,
    UseReference,
    DropReference,
    OtherVbsp,
}

impl MapFixKind {
    pub fn tag(&self) -> MapFixTag {
        match self {
            MapFixKind::EnableContent(_) => MapFixTag::EnableContent,
            MapFixKind::RestoreMaterials => MapFixTag::RestoreMaterials,
            MapFixKind::KeepIds => MapFixTag::KeepIds,
            MapFixKind::BestGuessDetail => MapFixTag::BestGuessDetail,
            MapFixKind::ExactPlanes => MapFixTag::ExactPlanes,
            MapFixKind::UseReference(_) => MapFixTag::UseReference,
            MapFixKind::DropReference => MapFixTag::DropReference,
            MapFixKind::OtherVbsp { .. } => MapFixTag::OtherVbsp,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MapFix {
    /// the accuracy report line it repairs
    pub category: String,
    pub title: String,
    /// what is wrong and what the fix changes
    pub detail: String,
    pub kind: MapFixKind,
}

fn failed<'a>(checks: &'a [Check], category: &str) -> Option<&'a Check> {
    checks.iter().find(|c| !c.ok && c.category == category)
}

/// One decompiled map: what is needed to verify it again and to apply fixes to it.
#[derive(Clone, Debug)]
pub struct MapFixJob {
    /// the name its accuracy report is listed under
    pub name: String,
    pub source: MapSource,
    pub out: PathBuf,
    pub opts: MapDecompileOptions,
    pub vbsp: Option<PathBuf>,
    pub report: MapReport,
    /// the session's gameinfo.txt (to find other vbsp.exe builds)
    pub gameinfo: Option<PathBuf>,
    /// fixes applied so far
    pub applied: Vec<MapFix>,
    /// kinds of fix the user declined for this map
    pub declined: Vec<MapFixTag>,
    /// suggestions waiting for the user's decision
    pub pending: Vec<MapFix>,
}

impl MapFixJob {
    fn hints(&self) -> Vec<PathBuf> {
        self.vbsp.iter().chain(self.gameinfo.iter()).cloned().collect()
    }

    /// Not applied, declined or already waiting.
    pub fn is_new(&self, f: &MapFix) -> bool {
        !self.applied.iter().any(|a| a.kind == f.kind) && !self.declined.contains(&f.kind.tag()) && !self.pending.iter().any(|p| p.kind.tag() == f.kind.tag())
    }
}

/// Fixes for what the checks of a map decompile (`checks`: self-check and, when it ran, the
/// recompile comparison) found. `recompiled`: the recompile's result.
pub fn find(orig: &Bsp, checks: &[Check], recompiled: Option<&Result<Recompiled, String>>, job: &MapFixJob, input: &MapInput, fs: Option<&GameFs>) -> Vec<MapFix> {
    let mut out = Vec::new();
    let o = &job.opts;
    let r = &job.report;

    // ---- parts of the map that were left out
    let mut off: Vec<Content> = Vec::new();
    if !o.props && failed(checks, "Static props").is_some() {
        off.push(Content::Props);
    }
    if !o.overlays && failed(checks, "Overlays").is_some() {
        off.push(Content::Overlays);
    }
    if !o.cubemaps && failed(checks, "Cubemaps").is_some() {
        off.push(Content::Cubemaps);
    }
    if !o.displacements && failed(checks, "Displacements").is_some() {
        off.push(Content::Displacements);
    }
    off.retain(|c| !c.enabled(o));
    if !off.is_empty() {
        let names: Vec<&str> = off.iter().map(|c| c.label()).collect();
        out.push(MapFix {
            category: "Contents".into(),
            title: format!("Write the map's {}", names.join(", ")),
            detail: format!("The decompile left the {} out (option off), so the VMF is missing what the BSP has. Decompiling again with them turned on puts them back.", names.join(", ")),
            kind: MapFixKind::EnableContent(off),
        });
    }

    // ---- cubemap-patched materials
    if !o.restore_materials && r.stats.patched_left > 0 {
        out.push(MapFix {
            category: "Materials".into(),
            title: "Restore the mapper's materials".into(),
            detail: format!(
                "{} sides use materials vbsp made for cubemaps (maps/{}/..._x_y_z), which Hammer cannot pick. Decompiling again with \"Restore cubemap-patched materials\" on turns them back into the material the mapper used, read from the patch files in the BSP.",
                r.stats.patched_left, r.map_name
            ),
            kind: MapFixKind::RestoreMaterials,
        });
    }

    // ---- Hammer ids
    if !o.keep_ids && (failed(checks, "Hammer ids").is_some() || r.stats.entity_ids_kept == 0) && orig.entities.iter().any(|e| e.get("hammerid").is_some()) {
        out.push(MapFix {
            category: "Hammer ids".into(),
            title: "Keep the map's Hammer ids".into(),
            detail: "The BSP keeps the Hammer id of every entity and brush side (overlays and cubemaps point at sides by id). Decompiling again with \"Keep Hammer ids\" on writes those ids, so the recompiled map has the same hammerids and side lists.".into(),
            kind: MapFixKind::KeepIds,
        });
    }

    // ---- plane points that could not be written exactly
    if o.snap && r.stats.sides_inexact > 0 {
        out.push(MapFix {
            category: "Brush planes".into(),
            title: "Write plane points in full precision".into(),
            detail: format!(
                "{} brush sides could not be written so that vbsp gets their exact plane back. Decompiling again without rounding plane points to whole units or 3 decimals tries other points for them.",
                r.stats.sides_inexact
            ),
            kind: MapFixKind::ExactPlanes,
        });
    }

    // ---- what only a VMF of the map holds
    match (&r.reference, &r.reference_error) {
        (None, Some(e)) => out.push(MapFix {
            category: "Reference VMF".into(),
            title: "Decompile without the reference VMF".into(),
            detail: format!("The reference VMF could not be used ({e}). Decompiling again without it gives the decompiler's own visgroups and func_detail grouping."),
            kind: MapFixKind::DropReference,
        }),
        (None, None) => {
            let found = mapdecompile_reference(o, input, fs);
            if let Some(p) = found {
                out.push(MapFix {
                    category: "func_detail".into(),
                    title: format!("Use {} as the reference VMF", p.display()),
                    detail: "A BSP keeps no visgroups, Hammer groups or func_detail entities, and only the surface type of hidden sides. This VMF of the same map has them: decompiling again with it as the reference puts them back for every brush and entity it still matches (the BSP's planes, materials and keys stay as they are).".into(),
                    kind: MapFixKind::UseReference(p),
                });
            } else if o.detail != DetailGrouping::Connected {
                out.push(MapFix {
                    category: "func_detail".into(),
                    title: "Group func_detail brushes by side ids and contact".into(),
                    detail: format!(
                        "func_detail brushes are now grouped \"{}\". Without a VMF of the map, the closest to the original entities is grouping brushes Hammer numbered one after another and that touch each other.",
                        o.detail.label().to_lowercase()
                    ),
                    kind: MapFixKind::BestGuessDetail,
                });
            }
        }
        _ => {}
    }

    // ---- vbsp that writes another BSP version (or failed)
    if let Some(res) = recompiled {
        let wrong = match res {
            Ok(rc) => rc.bsp.version != orig.version,
            Err(_) => true,
        };
        if wrong {
            let others = mapverify::vbsp_candidates(&job.hints(), orig.version, l4d2(orig)).into_iter().filter(|c| job.vbsp.as_deref().is_none_or(|cur| !crate::fixes::same_path(c, cur))).count();
            if others > 0 {
                out.push(MapFix {
                    category: if res.is_ok() { "BSP version".into() } else { "Recompile".into() },
                    title: format!("Compile with a vbsp.exe that writes BSP version {}", orig.version),
                    detail: format!(
                        "{} {others} other vbsp.exe build(s) were found on this computer; each is tried until one compiles the VMF to BSP version {}. It is then used for this verification.",
                        match res {
                            Ok(rc) => format!("This vbsp.exe wrote BSP version {}, the original is version {}.", rc.bsp.version, orig.version),
                            Err(e) => format!("This vbsp.exe could not compile the VMF ({e})."),
                        },
                        orig.version
                    ),
                    kind: MapFixKind::OtherVbsp { version: orig.version },
                });
            }
        }
    }
    out
}

fn l4d2(b: &Bsp) -> bool {
    b.l4d2
}

/// A VMF of the map in the places mappers keep them, and in the VMF search folders.
fn mapdecompile_reference(o: &MapDecompileOptions, input: &MapInput, fs: Option<&GameFs>) -> Option<PathBuf> {
    if o.reference.is_some() {
        return None;
    }
    crate::mapref::find_reference(input.path.as_deref(), &input.name, fs.map(|f| f.game_dir.as_path())).or_else(|| crate::mapref::search_reference(&input.name, &o.vmf_dirs).into_iter().next())
}

/// Self-check plus (with a vbsp.exe and a mounted game) the recompile comparison of a job's
/// output; with `find_fixes`, also the fixes that are new for this job.
pub fn verify(job: &MapFixJob, input: &MapInput, fs: Option<&GameFs>, find_fixes: bool, log: &mut dyn FnMut(String)) -> (Vec<Check>, Vec<MapFix>) {
    let mut checks = Vec::new();
    let orig = match Bsp::parse(&input.data) {
        Ok(b) => b,
        Err(e) => {
            checks.push(Check { category: "BSP".into(), ok: false, detail: e.to_string() });
            return (checks, Vec::new());
        }
    };
    checks.extend(mapverify::self_check(&orig, &job.report));
    let mut recompiled = None;
    if let Some(vbsp) = &job.vbsp {
        log("Verifying: compiling the decompiled VMF with vbsp (no vvis / vrad)...".into());
        let work = job.out.join("_gs_mapverify");
        let res = mapverify::recompile(&job.report.vmf_path, &input.name, &orig, vbsp, fs, &work, log);
        let _ = std::fs::remove_dir_all(&work);
        match &res {
            Ok(rc) => {
                log(format!("Recompiled in {:.1}s", rc.seconds));
                checks.push(Check {
                    category: "Recompile".into(),
                    ok: !rc.leaked,
                    detail: if rc.leaked { format!("vbsp compiled the VMF in {:.1}s, but the map leaked (the original was sealed)", rc.seconds) } else { format!("vbsp compiled the VMF in {:.1}s without a leak", rc.seconds) },
                });
                let sides = mapverify::VmfSides::read(&job.report);
                checks.extend(mapverify::compare(&orig, &rc.bsp, sides.as_ref(), &rc.lines));
            }
            Err(e) => checks.push(Check { category: "Recompile".into(), ok: false, detail: e.clone() }),
        }
        recompiled = Some(res);
    }
    let fixes = if find_fixes { find(&orig, &checks, recompiled.as_ref(), job, input, fs).into_iter().filter(|f| job.is_new(f)).collect() } else { Vec::new() };
    if !job.applied.is_empty() {
        checks.push(Check { category: "Fixes applied".into(), ok: true, detail: job.applied.iter().map(|f| f.title.clone()).collect::<Vec<_>>().join("; ") });
    }
    (checks, fixes)
}

/// Apply `fixes` to a job (decompiling again when one of them changes an option) and record
/// the ones that worked as applied. Progress goes to `log`.
pub fn apply(job: &mut MapFixJob, input: &MapInput, fs: Option<&GameFs>, fixes: Vec<MapFix>, log: &mut dyn FnMut(String)) {
    let mut redecompile = false;
    for fix in fixes {
        log(format!("Fix: {}", fix.title));
        match &fix.kind {
            MapFixKind::EnableContent(list) => {
                for c in list {
                    c.enable(&mut job.opts);
                }
                redecompile = true;
            }
            MapFixKind::RestoreMaterials => {
                job.opts.restore_materials = true;
                redecompile = true;
            }
            MapFixKind::KeepIds => {
                job.opts.keep_ids = true;
                redecompile = true;
            }
            MapFixKind::BestGuessDetail => {
                job.opts.detail = DetailGrouping::Connected;
                redecompile = true;
            }
            MapFixKind::ExactPlanes => {
                job.opts.snap = false;
                redecompile = true;
            }
            MapFixKind::UseReference(p) => {
                job.opts.reference = Some(p.clone());
                redecompile = true;
            }
            MapFixKind::DropReference => {
                job.opts.reference = None;
                job.opts.auto_reference = false;
                redecompile = true;
            }
            MapFixKind::OtherVbsp { version } => match find_vbsp(job, input, fs, *version, log) {
                Ok(p) => {
                    log(format!("  {} writes BSP version {version}: using it", p.display()));
                    job.vbsp = Some(p);
                }
                Err(e) => {
                    log(format!("  WARNING: {e}"));
                    job.declined.push(MapFixTag::OtherVbsp);
                    continue;
                }
            },
        }
        job.applied.push(fix);
    }
    if redecompile {
        log("  decompiling again with the fixed options...".into());
        match mapdecompile::decompile_map(input, &job.out, &job.opts, fs, &mut |_| {}) {
            Ok(r) => job.report = r,
            Err(e) => log(format!("  ERROR: decompiling again failed: {e}")),
        }
    }
}

/// Try the other vbsp.exe builds on this computer until one compiles the VMF to `version`.
fn find_vbsp(job: &MapFixJob, input: &MapInput, fs: Option<&GameFs>, version: i32, log: &mut dyn FnMut(String)) -> Result<PathBuf, String> {
    let orig = Bsp::parse(&input.data).map_err(|e| e.to_string())?;
    let current = job.vbsp.clone();
    let candidates: Vec<PathBuf> = mapverify::vbsp_candidates(&job.hints(), version, l4d2(&orig)).into_iter().filter(|c| current.as_deref().is_none_or(|cur| !crate::fixes::same_path(c, cur))).collect();
    let work = job.out.join("_gs_mapverify");
    for c in candidates {
        // a build known to write another version is not worth a compile
        if mapverify::vbsp_writes(&c).is_some_and(|v| v != version) {
            continue;
        }
        log(format!("  trying {}...", c.display()));
        let r = mapverify::recompile(&job.report.vmf_path, &input.name, &orig, &c, fs, &work, &mut |_| {});
        let _ = std::fs::remove_dir_all(&work);
        match r {
            Ok(rc) if rc.bsp.version == version => return Ok(c),
            Ok(rc) => log(format!("  it writes BSP version {}", rc.bsp.version)),
            Err(e) => log(format!("  it failed: {e}")),
        }
    }
    Err(format!("no other vbsp.exe on this computer compiles this VMF to BSP version {version}"))
}

/// Apply fixes the user approved, then verify again; new fixes are returned for the user to
/// decide.
pub fn apply_approved(job: &mut MapFixJob, input: &MapInput, fs: Option<&GameFs>, approved: Vec<MapFix>, log: &mut dyn FnMut(String)) -> (Vec<Check>, Vec<MapFix>) {
    apply(job, input, fs, approved, log);
    verify(job, input, fs, true, log)
}

/// "Automatically fix differences" without asking: verify, apply every new fix, verify again
/// (a few rounds, in case a fix uncovers another difference). Returns the final checks.
pub fn auto_fix(job: &mut MapFixJob, input: &MapInput, fs: Option<&GameFs>, log: &mut dyn FnMut(String)) -> Vec<Check> {
    let (mut checks, mut fixes) = verify(job, input, fs, true, log);
    for _ in 0..3 {
        if fixes.is_empty() {
            break;
        }
        apply(job, input, fs, fixes, log);
        (checks, fixes) = verify(job, input, fs, true, log);
    }
    checks
}

/// The folder a decompiled map is written to by default: next to the BSP for a file on disk,
/// in `fallback` for one read from the mounted game.
pub fn default_out(source: &MapSource, fallback: &Path) -> PathBuf {
    match source {
        MapSource::Disk(p) => p.parent().map(Path::to_path_buf).unwrap_or_else(|| fallback.to_path_buf()),
        MapSource::Game(_) => fallback.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(opts: MapDecompileOptions) -> MapFixJob {
        MapFixJob {
            name: "m".into(),
            source: MapSource::Disk(PathBuf::from("m.bsp")),
            out: PathBuf::from("."),
            opts: opts.clone(),
            vbsp: None,
            report: MapReport { opts, ..Default::default() },
            gameinfo: None,
            applied: Vec::new(),
            declined: Vec::new(),
            pending: Vec::new(),
        }
    }

    #[test]
    fn suggests_turning_content_back_on() {
        let orig = Bsp::default();
        let input = MapInput { name: "m".into(), data: Vec::new(), path: None };
        let opts = MapDecompileOptions { props: false, overlays: false, detail: DetailGrouping::PerBrush, ..Default::default() };
        let j = job(opts);
        let checks = vec![Check { category: "Static props".into(), ok: false, detail: String::new() }, Check { category: "Overlays".into(), ok: true, detail: String::new() }];
        let fixes = find(&orig, &checks, None, &j, &input, None);
        assert!(fixes.iter().any(|f| f.kind == MapFixKind::EnableContent(vec![Content::Props])));
        assert!(fixes.iter().any(|f| f.kind == MapFixKind::BestGuessDetail));
        // declined kinds are not suggested again
        let mut j2 = j.clone();
        j2.declined.push(MapFixTag::EnableContent);
        assert!(!j2.is_new(&fixes[0]));
    }
}
