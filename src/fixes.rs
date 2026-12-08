//! Suggested fixes for the differences a decompile verification finds.
//!
//! A decompile is verified by recompiling its QC with studiomdl and comparing the result
//! with the original model ([`crate::verify::roundtrip`]). [`find`] looks at that comparison
//! (or at studiomdl's errors when the recompile fails) for differences it knows how to
//! repair, and [`apply`] repairs them in the decompiled files; the caller then verifies again.
//! [`FixJob`] keeps what is needed to do that later, when the user approves a fix.

use crate::decompile::{self, DecompileInput, DecompileOptions, DecompileReport};
use crate::formats::mdl::{Mdl, STUDIO_DELTA, STUDIO_FRAMEANIM};
use crate::formats::smd::Smd;
use crate::gamefs::GameFs;
use crate::verify::{self, Check, RoundTrip, RoundTripError};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Half floats (studiomdl stores raw animated bone positions as 16-bit floats)
// ---------------------------------------------------------------------------

/// Distance between neighbouring half floats around `v` (in v's binade).
pub fn half_ulp(v: f32) -> f32 {
    let a = v.abs();
    if !a.is_finite() || a > 65504.0 {
        return 32.0;
    }
    if a < 6.103_515_6e-5 {
        // subnormal half floats: fixed spacing 2^-24
        return 5.960_464_5e-8;
    }
    2f32.powi(a.log2().floor() as i32 - 10)
}

/// `v` is exactly representable as a half float.
pub fn is_half(v: f32) -> bool {
    if v == 0.0 {
        return true;
    }
    let a = v.abs();
    a <= 65504.0 && (a as f64 / half_ulp(a) as f64).fract() == 0.0
}

/// The half float next to `v` towards zero (what truncating a value a hair below `v` gives).
fn half_toward_zero(v: f32) -> f32 {
    let a = v.abs();
    // just below a power of two the spacing halves
    let step = if a > 6.2e-5 && a.log2().fract() == 0.0 { half_ulp(a) * 0.5 } else { half_ulp(a) };
    v.signum() * (a - step)
}

/// studiomdl stored `got` where the original has `want`: both half floats, `got` one step
/// closer to zero. studiomdl truncates when it converts to half precision, and its
/// local -> world -> local round trip can land a hair below the value.
fn is_half_truncation(want: f32, got: f32) -> bool {
    want != 0.0 && is_half(want) && is_half(got) && (half_toward_zero(want) - got).abs() <= half_ulp(want) * 0.01
}

// ---------------------------------------------------------------------------
// Fixes
// ---------------------------------------------------------------------------

/// What a fix does.
#[derive(Clone, Debug, PartialEq)]
pub enum FixKind {
    /// Move half-float bone positions a quarter step away from zero in these animation SMDs,
    /// so studiomdl's truncation lands on the original value: (MDL animation index, SMD path
    /// relative to the output folder, bone indices).
    HalfFloatRounding(Vec<(usize, String, Vec<usize>)>),
    /// Decompile again writing `$definebone` for every bone (studiomdl removed some).
    DefineAllBones,
    /// Decompile again keeping the hitboxes that were skipped as auto-generated.
    KeepHitboxes,
    /// Compile with another studiomdl.exe build that writes the original's MDL version.
    OtherStudiomdl { version: i32 },
}

/// A [`FixKind`] without its data, to remember which kinds of fix were declined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixTag {
    HalfFloatRounding,
    DefineAllBones,
    KeepHitboxes,
    OtherStudiomdl,
}

impl FixKind {
    pub fn tag(&self) -> FixTag {
        match self {
            FixKind::HalfFloatRounding(_) => FixTag::HalfFloatRounding,
            FixKind::DefineAllBones => FixTag::DefineAllBones,
            FixKind::KeepHitboxes => FixTag::KeepHitboxes,
            FixKind::OtherStudiomdl { .. } => FixTag::OtherStudiomdl,
        }
    }

    /// Fixes that write every file again (applied before fixes that edit files).
    fn redecompiles(&self) -> bool {
        matches!(self, FixKind::DefineAllBones | FixKind::KeepHitboxes)
    }
}

#[derive(Clone, Debug)]
pub struct Fix {
    /// the accuracy report line it repairs
    pub category: String,
    pub title: String,
    /// what is wrong and what the fix changes
    pub detail: String,
    pub kind: FixKind,
}

fn names(v: &[String]) -> String {
    let mut s = v.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
    if v.len() > 6 {
        s.push_str(&format!(" and {} more", v.len() - 6));
    }
    s
}

fn uses_frameanim(m: &Mdl) -> bool {
    m.anims.iter().any(|a| a.flags & STUDIO_FRAMEANIM != 0)
}

/// Fixes for the differences between the original model and the one studiomdl compiled from
/// the decompile (`result`), for a decompile written with `opts`.
pub fn find(orig: &Mdl, orig_ani: Option<&[u8]>, result: Result<&RoundTrip, &RoundTripError>, opts: &DecompileOptions, report: &DecompileReport, hints: &[PathBuf], current_studiomdl: Option<&Path>) -> Vec<Fix> {
    let mut out = Vec::new();
    let rt = match result {
        Ok(rt) => rt,
        Err(e) => {
            // a bone studiomdl removed (or never declared) but the QC still names
            let bone_error = e.lines.iter().chain(std::iter::once(&e.message)).any(|l| {
                let l = l.to_ascii_lowercase();
                l.contains("error") && l.contains("bone") && (l.contains("unknown") || l.contains("not found") || l.contains("can't find") || l.contains("cannot find") || l.contains("missing"))
            });
            if bone_error && !opts.definebones {
                out.push(Fix {
                    category: "Recompile".into(),
                    title: "Declare every bone with $definebone".into(),
                    detail: "studiomdl stopped because the QC names a bone it does not know (bones no mesh is weighted to are removed). Decompiling again with $definebone for every bone keeps the whole skeleton.".into(),
                    kind: FixKind::DefineAllBones,
                });
            }
            return out;
        }
    };
    let new = &rt.mdl;

    // ---- MDL version / frame-anim encoding: written by a studiomdl from another engine branch
    if new.version > orig.version.max(48) || (uses_frameanim(new) && !uses_frameanim(orig)) {
        let others = studiomdl_candidates(hints).into_iter().filter(|c| current_studiomdl.is_none_or(|cur| !same_path(c, cur))).count();
        if others > 0 {
            out.push(Fix {
                category: "MDL version".into(),
                title: format!("Compile with a studiomdl.exe that writes MDL version {}", orig.version),
                detail: format!(
                    "This studiomdl.exe wrote MDL version {}{}, which a game that loads version {} models cannot use. {others} other studiomdl.exe build(s) were found on this computer; each is tried until one writes version {}. It is then used for this verification and set as this session's studiomdl.exe.",
                    new.version,
                    if uses_frameanim(new) && !uses_frameanim(orig) { " with the frame-anim encoding" } else { "" },
                    orig.version,
                    orig.version.max(48)
                ),
                kind: FixKind::OtherStudiomdl { version: orig.version },
            });
        }
    }

    // ---- bones studiomdl removed
    let missing: Vec<String> = orig.bones.iter().filter(|b| new.bone_index(&b.name).is_none()).map(|b| b.name.clone()).collect();
    if !missing.is_empty() && !opts.definebones {
        out.push(Fix {
            category: "Skeleton".into(),
            title: "Declare every bone with $definebone".into(),
            detail: format!("studiomdl removed {} bone(s) that no mesh is weighted to: {}. Decompiling again with $definebone for every bone keeps them.", missing.len(), names(&missing)),
            kind: FixKind::DefineAllBones,
        });
    }

    // ---- hitboxes skipped as auto-generated, but studiomdl generates other ones
    if opts.skip_hitboxes_if_auto && orig.flags & 0x1 != 0 {
        let differ = orig.hitbox_sets.len() != new.hitbox_sets.len()
            || orig.hitbox_sets.iter().zip(&new.hitbox_sets).any(|(x, y)| x.hitboxes.len() != y.hitboxes.len() || x.hitboxes.iter().zip(&y.hitboxes).any(|(h, k)| h.bone != k.bone || (h.min - k.min).length() > 0.01 || (h.max - k.max).length() > 0.01));
        if differ {
            out.push(Fix {
                category: "Hitboxes".into(),
                title: "Keep the original hitboxes".into(),
                detail: "\"Skip auto-generated hitboxes\" left the hitboxes out, but studiomdl generates different ones. Decompiling again with the hitboxes written keeps the original boxes.".into(),
                kind: FixKind::KeepHitboxes,
            });
        }
    }

    // ---- half-float rounding of animated bone positions
    let bone_map: Vec<Option<usize>> = orig.bones.iter().map(|b| new.bone_index(&b.name)).collect();
    let mut flagged: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut done = std::collections::HashSet::new();
    for (x, y) in orig.seqs.iter().zip(&new.seqs) {
        for (&ia, &ib) in x.anim_indices.iter().zip(&y.anim_indices) {
            let (ia, ib) = (ia.max(0) as usize, ib.max(0) as usize);
            if !done.insert(ia) || ia >= orig.anims.len() || ib >= new.anims.len() || !report.anim_files.contains_key(&ia) {
                continue;
            }
            let (da, db) = (&orig.anims[ia], &new.anims[ib]);
            if da.numframes != db.numframes || (da.flags ^ db.flags) & (STUDIO_FRAMEANIM | STUDIO_DELTA) != 0 || da.flags & STUDIO_FRAMEANIM != 0 {
                continue;
            }
            // bone -> still consistent with half-float truncation (false once anything else differs)
            let mut state: BTreeMap<usize, bool> = BTreeMap::new();
            for f in 0..da.numframes.max(1) {
                let pa = orig.decode_frame(ia, f, orig_ani);
                let pb = new.decode_frame(ib, f, rt.ani.as_deref());
                for (bi, m) in bone_map.iter().enumerate() {
                    let Some(m) = *m else { continue };
                    if orig.bones[bi].parent < 0 || state.get(&bi) == Some(&false) {
                        continue;
                    }
                    let (a, b) = (pa[bi].0, pb[m].0);
                    if (a - b).length() <= 0.005 {
                        continue;
                    }
                    let truncated = (0..3).all(|k| (a[k] - b[k]).abs() <= 1e-4 || is_half_truncation(a[k], b[k]));
                    state.insert(bi, truncated);
                }
            }
            let bones: Vec<usize> = state.into_iter().filter(|(_, ok)| *ok).map(|(b, _)| b).collect();
            if !bones.is_empty() {
                flagged.insert(ia, bones);
            }
        }
    }
    if !flagged.is_empty() {
        let mut list = Vec::new();
        let mut where_: Vec<String> = Vec::new();
        for (ia, bones) in &flagged {
            let Some(rel) = report.anim_files.get(ia) else { continue };
            for b in bones {
                where_.push(format!("{} bone {}", orig.anims[*ia].name, orig.bones[*b].name));
            }
            list.push((*ia, rel.clone(), bones.clone()));
        }
        out.push(Fix {
            category: "Animation data".into(),
            title: format!("Keep half-precision bone positions exact in {} animation(s)", list.len()),
            detail: format!(
                "These bone positions are stored as half floats. studiomdl recalculates them, lands a hair below the value and truncates, so each comes back one half-float step closer to zero (0.25 units at 256-512 units from the parent): {}. The fix moves those values a quarter step away from zero in the animation SMDs, so studiomdl stores exactly the original value.",
                names(&where_)
            ),
            kind: FixKind::HalfFloatRounding(list),
        });
    }
    out
}

// ---------------------------------------------------------------------------
// studiomdl.exe builds on this computer
// ---------------------------------------------------------------------------

pub fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().replace('/', "\\").eq_ignore_ascii_case(&b.to_string_lossy().replace('/', "\\"))
}

/// The quoted strings of a VDF line.
fn quoted(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (&mut cur, c) {
            (None, '"') => cur = Some(String::new()),
            (Some(s), '\\') => {
                if let Some(n) = chars.next() {
                    s.push(n);
                }
            }
            (Some(_), '"') => out.push(cur.take().unwrap_or_default()),
            (Some(s), c) => s.push(c),
            _ => {}
        }
    }
    out
}

/// studiomdl.exe builds in the Steam libraries this computer has (found through `hints`:
/// paths inside a `steamapps` folder, e.g. the session's gameinfo.txt and studiomdl.exe).
/// Source SDK Base 2013 builds come first, then Team Fortress 2's, then the rest.
pub fn studiomdl_candidates(hints: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = steam_tool_candidates(hints, "studiomdl.exe");
    let rank = |p: &PathBuf| {
        let s = p.to_string_lossy().to_ascii_lowercase();
        if s.contains("source sdk base 2013") {
            0
        } else if s.contains("team fortress 2") {
            1
        } else {
            2
        }
    };
    found.sort_by_key(rank);
    found
}

/// `bin\<exe>` and `bin\x64\<exe>` of every game in the Steam libraries this computer has
/// (found through `hints`: paths inside a `steamapps` folder), in folder order.
pub fn steam_tool_candidates(hints: &[PathBuf], exe: &str) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let push_root = |roots: &mut Vec<PathBuf>, p: PathBuf| {
        if p.is_dir() && !roots.iter().any(|r| same_path(r, &p)) {
            roots.push(p);
        }
    };
    for h in hints {
        if let Some(sa) = h.ancestors().find(|a| a.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("steamapps"))) {
            push_root(&mut roots, sa.to_path_buf());
        }
    }
    push_root(&mut roots, PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps"));
    for r in roots.clone() {
        let Ok(text) = std::fs::read_to_string(r.join("libraryfolders.vdf")) else { continue };
        for line in text.lines() {
            let q = quoted(line);
            if q.len() >= 2 && q[0].eq_ignore_ascii_case("path") {
                push_root(&mut roots, PathBuf::from(&q[1]).join("steamapps"));
            }
        }
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for r in &roots {
        let Ok(rd) = std::fs::read_dir(r.join("common")) else { continue };
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for d in dirs {
            for p in [d.join("bin").join(exe), d.join("bin").join("x64").join(exe)] {
                if p.is_file() && !found.iter().any(|f| same_path(f, &p)) {
                    found.push(p);
                }
            }
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Jobs: verify, apply, verify again
// ---------------------------------------------------------------------------

/// Where a decompiled model came from, so its files can be read again.
#[derive(Clone, Debug)]
pub enum Source {
    Disk(PathBuf),
    Game(String),
}

impl Source {
    pub fn load(&self, fs: Option<&GameFs>) -> Result<DecompileInput, String> {
        match self {
            Source::Disk(p) => DecompileInput::from_disk(p),
            Source::Game(g) => fs.ok_or_else(|| "game not mounted".to_string()).and_then(|f| DecompileInput::from_gamefs(f, g)),
        }
    }
}

/// One decompiled model: what is needed to verify it again and to apply fixes to it.
#[derive(Clone, Debug)]
pub struct FixJob {
    /// the name its accuracy report is listed under
    pub name: String,
    pub source: Source,
    pub out: PathBuf,
    pub opts: DecompileOptions,
    pub studiomdl: Option<PathBuf>,
    pub report: DecompileReport,
    /// the session's gameinfo.txt (to find other studiomdl.exe builds)
    pub gameinfo: Option<PathBuf>,
    /// fixes applied so far (file edits are made again after a fix decompiles again)
    pub applied: Vec<Fix>,
    /// kinds of fix the user declined for this model
    pub declined: Vec<FixTag>,
    /// suggestions waiting for the user's decision
    pub pending: Vec<Fix>,
}

impl FixJob {
    fn hints(&self) -> Vec<PathBuf> {
        self.studiomdl.iter().chain(self.gameinfo.iter()).cloned().collect()
    }

    /// Not applied, declined or already waiting.
    pub fn is_new(&self, f: &Fix) -> bool {
        !self.applied.iter().any(|a| a.kind == f.kind) && !self.declined.contains(&f.kind.tag()) && !self.pending.iter().any(|p| p.kind.tag() == f.kind.tag())
    }
}

/// Self-check plus (with a studiomdl.exe) the recompile comparison of a job's output; with
/// `find_fixes`, also the fixes that are new for this job.
pub fn verify(job: &FixJob, input: &DecompileInput, fs: Option<&GameFs>, find_fixes: bool, log: &mut dyn FnMut(String)) -> (Vec<Check>, Vec<Fix>) {
    let mut checks = Vec::new();
    let mut fixes = Vec::new();
    let mdl = match Mdl::parse(input.mdl.clone()) {
        Ok(m) => m,
        Err(e) => {
            checks.push(Check { category: "MDL".into(), ok: false, detail: e.to_string() });
            return (checks, fixes);
        }
    };
    checks.extend(verify::self_check(&mdl, input.ani.as_deref(), input.vvd.as_deref(), input.vtx.as_deref(), &job.report, &job.out));
    let (Some(sm), Some(qc)) = (&job.studiomdl, &job.report.qc_path) else { return (checks, fixes) };
    log("Verifying: recompiling the decompiled QC with studiomdl...".into());
    let work = job.out.join("_gs_verify");
    let result = verify::roundtrip(input, qc, sm, fs, &work, log);
    let _ = std::fs::remove_dir_all(&work);
    if find_fixes {
        fixes = find(&mdl, input.ani.as_deref(), result.as_ref(), &job.opts, &job.report, &job.hints(), Some(sm)).into_iter().filter(|f| job.is_new(f)).collect();
    }
    match result {
        Ok(rt) => checks.extend(rt.checks),
        Err(e) => checks.push(Check { category: "Recompile".into(), ok: false, detail: e.message }),
    }
    if !job.applied.is_empty() {
        checks.push(Check { category: "Fixes applied".into(), ok: true, detail: job.applied.iter().map(|f| f.title.clone()).collect::<Vec<_>>().join("; ") });
    }
    (checks, fixes)
}

/// Apply one file-editing fix to the decompiled files.
fn apply_file_fix(job: &FixJob, input: &DecompileInput, fix: &Fix) -> Result<String, String> {
    let FixKind::HalfFloatRounding(list) = &fix.kind else { return Ok(String::new()) };
    let mdl = Mdl::parse(input.mdl.clone()).map_err(|e| e.to_string())?;
    let mut moved = 0usize;
    for (ia, rel, bones) in list {
        let path = job.out.join(rel);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let mut smd = Smd::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        for (f, frame) in smd.frames.iter_mut().enumerate() {
            let pose = mdl.decode_frame(*ia, f as i32, input.ani.as_deref());
            for &b in bones {
                let (Some(v), Some(slot)) = (pose.get(b), frame.get_mut(b)) else { continue };
                for k in 0..3 {
                    // the MDL value (a delta for delta animations) decides the step; the SMD
                    // value is moved by the same amount
                    if v.0[k] != 0.0 && is_half(v.0[k]) {
                        slot.0[k] += v.0[k].signum() * 0.25 * half_ulp(v.0[k]);
                        moved += 1;
                    }
                }
            }
        }
        std::fs::write(&path, smd.write()).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    }
    Ok(format!("moved {moved} value(s) a quarter half-float step in {} file(s)", list.len()))
}

/// Apply `fixes` to a job's output (decompiling again first when one of them needs it) and
/// record the ones that worked as applied. Progress goes to `log`.
pub fn apply(job: &mut FixJob, input: &DecompileInput, fs: Option<&GameFs>, fixes: Vec<Fix>, log: &mut dyn FnMut(String)) {
    let mut redecompile = false;
    let mut file_fixes: Vec<Fix> = Vec::new();
    for fix in fixes {
        log(format!("Fix: {}", fix.title));
        match &fix.kind {
            FixKind::DefineAllBones => {
                job.opts.definebones = true;
                redecompile = true;
            }
            FixKind::KeepHitboxes => {
                job.opts.skip_hitboxes_if_auto = false;
                redecompile = true;
            }
            FixKind::OtherStudiomdl { version } => match find_studiomdl(job, input, fs, *version, log) {
                Ok(p) => {
                    log(format!("  {} writes MDL version {}: using it", p.display(), version));
                    job.studiomdl = Some(p);
                }
                Err(e) => {
                    log(format!("  WARNING: {e}"));
                    job.declined.push(FixTag::OtherStudiomdl);
                    continue;
                }
            },
            FixKind::HalfFloatRounding(_) => {
                file_fixes.push(fix.clone());
                continue;
            }
        }
        job.applied.push(fix);
    }
    if redecompile {
        log("  decompiling again with the fixed options...".into());
        match decompile::decompile(input, &job.out, &job.opts, &mut |_| {}) {
            Ok(r) => {
                job.report = r;
                // the files were written again: repeat the file edits made earlier
                let earlier: Vec<Fix> = job.applied.iter().filter(|f| !f.kind.redecompiles() && !matches!(f.kind, FixKind::OtherStudiomdl { .. })).cloned().collect();
                for f in earlier {
                    if let Err(e) = apply_file_fix(job, input, &f) {
                        log(format!("  WARNING: {e}"));
                    }
                }
            }
            Err(e) => log(format!("  ERROR: decompiling again failed: {e}")),
        }
    }
    for fix in file_fixes {
        match apply_file_fix(job, input, &fix) {
            Ok(msg) => {
                log(format!("  {msg}"));
                job.applied.push(fix);
            }
            Err(e) => log(format!("  WARNING: {e}")),
        }
    }
}

/// Try the other studiomdl.exe builds on this computer until one writes `version` (or 48 for
/// older originals, which version-48 games load) without the frame-anim encoding.
fn find_studiomdl(job: &FixJob, input: &DecompileInput, fs: Option<&GameFs>, version: i32, log: &mut dyn FnMut(String)) -> Result<PathBuf, String> {
    let qc = job.report.qc_path.clone().ok_or("the decompile wrote no QC")?;
    let current = job.studiomdl.clone();
    let candidates: Vec<PathBuf> = studiomdl_candidates(&job.hints()).into_iter().filter(|c| current.as_deref().is_none_or(|cur| !same_path(c, cur))).collect();
    let work = job.out.join("_gs_verify");
    for c in candidates {
        log(format!("  trying {}...", c.display()));
        let r = verify::roundtrip(input, &qc, &c, fs, &work, &mut |_| {});
        let _ = std::fs::remove_dir_all(&work);
        match r {
            Ok(rt) if rt.mdl.version <= version.max(48) && !uses_frameanim(&rt.mdl) => return Ok(c),
            Ok(rt) => log(format!("  it writes MDL version {}", rt.mdl.version)),
            Err(e) => log(format!("  it failed: {}", e.message)),
        }
    }
    Err(format!("no other studiomdl.exe on this computer writes MDL version {version}"))
}

/// Apply fixes the user approved, then verify again. A follow-up of the same kind that the
/// new comparison finds (e.g. more half-float values, exposed once the first ones are exact)
/// counts as approved too; other new fixes are returned for the user to decide.
pub fn apply_approved(job: &mut FixJob, input: &DecompileInput, fs: Option<&GameFs>, approved: Vec<Fix>, log: &mut dyn FnMut(String)) -> (Vec<Check>, Vec<Fix>) {
    let tags: Vec<FixTag> = approved.iter().map(|f| f.kind.tag()).collect();
    apply(job, input, fs, approved, log);
    let (mut checks, mut found) = verify(job, input, fs, true, log);
    for _ in 0..3 {
        let (same, other): (Vec<Fix>, Vec<Fix>) = found.into_iter().partition(|f| tags.contains(&f.kind.tag()));
        if same.is_empty() {
            return (checks, other);
        }
        log("Follow-up of an approved fix:".into());
        apply(job, input, fs, same, log);
        let (c, f) = verify(job, input, fs, true, log);
        checks = c;
        found = other.into_iter().chain(f).collect();
    }
    (checks, found)
}

/// "Automatically fix differences" without asking: verify, apply every new fix, verify again
/// (a few rounds, in case a fix uncovers another difference). Returns the final checks.
pub fn auto_fix(job: &mut FixJob, input: &DecompileInput, fs: Option<&GameFs>, log: &mut dyn FnMut(String)) -> Vec<Check> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_float_steps() {
        assert_eq!(half_ulp(397.25), 0.25);
        assert_eq!(half_ulp(1.0), 1.0 / 1024.0);
        assert!(is_half(-314.75) && is_half(-397.0) && !is_half(-314.7));
        assert_eq!(half_toward_zero(-314.75), -314.5);
        assert_eq!(half_toward_zero(256.0), 255.875);
        assert!(is_half_truncation(-397.25, -397.0));
        assert!(!is_half_truncation(-397.25, -397.5));
        assert!(!is_half_truncation(10.0, 9.0));
    }

    #[test]
    fn vdf_quoted_paths() {
        assert_eq!(quoted(r#"		"path"		"D:\\SteamLibrary""#), vec!["path".to_string(), r"D:\SteamLibrary".to_string()]);
    }
}
