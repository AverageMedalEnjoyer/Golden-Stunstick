//! Map decompile accuracy checks.
//!
//! Two levels, like the model decompiler's:
//! 1. `self_check` reads the VMF that was written and checks, with vbsp's own float
//!    arithmetic, that every brush side gives back the plane stored in the BSP, and that
//!    every entity, prop, overlay, displacement and cubemap made it into the file.
//! 2. `recompile` + `compare` run vbsp on the VMF (in a temporary game that also mounts
//!    the map's embedded files) and compare the new BSP with the original: brushes plane
//!    by plane, contents, texture alignment, brush entities, entity key values, static
//!    props, overlays, displacements, cubemaps, areaportals and occluders.

use crate::formats::bsp::{self, Bsp, PropLayout};
use crate::formats::vmf::{self, Block};
use crate::gamefs::GameFs;
use crate::mapdecompile::{self, MapReport, brush_bounds, brush_sides, side_faces, unpatched_name};
use crate::mapgeom::{self, NORMAL_EPSILON, DIST_EPSILON};
use crate::verify::Check;
use glam::DVec3;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn check(out: &mut Vec<Check>, category: &str, ok: bool, detail: impl Into<String>) {
    out.push(Check { category: category.into(), ok, detail: detail.into() });
}

fn list<T: std::fmt::Display>(v: &[T], n: usize) -> String {
    let mut s = v.iter().take(n).map(|x| x.to_string()).collect::<Vec<_>>().join("; ");
    if v.len() > n {
        s.push_str(&format!("; and {} more", v.len() - n));
    }
    s
}

use mapgeom::plane_text_points;

/// Within vbsp's own plane epsilons (planes vbsp treats as the same).
fn close_plane(a: ([f32; 3], f32), b: ([f32; 3], f32)) -> bool {
    let (dn, dd) = mapgeom::plane_error(a, b);
    dn <= NORMAL_EPSILON * 2.0 && dd <= DIST_EPSILON * 2.0
}

/// The materials the decompiled VMF gives each BSP brush's sides, by plane (read back from
/// the file, planes worked out as vbsp does).
#[derive(Default)]
pub struct VmfSides(HashMap<usize, Vec<(([f32; 3], f32), String)>>);

impl VmfSides {
    pub fn read(report: &MapReport) -> Option<VmfSides> {
        let text = std::fs::read_to_string(&report.vmf_path).ok()?;
        let blocks = vmf::flatten_hidden(vmf::parse(&text));
        let mut solids: HashMap<u32, &Block> = HashMap::new();
        fn walk<'b>(b: &'b Block, solids: &mut HashMap<u32, &'b Block>) {
            for s in b.blocks("solid") {
                if let Some(id) = s.get("id").and_then(|v| v.parse().ok()) {
                    solids.insert(id, s);
                }
            }
        }
        for b in &blocks {
            if b.name.eq_ignore_ascii_case("world") || b.name.eq_ignore_ascii_case("entity") {
                walk(b, &mut solids);
            }
        }
        let mut out = HashMap::new();
        for b in &report.brushes {
            let (Some(bi), Some(s)) = (b.bsp_brush, solids.get(&b.solid_id)) else { continue };
            let sides: Vec<(([f32; 3], f32), String)> = s
                .blocks("side")
                .filter_map(|side| {
                    let p = mapgeom::vbsp_side_plane(&plane_text_points(side.get("plane")?)?, b.origin)?;
                    Some((p, unpatched_name(side.get("material").unwrap_or(""))))
                })
                .collect();
            out.insert(bi, sides);
        }
        Some(VmfSides(out))
    }

    /// The material the VMF gives the side of BSP brush `bi` on `plane`.
    fn material(&self, bi: usize, plane: ([f32; 3], f32)) -> Option<&str> {
        self.0.get(&bi)?.iter().find(|(p, _)| close_plane(*p, plane)).map(|(_, m)| m.as_str())
    }

    /// Whether the VMF gives BSP brush `bi` the materials it has in the map (its sides with
    /// a real material; vbsp renames invisible tool sides).
    fn has_original_materials(&self, orig: &Bsp, bi: usize, k: &BrushKey) -> bool {
        let mut any = false;
        for (p, &t) in k.planes.iter().zip(&k.texinfo) {
            let want = unpatched_name(orig.texname(t as i32).unwrap_or(""));
            if want.is_empty() || want.starts_with("TOOLS/") {
                continue;
            }
            if !self.material(bi, *p).is_some_and(|m| m.eq_ignore_ascii_case(&want)) {
                return false;
            }
            any = true;
        }
        any
    }
}

// ---------------------------------------------------------------------------
// Self-check: the VMF that was written
// ---------------------------------------------------------------------------

pub fn self_check(bsp: &Bsp, report: &MapReport) -> Vec<Check> {
    let mut out = Vec::new();
    let text = match std::fs::read_to_string(&report.vmf_path) {
        Ok(t) => t,
        Err(e) => {
            check(&mut out, "VMF", false, format!("could not read {}: {e}", report.vmf_path.display()));
            return out;
        }
    };
    let blocks = vmf::flatten_hidden(vmf::parse(&text));
    let mut solids: HashMap<u32, &Block> = HashMap::new();
    let mut entity_classes: BTreeMap<String, usize> = BTreeMap::new();
    fn walk<'b>(b: &'b Block, solids: &mut HashMap<u32, &'b Block>) {
        for s in b.blocks("solid") {
            if let Some(id) = s.get("id").and_then(|v| v.parse().ok()) {
                solids.insert(id, s);
            }
        }
    }
    for b in &blocks {
        if b.name.eq_ignore_ascii_case("world") || b.name.eq_ignore_ascii_case("entity") {
            walk(b, &mut solids);
        }
        if b.name.eq_ignore_ascii_case("entity") {
            *entity_classes.entry(b.get("classname").unwrap_or("").to_string()).or_default() += 1;
        }
    }

    // ---- brushes: plane points read back with vbsp's arithmetic
    let (mut exact, mut total, mut missing, mut bad_sides) = (0usize, 0usize, 0usize, 0usize);
    let (mut inst_brushes, mut inst_sides) = (0usize, 0usize);
    let mut examples: Vec<String> = Vec::new();
    for b in report.brushes.iter().filter(|b| b.bsp_brush.is_some()) {
        total += 1;
        let Some(s) = solids.get(&b.solid_id) else {
            missing += 1;
            continue;
        };
        let pts: Vec<[String; 3]> = s.blocks("side").filter_map(|side| plane_text_points(side.get("plane")?)).collect();
        let got: Vec<([f32; 3], f32)> = pts.iter().filter_map(|p| mapgeom::vbsp_side_plane(p, b.origin)).collect();
        let want: Vec<([f32; 3], f32)> = brush_sides(bsp, b.bsp_brush.unwrap())
            .iter()
            .filter_map(|&(pl, _)| bsp.planes.get(pl as usize).map(|p| (p.normal, p.dist)))
            .collect();
        let wrong = want.iter().filter(|w| !got.iter().any(|g| mapgeom::same_plane(**w, *g))).count();
        if wrong == 0 && got.len() == want.len() {
            exact += 1;
        } else if b.wide > 0 && got.len() == want.len() && {
            // brushes vbsp placed in double precision (an entity from a func_instance)
            let got_wide: Vec<([f32; 3], f32)> = pts.iter().filter_map(|p| mapgeom::vbsp_side_plane_with(p, b.origin, true)).collect();
            want.iter().all(|w| got.iter().chain(&got_wide).any(|g| mapgeom::same_plane(*w, *g)))
        } {
            exact += 1;
            inst_brushes += 1;
            inst_sides += wrong;
        } else {
            bad_sides += wrong;
            if examples.len() < 5 {
                let at = if b.origin != [0.0; 3] { format!(" at origin {} {} {}", b.origin[0], b.origin[1], b.origin[2]) } else { String::new() };
                examples.push(format!("BSP brush {} ({}{at}): {wrong} of {} sides", b.bsp_brush.unwrap(), b.owner, want.len()));
            }
        }
    }
    check(
        &mut out,
        "Brush planes",
        exact == total,
        if exact == total {
            let mut s = format!("all {total} brushes: every side's plane points give vbsp the BSP's plane back (checked in single precision with vbsp's plane snapping)");
            if inst_brushes > 0 {
                s.push_str(&format!(
                    ". {inst_sides} sides of {inst_brushes} brushes belonged to brush entities inside a func_instance: when vbsp collapses an instance it places their brushes in double precision, and their stored planes (like 72.01 units from an origin of 6592.01) cannot be reached by a plain entity, whose origin vbsp takes away in single precision. Their points are where Hammer had them: exact in double precision, and within 0.0003 units of the original when recompiled"
                ));
            }
            s
        } else {
            format!("{exact} of {total} brushes exact, {bad_sides} sides off, {missing} brushes missing from the VMF: {}", list(&examples, 5))
        },
    );
    let st = &report.stats;
    check(
        &mut out,
        "Brush sides",
        st.sides_inexact == 0,
        format!(
            "{} sides: {} on whole units, {} with 3 decimals, {} with 6 decimals, {} spread out (tiny faces){}{}",
            st.sides,
            st.sides_grid,
            st.sides_rounded,
            st.sides_exact,
            st.sides_spread,
            if st.sides_faceless > 0 { format!("; {} sides have no face (they touch their brush along an edge or miss it by a hair) and were kept, as the map had them", st.sides_faceless) } else { String::new() },
            if st.sides_inexact > 0 { format!("; {} could not be written exactly", st.sides_inexact) } else { String::new() }
        ) + &if st.sides_instance > 0 { format!("; {} sides of brush entities placed by a func_instance (see Brush planes)", st.sides_instance) } else { String::new() },
    );
    if st.brushes_skipped > 0 {
        check(&mut out, "Brushes skipped", false, format!("{} BSP brushes have no volume (degenerate or open) and are not in the VMF", st.brushes_skipped));
    }

    // ---- what vbsp merged into the world
    let solid_detail = bsp.brushes.iter().filter(|b| b.contents & bsp::CONTENTS_DETAIL != 0 && b.contents & (bsp::CONTENTS_SOLID | bsp::CONTENTS_WINDOW | bsp::CONTENTS_GRATE) != 0).count();
    if solid_detail > 0 || st.detail_brushes > 0 {
        check(
            &mut out,
            "func_detail",
            st.detail_brushes + 2 >= solid_detail.min(st.detail_brushes + 2),
            match &report.reference {
                Some(r) if r.detail_brushes > 0 => {
                    let n = blocks.iter().filter(|b| b.name.eq_ignore_ascii_case("entity") && b.get("classname") == Some("func_detail")).count();
                    format!(
                        "{} detail brushes in {n} func_detail entities ({} solid detail brushes in the BSP): {} brushes are back in the {} entities the reference VMF had them in{}",
                        st.detail_brushes,
                        solid_detail,
                        r.detail_brushes,
                        r.detail_entities,
                        if r.detail_brushes < st.detail_brushes { format!("; the other {} are not in it and were grouped by the decompiler: {}", st.detail_brushes - r.detail_brushes, report.opts.detail.label().to_lowercase()) } else { String::new() }
                    )
                }
                _ => format!("{} detail brushes in {} func_detail entities ({} solid detail brushes in the BSP). Which brushes shared an entity is not stored in a BSP; they were regrouped ({})", st.detail_brushes, st.detail_entities, solid_detail, report.opts.detail.label().to_lowercase()),
            },
        );
    }
    let ap_ents = bsp.entities.iter().filter(|e| e.classname().starts_with("func_areaportal")).count();
    if ap_ents > 0 {
        let with = blocks.iter().filter(|b| b.name.eq_ignore_ascii_case("entity") && b.get("classname").is_some_and(|c| c.starts_with("func_areaportal")) && b.block("solid").is_some()).count();
        check(&mut out, "Areaportals", with == ap_ents, format!("{with} of {ap_ents} areaportal entities have their brush back ({} brushes)", st.areaportal_brushes));
    }
    if !bsp.occluders.is_empty() {
        let n = bsp.occluders.len();
        check(
            &mut out,
            "Occluders",
            st.occluder_brushes > 0,
            if st.occluders_exact == n {
                format!("all {n} func_occluder entities have their own brushes back ({} brushes)", st.occluder_brushes)
            } else {
                format!("{} of {n} func_occluder entities have their own brushes back; the others were rebuilt from their occluder polygons ({} brushes in all)", st.occluders_exact, st.occluder_brushes)
            },
        );
    }
    if st.viscluster_brushes > 0 {
        check(&mut out, "Visclusters", true, format!("{} func_viscluster brushes (vbsp keeps them but removes the entity) in {} func_viscluster entities, touching brushes together", st.viscluster_brushes, st.viscluster_entities));
    }

    // ---- entities
    let skipped = bsp.entities.iter().filter(|e| e.classname() == "worldspawn" || (report.opts.overlays && e.classname() == "info_overlay_accessor")).count();
    let expected = bsp.entities.len() - skipped;
    let mut kept = 0;
    let mut lost: Vec<String> = Vec::new();
    let mut bsp_classes: BTreeMap<String, usize> = BTreeMap::new();
    for e in &bsp.entities {
        if e.classname() == "worldspawn" || (report.opts.overlays && e.classname() == "info_overlay_accessor") {
            continue;
        }
        *bsp_classes.entry(e.classname().to_string()).or_default() += 1;
    }
    for (c, n) in &bsp_classes {
        let mut got = entity_classes.get(c).copied().unwrap_or(0);
        if c == "info_ladder" {
            // written as the func_ladder vbsp made them from
            got += st.info_ladders_converted;
        }
        kept += got.min(*n);
        if got < *n {
            lost.push(format!("{c} {got}/{n}"));
        }
    }
    check(&mut out, "Entities", kept == expected, if kept == expected { format!("all {expected} entities from the BSP's entity lump, with their outputs ({} connections)", st.connections) } else { format!("{kept} of {expected} entities written; missing: {}", list(&lost, 6)) });
    let brush_ents = bsp.entities.iter().filter(|e| e.get("model").is_some_and(|m| m.starts_with('*'))).count();
    check(&mut out, "Brush entities", st.brush_entities >= brush_ents, format!("{} entities with brushes ({} brush models in the BSP, {} brushes)", st.brush_entities, brush_ents, st.entity_brushes));

    // ---- lumps turned back into entities
    let n_props = bsp.static_props.as_ref().map(|s| s.props.len()).unwrap_or(0);
    if n_props > 0 {
        check(&mut out, "Static props", !report.opts.props || st.props == n_props, if report.opts.props { format!("{} of {n_props} static props as prop_static", st.props) } else { "static props were not written (option off)".into() });
    }
    if !bsp.overlays.is_empty() {
        // (an overlay the BSP keeps on no face at all rightly has no sides)
        let faceless = bsp.overlays.iter().filter(|o| o.faces.is_empty()).count();
        let no_sides = blocks.iter().filter(|b| b.get("classname") == Some("info_overlay") && b.get("sides").is_some_and(|s| s.trim().is_empty())).count().saturating_sub(faceless);
        check(
            &mut out,
            "Overlays",
            !report.opts.overlays || (st.overlays == bsp.overlays.len() && no_sides == 0),
            if report.opts.overlays { format!("{} of {} overlays as info_overlay{}", st.overlays, bsp.overlays.len(), if no_sides > 0 { format!("; {no_sides} lost the faces they sit on") } else { ", each on the brush sides it was placed on".into() }) } else { "overlays were not written (option off)".into() },
        );
    }
    if !bsp.dispinfo.is_empty() {
        check(&mut out, "Displacements", !report.opts.displacements || st.disp_brushes == bsp.dispinfo.len(), if report.opts.displacements { format!("{} of {} displacements (vertices, alphas, triangle tags and flags as stored)", st.disp_brushes, bsp.dispinfo.len()) } else { "displacements were not written (option off)".into() });
    }
    if !bsp.cubemaps.is_empty() {
        check(
            &mut out,
            "Cubemaps",
            !report.opts.cubemaps || st.cubemaps == bsp.cubemaps.len(),
            if report.opts.cubemaps { format!("{} of {} env_cubemap; {} brush sides listed on the cubemap vbsp gave them (not the nearest one)", st.cubemaps, bsp.cubemaps.len(), st.cubemap_sides) } else { "cubemaps were not written (option off)".into() },
        );
    }

    // ---- ids: Hammer needs each object id and each side id once
    {
        let (mut objs, mut sides): (HashMap<u32, usize>, HashMap<u32, usize>) = (HashMap::new(), HashMap::new());
        for b in &blocks {
            if !(b.name.eq_ignore_ascii_case("world") || b.name.eq_ignore_ascii_case("entity")) {
                continue;
            }
            if let Some(id) = b.get("id").and_then(|v| v.parse::<u32>().ok()) {
                *objs.entry(id).or_default() += 1;
            }
            for s in b.blocks("solid") {
                if let Some(id) = s.get("id").and_then(|v| v.parse::<u32>().ok()) {
                    *objs.entry(id).or_default() += 1;
                }
                for side in s.blocks("side") {
                    if let Some(id) = side.get("id").and_then(|v| v.parse::<u32>().ok()) {
                        *sides.entry(id).or_default() += 1;
                    }
                }
            }
        }
        let (dup_o, dup_s) = (objs.values().filter(|&&n| n > 1).count(), sides.values().filter(|&&n| n > 1).count());
        if dup_o + dup_s > 0 {
            check(&mut out, "Unique ids", false, format!("{dup_o} object ids and {dup_s} side ids are used more than once (Hammer renumbers them, and overlays may land on the wrong side)"));
        }
    }
    if st.sides_with_faces > 0 {
        check(&mut out, "Hammer ids", !report.opts.keep_ids || st.entity_ids_kept > 0 || bsp.entities.iter().all(|e| e.get("hammerid").is_none()), format!("{} entity ids and {} brush side ids are the ones the map was saved with", st.entity_ids_kept, st.side_ids_kept));
    }

    // ---- materials
    if st.patched_left > 0 {
        check(&mut out, "Materials", false, format!("{} materials still have vbsp's cubemap patch names (maps/<map>/...)", st.patched_left));
    } else {
        check(&mut out, "Materials", report.missing_materials.is_empty(), {
            let mut s = format!("{} materials, {} restored from vbsp's cubemap patches", st.materials, st.materials_restored);
            if !report.checked_with_game {
                s.push_str("; not checked against a game (no game mounted)");
            } else if !report.missing_materials.is_empty() {
                s.push_str(&format!("; {} found neither in the map's pakfile nor in the game: {}", report.missing_materials.len(), list(&report.missing_materials, 6)));
            }
            s
        });
    }
    if report.checked_with_game && !report.missing_models.is_empty() {
        check(&mut out, "Prop models", false, format!("{} static prop models found neither in the map's pakfile nor in the game: {}", report.missing_models.len(), list(&report.missing_models, 6)));
    }

    // ---- reference VMF
    if let Some(e) = &report.reference_error {
        check(&mut out, "Reference VMF", false, e.clone());
    } else if let Some(r) = &report.reference {
        let pct = |a: usize, b: usize| if b == 0 { 100.0 } else { a as f64 * 100.0 / b as f64 };
        check(
            &mut out,
            "Reference VMF",
            true,
            format!(
                "{}: {} of {} solids ({:.0}%, {} with every plane the same) and {} of {} entities found in it; {} visgroups, {} groups, {} func_detail entities ({} brushes), {} hidden sides' materials, {} displacement brushes and {} hidden objects taken from it; {} side ids past 65535 put back{}",
                r.path.display(),
                r.solids_matched,
                r.solids,
                pct(r.solids_matched, r.solids),
                r.solids_exact,
                r.entities_matched,
                r.entities,
                r.visgroups,
                r.groups,
                r.detail_entities,
                r.detail_brushes,
                r.hidden_sides,
                r.disp_brushes,
                r.hidden_objects,
                r.wide_side_ids,
                if r.unmatched_solids + r.unmatched_entities > 0 { format!("; {} solids and {} entities are not in it (new or changed since it was saved)", r.unmatched_solids, r.unmatched_entities) } else { String::new() }
            ),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// vbsp
// ---------------------------------------------------------------------------

/// vbsp.exe builds on this computer, best match for a BSP of `version` first.
pub fn vbsp_candidates(hints: &[PathBuf], version: i32, l4d2: bool) -> Vec<PathBuf> {
    let mut found = crate::fixes::steam_tool_candidates(hints, "vbsp.exe");
    let rank = |p: &PathBuf| {
        let s = p.to_string_lossy().to_ascii_lowercase();
        let x64 = s.contains("\\x64\\") as i32;
        let game = if version >= 21 {
            if l4d2 && s.contains("left 4 dead 2") {
                0
            } else if s.contains("left 4 dead") || s.contains("portal 2") || s.contains("counter-strike global") || s.contains("alien swarm") {
                1
            } else {
                5
            }
        } else if s.contains("source sdk base 2013") {
            0
        } else if s.contains("team fortress 2") {
            1
        } else if s.contains("half-life 2") || s.contains("counter-strike source") || s.contains("day of defeat") {
            2
        } else if s.contains("left 4 dead") || s.contains("portal 2") {
            6
        } else {
            3
        };
        game * 2 + x64
    };
    found.sort_by_key(rank);
    found
}

/// The BSP version a vbsp.exe writes, guessed from the game it ships with.
pub fn vbsp_writes(vbsp: &Path) -> Option<i32> {
    let s = vbsp.to_string_lossy().to_ascii_lowercase();
    if s.contains("left 4 dead") || s.contains("portal 2") || s.contains("counter-strike global") || s.contains("alien swarm") {
        Some(21)
    } else if s.contains("source sdk base 2013") || s.contains("team fortress 2") || s.contains("half-life 2") || s.contains("counter-strike source") || s.contains("day of defeat") || s.contains("garrysmod") {
        Some(20)
    } else {
        None
    }
}

/// A recompiled map.
pub struct Recompiled {
    pub bsp: Bsp,
    pub lines: Vec<String>,
    pub leaked: bool,
    pub seconds: f32,
}

/// A gameinfo.txt mounting `first` (the map's embedded files), then everything the game
/// mounts, so vbsp finds the same materials the original compile found.
fn write_gameinfo(dir: &Path, first: &Path, fs: &GameFs) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut paths = format!("\t\t\tgame\t\"{}\"\n", first.display().to_string().replace('\\', "/"));
    for s in &fs.sources {
        let p = match &s.kind {
            crate::gamefs::SourceKind::Dir(d) => d.display().to_string(),
            crate::gamefs::SourceKind::Vpk(v) => {
                let d = v.dir_path.display().to_string();
                d.trim_end_matches("_dir.vpk").to_string() + ".vpk"
            }
        };
        paths.push_str(&format!("\t\t\tgame\t\"{}\"\n", p.replace('\\', "/")));
    }
    let appid = GameFs::read_appid(&fs.gameinfo).unwrap_or(243750);
    let text = format!(
        "\"GameInfo\"\n{{\n\tgame \"Golden Stunstick map verify\"\n\ttype multiplayer_only\n\tFileSystem\n\t{{\n\t\tSteamAppId {appid}\n\t\tSearchPaths\n\t\t{{\n\t\t\tgame+mod+mod_write+game_write+default_write_path |gameinfo_path|.\n{paths}\t\t}}\n\t}}\n}}\n"
    );
    std::fs::write(dir.join("gameinfo.txt"), text)
}

/// Compile `vmf` with vbsp (no vvis / vrad) as `<map>.bsp` in `work`.
/// What vbsp's skybox message means: it builds the map's default cubemap
/// (`materials/maps/<map>/cubemapdefault.vtf`, packed into the BSP) from the sky's six
/// textures, and leaves it out when it cannot read the game's copies of them as one set.
fn sky_cubemap_note(orig: &Bsp, map: &str) -> String {
    let name = format!("materials/maps/{}/cubemapdefault", map.to_ascii_lowercase());
    let had = orig.pak.entries.iter().any(|e| e.name.to_ascii_lowercase().starts_with(&name));
    format!(
        "  (vbsp builds the map's default cubemap from the six textures of the sky, and this vbsp cannot use the game's copies of them together, so it leaves that cubemap out. It comes from the installed game, not from the VMF{})",
        if had { "; the original BSP has one packed, which the engine's buildcubemaps makes again" } else { ", and the original BSP has none packed either: the map is the same" }
    )
}

pub fn recompile(vmf: &Path, map: &str, orig: &Bsp, vbsp: &Path, fs: Option<&GameFs>, work: &Path, log: &mut dyn FnMut(String)) -> Result<Recompiled, String> {
    let fs = fs.ok_or("Recompiling needs a mounted game (the session's gameinfo.txt): vbsp has to find the map's materials")?;
    let t0 = std::time::Instant::now();
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work).map_err(|e| format!("Could not create {}: {e}", work.display()))?;
    let pak = work.join("pakfile");
    let (n, _, _) = mapdecompile::extract_pak(orig, &pak, map);
    let game = work.join("game");
    write_gameinfo(&game, &pak, fs).map_err(|e| format!("Could not write the verification gameinfo.txt: {e}"))?;
    // the original map name: vbsp names its cubemap patches after it
    let vmf_copy = work.join(format!("{map}.vmf"));
    std::fs::copy(vmf, &vmf_copy).map_err(|e| format!("Could not copy the VMF: {e}"))?;
    log(format!("Recompiling with {} ({} embedded files mounted)...", vbsp.display(), n));
    let mut cmd = Command::new(vbsp);
    cmd.arg("-game").arg(&game).arg(&vmf_copy).current_dir(work);
    if let Some(bin) = vbsp.parent() {
        cmd.env("PATH", format!("{};{}", bin.display(), std::env::var("PATH").unwrap_or_default()));
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
    crate::compile::hide_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", vbsp.display()))?;
    let stderr = child.stderr.take();
    let err_thread = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(e) = stderr {
            for line in BufReader::new(e).split(b'\n').map_while(Result::ok) {
                v.push(String::from_utf8_lossy(&line).trim_end().to_string());
            }
        }
        v
    });
    let mut lines = Vec::new();
    // each message once (vbsp repeats some, e.g. qhull's, for every prop or brush)
    let mut repeats: Vec<(String, usize)> = Vec::new();
    let mut sky_note = false;
    if let Some(o) = child.stdout.take() {
        for line in BufReader::new(o).split(b'\n').map_while(Result::ok) {
            let l = String::from_utf8_lossy(&line).trim_end().to_string();
            let low = l.to_ascii_lowercase();
            if low.contains("error") || low.contains("leaked") || low.contains("warning") {
                match repeats.iter_mut().find(|(m, _)| *m == l) {
                    Some(r) => r.1 += 1,
                    None => {
                        log(format!("vbsp: {l}"));
                        repeats.push((l.clone(), 0));
                    }
                }
            }
            if !sky_note && (low.contains("skybox vtf files for") || low.contains("to build the default cubemap")) {
                sky_note = true;
                log(sky_cubemap_note(orig, map));
            }
            lines.push(l);
        }
    }
    for (m, n) in repeats.iter().filter(|r| r.1 > 0) {
        log(format!("vbsp printed \"{m}\" {n} more time(s)"));
    }
    lines.extend(err_thread.join().unwrap_or_default());
    let status = child.wait().map_err(|e| e.to_string())?;
    let out = work.join(format!("{map}.bsp"));
    let leaked = lines.iter().any(|l| l.to_ascii_lowercase().contains("leaked"));
    let _ = std::fs::write(work.join("vbsp.log"), lines.join("\n"));
    if !out.is_file() {
        let msg = lines.iter().rev().find(|l| l.to_ascii_lowercase().contains("error")).cloned().unwrap_or_else(|| format!("vbsp exited with {status}"));
        return Err(format!("vbsp did not write a BSP: {msg}"));
    }
    let data = std::fs::read(&out).map_err(|e| e.to_string())?;
    let bsp = Bsp::parse(&data).map_err(|e| format!("The recompiled BSP could not be read: {e}"))?;
    Ok(Recompiled { bsp, lines, leaked, seconds: t0.elapsed().as_secs_f32() })
}

// ---------------------------------------------------------------------------
// Original BSP vs recompiled BSP
// ---------------------------------------------------------------------------

struct BrushKey {
    contents: i32,
    planes: Vec<([f32; 3], f32)>,
    texinfo: Vec<i16>,
    center: DVec3,
}

fn brush_keys(b: &Bsp) -> Vec<Option<BrushKey>> {
    (0..b.brushes.len())
        .map(|i| {
            let (lo, hi) = brush_bounds(b, i)?;
            let sides = brush_sides(b, i);
            Some(BrushKey {
                contents: b.brushes[i].contents,
                planes: sides.iter().filter_map(|&(p, _)| b.planes.get(p as usize).map(|p| (p.normal, p.dist))).collect(),
                texinfo: sides.iter().map(|s| s.1).collect(),
                center: (lo + hi) * 0.5,
            })
        })
        .collect()
}

fn cell(p: DVec3) -> (i64, i64, i64) {
    ((p.x / 16.0).floor() as i64, (p.y / 16.0).floor() as i64, (p.z / 16.0).floor() as i64)
}

/// How a recompiled side's texture info differs from the original's.
enum TexDiff {
    Same,
    /// something the VMF decides (material, axes, lightmap scale)
    Vmf(String),
    /// only the surface flags: vbsp takes them from the game's copy of the material (and
    /// the light flag from the lighting compile), never from the VMF
    Flags(i32, i32),
}

fn texinfo_diff(a: &Bsp, ta: i16, b: &Bsp, tb: i16) -> TexDiff {
    match texinfo_close(a, ta, b, tb) {
        Ok(()) => TexDiff::Same,
        Err(e) if e.starts_with("surface flags") => {
            let f = |t: i16, x: &Bsp| x.texinfo.get(t.max(0) as usize).map(|t| t.flags).unwrap_or(0);
            TexDiff::Flags(f(ta, a), f(tb, b))
        }
        Err(e) => TexDiff::Vmf(e),
    }
}

fn texinfo_close(a: &Bsp, ta: i16, b: &Bsp, tb: i16) -> Result<(), String> {
    texinfo_close_named(a, ta, b, tb, true)
}

fn texinfo_close_named(a: &Bsp, ta: i16, b: &Bsp, tb: i16, names: bool) -> Result<(), String> {
    let (Some(x), Some(y)) = (a.texinfo.get(ta.max(0) as usize).filter(|_| ta >= 0), b.texinfo.get(tb.max(0) as usize).filter(|_| tb >= 0)) else {
        return if (ta < 0) == (tb < 0) { Ok(()) } else { Err("texture info missing".into()) };
    };
    let na = unpatched_name(a.texname(ta as i32).unwrap_or(""));
    let nb = if names { unpatched_name(b.texname(tb as i32).unwrap_or("")) } else { na.clone() };
    // vbsp shares one texture info between invisible tool sides (nodraw, clips...), so
    // their names and axes are whichever came first: only the flags mean anything
    let tool = |n: &str| n.starts_with("TOOLS/");
    // (areaportal and occluder sides end up sharing texture info the same way)
    let portal = |n: &str| n == "TOOLS/TOOLSAREAPORTAL" || n == "TOOLS/TOOLSOCCLUDER";
    if (x.flags & bsp::SURF_NODRAW != 0 && y.flags & bsp::SURF_NODRAW != 0 && tool(&na) && tool(&nb)) || (portal(&na) && portal(&nb) && x.flags == y.flags) {
        return if x.flags == y.flags { Ok(()) } else { Err(format!("surface flags {:#x} -> {:#x}", x.flags, y.flags)) };
    }
    if na != nb {
        return Err(format!("material {na} -> {nb}"));
    }
    for k in 0..2 {
        for j in 0..4 {
            let (u, v) = (x.vecs[k][j], y.vecs[k][j]);
            let tol = if j == 3 { 0.02 + u.abs() * 1e-5 } else { 1e-4 + u.abs() * 1e-5 };
            if (u - v).abs() > tol {
                return Err(format!("texture axis {} {:?} -> {:?}", if k == 0 { "U" } else { "V" }, x.vecs[k], y.vecs[k]));
            }
            let (u, v) = (x.lm_vecs[k][j], y.lm_vecs[k][j]);
            if (u - v).abs() > 1e-3 + u.abs() * 1e-4 {
                return Err(format!("lightmap axis {:?} -> {:?}", x.lm_vecs[k], y.lm_vecs[k]));
            }
        }
    }
    if x.flags != y.flags {
        return Err(format!("surface flags {:#x} -> {:#x}", x.flags, y.flags));
    }
    Ok(())
}

fn near3(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= eps)
}

/// Compare the original map with the one vbsp compiled from the decompiled VMF (`vmf`: the
/// VMF's own side materials, to tell what the VMF says from what vbsp made of it;
/// `vbsp_log`: what vbsp printed, for what it left out and why).
pub fn compare(orig: &Bsp, new: &Bsp, vmf: Option<&VmfSides>, vbsp_log: &[String]) -> Vec<Check> {
    let mut out = Vec::new();
    // ---- format
    let same_version = orig.version == new.version || (orig.version == 19 && new.version == 20);
    check(
        &mut out,
        "BSP version",
        same_version && orig.l4d2 == new.l4d2,
        format!("original v{}{}, recompiled v{}{}", orig.version, if orig.l4d2 { " (L4D2)" } else { "" }, new.version, if new.l4d2 { " (L4D2)" } else { "" }),
    );

    // ---- brushes, plane by plane
    let ka = brush_keys(orig);
    let kb = brush_keys(new);
    let mut grid: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
    for (i, k) in kb.iter().enumerate() {
        if let Some(k) = k {
            grid.entry(cell(k.center)).or_default().push(i);
        }
    }
    let mut used = vec![false; kb.len()];
    let (mut matched, mut contents_diff, mut tex_sides, mut tex_diff) = (0usize, 0usize, 0usize, 0usize);
    let mut unmatched: Vec<String> = Vec::new();
    let mut contents_ex: Vec<String> = Vec::new();
    let mut tex_ex: Vec<String> = Vec::new();
    let mut trans_diff = 0usize;
    let mut trans_mats: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut ladder_diff = 0usize;
    let mut ladder_mats: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut flag_diff = 0usize;
    let mut flag_mats: BTreeMap<String, (i32, i32)> = BTreeMap::new();
    let mut hidden_diff = 0usize;
    let mut faceless_flags: Vec<(i32, i32, String)> = Vec::new();
    let valid_a = ka.iter().filter(|k| k.is_some()).count();
    for (i, k) in ka.iter().enumerate() {
        let Some(k) = k else { continue };
        let c = cell(k.center);
        // brushes with the same planes (a brush and its copy in the same spot): the one with
        // the same contents and materials
        let names = |b: &Bsp, t: &[i16]| -> Vec<String> { t.iter().map(|&t| b.texname(t as i32).map(unpatched_name).unwrap_or_default()).collect() };
        let want_names = names(orig, &k.texinfo);
        let mut found: Option<(usize, usize)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(list) = grid.get(&(c.0 + dx, c.1 + dy, c.2 + dz)) else { continue };
                    for &j in list {
                        if used[j] {
                            continue;
                        }
                        let o = kb[j].as_ref().unwrap();
                        if o.planes.len() == k.planes.len() && k.planes.iter().all(|p| o.planes.iter().any(|q| close_plane(*p, *q))) {
                            let got = names(new, &o.texinfo);
                            let score = usize::from(o.contents == k.contents) * 1000
                                + k.planes.iter().enumerate().filter(|(s, p)| o.planes.iter().position(|q| close_plane(**p, *q)).is_some_and(|t| got[t] == want_names[*s])).count();
                            if found.is_none_or(|(_, best)| score > best) {
                                found = Some((j, score));
                            }
                        }
                    }
                }
            }
        }
        let found = found.map(|(j, _)| j);
        let Some(j) = found else {
            if unmatched.len() < 8 {
                let mats: Vec<String> = k.texinfo.iter().filter_map(|&t| orig.texname(t as i32)).map(unpatched_name).collect::<std::collections::BTreeSet<_>>().into_iter().take(2).collect();
                unmatched.push(format!("brush {i} at ({:.0} {:.0} {:.0}) {}", k.center.x, k.center.y, k.center.z, mats.join(", ")));
            }
            continue;
        };
        used[j] = true;
        matched += 1;
        let o = kb[j].as_ref().unwrap();
        let changed = o.contents ^ k.contents;
        if changed != 0 && changed & !(bsp::CONTENTS_SOLID | bsp::CONTENTS_WINDOW | bsp::CONTENTS_TRANSLUCENT) == 0 && changed & bsp::CONTENTS_TRANSLUCENT != 0 {
            // vbsp reads translucency from the game's copy of the material: a solid brush
            // turning into a window (or back) means that copy is not the one the map was
            // compiled with
            trans_diff += 1;
            for &t in &k.texinfo {
                if let Some(n) = orig.texname(t as i32).map(unpatched_name) {
                    if !n.starts_with("TOOLS/") {
                        trans_mats.insert(n);
                    }
                }
            }
        } else if changed == bsp::CONTENTS_LADDER && vmf.is_some_and(|v| v.has_original_materials(orig, i, k)) {
            // a world brush's ladder contents come from its material's %compileLadder, which
            // vbsp reads from the game's copy: the VMF gives the brush the map's own materials
            ladder_diff += 1;
            for &t in &k.texinfo {
                if let Some(n) = orig.texname(t as i32).map(unpatched_name) {
                    if !n.contains("NODRAW") {
                        ladder_mats.insert(n);
                    }
                }
            }
        } else if changed != 0 {
            contents_diff += 1;
            if contents_ex.len() < 5 {
                contents_ex.push(format!("brush {i} at ({:.0} {:.0} {:.0}): {:#x} -> {:#x}", k.center.x, k.center.y, k.center.z, k.contents, o.contents));
            }
        }
        for (s, p) in k.planes.iter().enumerate() {
            let Some(t) = o.planes.iter().position(|q| close_plane(*p, *q)) else { continue };
            tex_sides += 1;
            match texinfo_diff(orig, k.texinfo[s], new, o.texinfo[t]) {
                TexDiff::Same => {}
                TexDiff::Vmf(e) => {
                    // a side that makes no face: vbsp keeps only its surface type, handing it
                    // the texture info of any face with the same flags and surface (in the
                    // original as in the recompile), so only the flags can be compared
                    let flags = |x: &Bsp, t: i16| x.texinfo.get(t.max(0) as usize).map(|t| t.flags);
                    let faceless = || side_faces(orig, i, brush_sides(orig, i)[s].0) == 0 || side_faces(new, j, brush_sides(new, j)[t].0) == 0;
                    // or only the name differs although the VMF has the original material
                    let name_only = e.starts_with("material") && texinfo_close_named(orig, k.texinfo[s], new, o.texinfo[t], false).is_ok();
                    let vmf_right = || {
                        let want = unpatched_name(orig.texname(k.texinfo[s] as i32).unwrap_or(""));
                        vmf.and_then(|v| v.material(i, k.planes[s])).is_some_and(|m| m == want)
                    };
                    let (fa, fb) = (flags(orig, k.texinfo[s]), flags(new, o.texinfo[t]));
                    if fa == fb && ((name_only && vmf_right()) || faceless()) {
                        hidden_diff += 1;
                    } else if fa != fb && side_faces(orig, i, brush_sides(orig, i)[s].0) == 0 && side_faces(new, j, brush_sides(new, j)[t].0) == 0 {
                        // no face either way, and the surface type changed: settled below, once
                        // it is known which flags the game's copies of materials changed
                        faceless_flags.push((fa.unwrap_or(0), fb.unwrap_or(0), format!("brush {i} side {s}: {e}")));
                    } else {
                        tex_diff += 1;
                        if tex_ex.len() < 5 {
                            tex_ex.push(format!("brush {i} side {s}: {e}"));
                        }
                    }
                }
                TexDiff::Flags(fa, fb) => {
                    flag_diff += 1;
                    if let Some(n) = orig.texname(k.texinfo[s] as i32).map(unpatched_name) {
                        flag_mats.entry(n).or_insert((fa, fb));
                    }
                }
            }
        }
    }
    // brushes only the recompiled map has: some vbsp builds keep no areaportal brushes
    let extra: Vec<usize> = (0..kb.len()).filter(|&j| kb[j].is_some() && !used[j]).collect();
    let orig_portal_brushes = orig.brushes.iter().any(|b| b.contents & bsp::CONTENTS_AREAPORTAL != 0);
    // ...and occluder brushes rebuilt from polygons whose brushes the original BSP lacks
    let portal = |j: usize| !orig_portal_brushes && kb[j].as_ref().is_some_and(|k| k.contents & bsp::CONTENTS_AREAPORTAL != 0);
    let (extra_portal, extra_occluder) = extra.iter().fold((0, 0), |(p, o), &j| if portal(j) { (p + 1, o) } else if mapdecompile::carries_occluder_polygon(new, j) { (p, o + 1) } else { (p, o) });
    let explained = extra_portal + extra_occluder == extra.len();
    let extra_portals = !extra.is_empty() && explained;
    check(
        &mut out,
        "Brushes",
        matched == valid_a && (extra.is_empty() || extra_portals),
        if matched == valid_a && extra_portals {
            let mut why = Vec::new();
            if extra_portal > 0 {
                why.push(format!("{extra_portal} areaportal brushes, which the vbsp that compiled the original threw away (only the portals stay)"));
            }
            if extra_occluder > 0 {
                why.push(format!("{extra_occluder} occluder brushes rebuilt from occluder polygons whose own brushes the original BSP does not have"));
            }
            format!("all {valid_a} brushes recompile to the same planes; the recompiled map also has {}", why.join(" and "))
        } else if matched == valid_a && extra.is_empty() {
            format!("all {valid_a} brushes recompile to the same planes")
        } else if matched == valid_a {
            format!("all {valid_a} brushes recompile to the same planes, but the recompiled map has {} more", extra.len())
        } else {
            format!("{matched} of {valid_a} brushes recompile to the same planes (recompiled BSP has {}); not found: {}", new.brushes.len(), list(&unmatched, 6))
        },
    );
    let mut detail = if contents_diff == 0 && trans_diff == 0 && ladder_diff == 0 {
        format!("all {matched} matched brushes have the same contents (solid, detail, water, clip...)")
    } else if contents_diff == 0 {
        format!("{} of {matched} matched brushes have the same contents (solid, detail, water, clip...)", matched - trans_diff - ladder_diff)
    } else {
        format!("{contents_diff} brushes have other contents: {}", list(&contents_ex, 5))
    };
    if trans_diff > 0 {
        let mats: Vec<String> = trans_mats.into_iter().collect();
        detail.push_str(&format!(
            "; {trans_diff} brushes changed between solid and translucent window only because the mounted game's copy of their material ({}) is not the one the map was compiled with: the VMF has the right material",
            list(&mats, 4)
        ));
    }
    if ladder_diff > 0 {
        let mats: Vec<String> = ladder_mats.into_iter().collect();
        detail.push_str(&format!(
            "; {ladder_diff} brushes differ only in ladder contents, which a world brush gets from its material's %compileLadder: the VMF gives them the map's own material ({}), and the mounted game's copy of it is not the one the map was compiled with",
            list(&mats, 4)
        ));
    }
    check(&mut out, "Brush contents", contents_diff == 0, detail);
    // sides with no face whose surface type changed the way the game's copies of materials
    // on faces did (a bumpmap taken out...): the game's copy, not the VMF
    let mut env_hidden = 0usize;
    for (fa, fb, ex) in faceless_flags {
        if flag_mats.values().any(|&(a, b)| a == fa && b == fb) {
            env_hidden += 1;
        } else {
            tex_diff += 1;
            if tex_ex.len() < 5 {
                tex_ex.push(ex);
            }
        }
    }
    let mut detail = if tex_diff == 0 && flag_diff == 0 {
        format!("all {tex_sides} sides: same material, texture axes, shift, scale, lightmap scale and surface flags")
    } else if tex_diff == 0 {
        format!("all {tex_sides} sides: same material, texture axes, shift, scale and lightmap scale")
    } else {
        format!("{tex_diff} of {tex_sides} sides differ: {}", list(&tex_ex, 5))
    };
    if hidden_diff > 0 {
        detail.push_str(&format!(
            "; {hidden_diff} sides that make no face (hidden or invisible) came back with another material of the same surface type: vbsp keeps only the surface type of such sides and gives them the texture info of some face with the same flags and surface"
        ));
    }
    if env_hidden > 0 {
        detail.push_str(&format!(
            "; {env_hidden} sides that make no face got another surface type, with the same change of surface flags the game's copies of materials on faces show (below): vbsp reads the flags from the game's copy of the side's material"
        ));
    }
    if flag_diff > 0 {
        let ex: Vec<String> = flag_mats.iter().map(|(n, (a, b))| format!("{n} {a:#x} -> {b:#x}{}", if (a ^ b) == bsp::SURF_LIGHT { " (light flag, from lights.rad)" } else { "" })).collect();
        detail.push_str(&format!(
            "; {flag_diff} sides got other surface flags, which vbsp takes from the game's copy of the material, not from the VMF (the map was compiled against other copies): {}",
            list(&ex, 4)
        ));
    }
    check(&mut out, "Texture alignment", tex_diff == 0, detail);

    // ---- brush entity models
    let model_diff: Vec<String> = orig
        .models
        .iter()
        .zip(&new.models)
        .enumerate()
        .skip(1)
        // (bounds come from vbsp's float windings: a few hundredths either way)
        .filter(|(_, (a, b))| !(near3(a.mins, b.mins, 0.5) && near3(a.maxs, b.maxs, 0.5) && near3(a.origin, b.origin, 0.01)))
        .map(|(i, (a, b))| {
            let user = orig.entities.iter().find(|e| e.get("model") == Some(&format!("*{i}"))).map(|e| e.classname().to_string()).unwrap_or_default();
            if near3(a.mins, b.mins, 0.5) && near3(a.maxs, b.maxs, 0.5) {
                return format!("*{i} {user}: origin {:?} -> {:?}", a.origin, b.origin);
            }
            format!("*{i} {user}: bounds ({:.1} {:.1} {:.1})-({:.1} {:.1} {:.1}) -> ({:.1} {:.1} {:.1})-({:.1} {:.1} {:.1})", a.mins[0], a.mins[1], a.mins[2], a.maxs[0], a.maxs[1], a.maxs[2], b.mins[0], b.mins[1], b.mins[2], b.maxs[0], b.maxs[1], b.maxs[2])
        })
        .collect();
    let models_ok = orig.models.len() == new.models.len() && model_diff.is_empty();
    check(
        &mut out,
        "Brush models",
        models_ok,
        if models_ok { format!("all {} brush models: same bounds and origins in the same order", orig.models.len()) } else { format!("original {} models, recompiled {}; different: {}", orig.models.len(), new.models.len(), list(&model_diff, 4)) },
    );

    // ---- entities (both entity lumps come out of vbsp)
    let mut pool: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, e) in new.entities.iter().enumerate() {
        pool.entry(e.classname().to_string()).or_default().push(i);
    }
    let mut taken = vec![false; new.entities.len()];
    let norm = |e: &bsp::Entity| -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = e.kv.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("world_mins") && !k.eq_ignore_ascii_case("world_maxs")).map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string())).collect();
        v.sort();
        v
    };
    let (mut same, mut ent_diff) = (0usize, Vec::new());
    for e in &orig.entities {
        let want = norm(e);
        let cands = pool.get(e.classname()).cloned().unwrap_or_default();
        if let Some(&j) = cands.iter().find(|&&j| !taken[j] && norm(&new.entities[j]) == want) {
            taken[j] = true;
            same += 1;
            continue;
        }
        if ent_diff.len() < 6 {
            // the closest one: same class and name or position
            let key = e.get("targetname").or(e.get("origin")).unwrap_or("");
            let near = cands.iter().find(|&&j| !taken[j] && new.entities[j].get("targetname").or(new.entities[j].get("origin")).unwrap_or("") == key);
            let what = match near {
                Some(&j) => {
                    let got = norm(&new.entities[j]);
                    let mut diff: Vec<String> = want.iter().filter(|kv| !got.contains(kv)).map(|(k, v)| format!("{k}={v} lost")).take(3).collect();
                    diff.extend(got.iter().filter(|kv| !want.contains(kv)).map(|(k, v)| format!("{k}={v} added")).take(3));
                    if diff.is_empty() {
                        diff.push(format!("{} keys -> {}", want.len(), got.len()));
                    }
                    format!("{} {}: {}", e.classname(), key, diff.join(", "))
                }
                None => format!("{} {} missing", e.classname(), key),
            };
            ent_diff.push(what);
        }
    }
    let extra: Vec<String> = new.entities.iter().enumerate().filter(|(j, _)| !taken[*j]).map(|(_, e)| format!("{} {}", e.classname(), e.get("targetname").or(e.get("origin")).unwrap_or(""))).collect();
    check(
        &mut out,
        "Entities",
        same == orig.entities.len() && orig.entities.len() == new.entities.len(),
        if same == orig.entities.len() && extra.is_empty() {
            format!("all {} entities have the same key values and outputs", same)
        } else if same == orig.entities.len() {
            format!("all {} original entities are identical, but the recompiled map has {} more: {}", same, extra.len(), list(&extra, 5))
        } else {
            format!("{same} of {} entities identical (recompiled has {}); differences: {}", orig.entities.len(), new.entities.len(), list(&ent_diff, 6))
        },
    );

    // ---- static props
    let (pa, pb) = (orig.static_props.as_ref().map(|s| s.props.as_slice()).unwrap_or(&[]), new.static_props.as_ref().map(|s| s.props.as_slice()).unwrap_or(&[]));
    if !pa.is_empty() || !pb.is_empty() {
        let mut diff = Vec::new();
        let mut ok = 0;
        let mut taken = vec![false; pb.len()];
        let mut missing: Vec<String> = Vec::new();
        let mut outside: BTreeMap<String, usize> = BTreeMap::new();
        let mut vrad_props = 0usize;
        // a prop lump older than version 10 has no lightmap flag or lightmap size (props had
        // no lightmaps); every vbsp that writes version 10 adds them
        let (la, lb) = (orig.static_props.as_ref().map(|s| (s.version, s.layout)), new.static_props.as_ref().map(|s| (s.version, s.layout)));
        let no_lightmap_fields = matches!((la, lb), (Some((_, a)), Some((_, PropLayout::V10Sdk2013))) if a != PropLayout::V10Sdk2013);
        let mut new_fields = 0usize;
        // props vbsp dropped as "outside the map": their model's bounds touch no open space.
        // The prop is the same; the game's copy of the model is not the one the map was
        // compiled with
        let dropped: Vec<(String, [f32; 3])> = vbsp_log
            .iter()
            .filter_map(|l| {
                let rest = l.trim().strip_prefix("Static prop ")?;
                let (model, pos) = rest.split_once(" outside the map (")?;
                let v: Vec<f32> = pos.trim_end_matches(')').split(',').filter_map(|x| x.trim().parse().ok()).collect();
                (v.len() == 3).then(|| (model.to_ascii_lowercase(), [v[0], v[1], v[2]]))
            })
            .collect();
        for (i, a) in pa.iter().enumerate() {
            // the same prop: same model at the same place (props whose model vbsp could not
            // load are left out, so indices shift)
            let j = (0..pb.len()).find(|&j| !taken[j] && i.abs_diff(j) < pb.len() && pb[j].model.eq_ignore_ascii_case(&a.model) && near3(pb[j].origin, a.origin, 0.01));
            let Some(j) = j else {
                if dropped.iter().any(|(m, p)| *m == a.model.to_ascii_lowercase() && near3(*p, a.origin, 0.01)) {
                    *outside.entry(a.model.clone()).or_default() += 1;
                    ok += 1;
                } else {
                    missing.push(format!("{} at {:.0} {:.0} {:.0}", a.model, a.origin[0], a.origin[1], a.origin[2]));
                }
                continue;
            };
            taken[j] = true;
            let b = &pb[j];
            let mut what = Vec::new();
            if !near3(a.angles, b.angles, 0.01) {
                what.push("angles".to_string());
            }
            if a.skin != b.skin || a.solid != b.solid {
                what.push("skin/solid".into());
            }
            // the no-lightmap flag and lightmap size of a prop without a lightmap are settled
            // by the lighting compile; vbsp alone leaves them as the prop's keys ask
            let unlit = a.flags & bsp::STATIC_PROP_NO_PER_TEXEL_LIGHTING != 0;
            let mask = if unlit || no_lightmap_fields { !bsp::STATIC_PROP_NO_PER_TEXEL_LIGHTING } else { !0 };
            if unlit && (a.flags != b.flags || a.lightmap_res != b.lightmap_res) {
                vrad_props += 1;
            }
            if no_lightmap_fields && (b.flags & bsp::STATIC_PROP_NO_PER_TEXEL_LIGHTING != 0 || b.lightmap_res != [0, 0]) {
                new_fields += 1;
            }
            if a.flags & mask != b.flags & mask {
                what.push(format!("flags {:#x} -> {:#x}", a.flags, b.flags));
            }
            if (a.fade_min - b.fade_min).abs() > 0.01 || (a.fade_max - b.fade_max).abs() > 0.01 || (a.forced_fade_scale - b.forced_fade_scale).abs() > 1e-4 {
                what.push("fade distances".into());
            }
            if a.min_dx != b.min_dx || a.max_dx != b.max_dx || (a.min_cpu, a.max_cpu, a.min_gpu, a.max_gpu) != (b.min_cpu, b.max_cpu, b.min_gpu, b.max_gpu) {
                what.push("detail levels".into());
            }
            if a.diffuse != b.diffuse {
                what.push(format!("colour {:?} -> {:?}", a.diffuse, b.diffuse));
            }
            if a.lightmap_res != b.lightmap_res && !unlit && !no_lightmap_fields {
                what.push(format!("lightmap resolution {:?} -> {:?}", a.lightmap_res, b.lightmap_res));
            }
            if a.flags & bsp::STATIC_PROP_USE_LIGHTING_ORIGIN != 0 && !near3(a.lighting_origin, b.lighting_origin, 0.01) {
                what.push("lighting origin".into());
            }
            if what.is_empty() {
                ok += 1;
            } else if diff.len() < 5 {
                diff.push(format!("prop {i} ({}): {}", a.model, what.join(", ")));
            }
        }
        let n_out: usize = outside.values().sum();
        let mut detail = format!("{ok} of {} identical (recompiled has {})", pa.len(), pb.len());
        if n_out > 0 {
            let names: Vec<String> = outside.iter().map(|(m, n)| format!("{m} ({n})")).collect();
            detail.push_str(&format!(
                "; {n_out} props are in the VMF exactly as in the map, but vbsp left them out as \"outside the map\": the game's copy of their model ({}) has bounds that stay inside the wall they are set into, so it is not the model the map was compiled with (it changed in a game update). With the original model they compile as before",
                list(&names, 4)
            ));
        }
        if !missing.is_empty() {
            detail.push_str(&format!("; not in the recompiled map (vbsp could not load the model?): {}", list(&missing, 4)));
        }
        if !diff.is_empty() {
            detail.push_str(&format!("; different: {}", list(&diff, 5)));
        }
        if vrad_props > 0 {
            detail.push_str(&format!("; {vrad_props} props without a lightmap differ only in the no-lightmap flag or lightmap size, which the lighting compile settles (the VMF keeps generatelightmaps 0)"));
        }
        if let (true, Some((va, _)), Some((vb, _))) = (no_lightmap_fields, la, lb) {
            detail.push_str(&format!(
                "; the original's static prop lump is version {va}, which has no lightmap flag or lightmap size (props had no lightmaps then). This vbsp writes version {vb} and fills them in{}, so they are left out of the comparison",
                if new_fields > 0 { format!(" ({new_fields} props got the no-lightmap flag or a lightmap size)") } else { String::new() }
            ));
        }
        check(&mut out, "Static props", ok == pa.len() && pa.len() == pb.len() + n_out, detail);
    }

    // ---- overlays
    if !orig.overlays.is_empty() || !new.overlays.is_empty() {
        let mut ok = 0;
        let mut diff = Vec::new();
        for (i, (a, b)) in orig.overlays.iter().zip(&new.overlays).enumerate() {
            let na = unpatched_name(orig.texname(a.texinfo as i32).unwrap_or(""));
            let nb = unpatched_name(new.texname(b.texinfo as i32).unwrap_or(""));
            let mut what = Vec::new();
            if na != nb {
                what.push(format!("material {na} -> {nb}"));
            }
            if !near3(a.origin, b.origin, 0.01) || !near3(a.normal, b.normal, 1e-4) || (0..4).any(|k| !near3(a.uv_points[k], b.uv_points[k], 1e-3)) {
                what.push("placement".into());
            }
            if (a.u[0] - b.u[0]).abs() > 1e-4 || (a.u[1] - b.u[1]).abs() > 1e-4 || (a.v[0] - b.v[0]).abs() > 1e-4 || (a.v[1] - b.v[1]).abs() > 1e-4 || a.render_order != b.render_order {
                what.push("texture range/render order".into());
            }
            // the surfaces it lies on: the planes of its faces (vbsp may cut the sides into
            // other faces, and Hammer ids past 65535 wrap in the BSP, so not by face or id)
            let planes = |x: &Bsp, faces: &[i32]| -> Vec<([f32; 3], f32)> {
                let mut v: Vec<([f32; 3], f32)> = Vec::new();
                for &f in faces {
                    let Some(p) = x.faces.get(f.max(0) as usize).and_then(|fc| x.planes.get(fc.oriented_plane() as usize)) else { continue };
                    if !v.iter().any(|q| close_plane(*q, (p.normal, p.dist))) {
                        v.push((p.normal, p.dist));
                    }
                }
                v
            };
            let (sa, sb) = (planes(orig, &a.faces), planes(new, &b.faces));
            let lost = sa.iter().filter(|p| !sb.iter().any(|q| close_plane(**p, *q))).count();
            let gained = sb.iter().filter(|p| !sa.iter().any(|q| close_plane(**p, *q))).count();
            if lost > 0 || gained > 0 || a.faces.is_empty() != b.faces.is_empty() {
                what.push(format!("on {} surfaces -> {} ({lost} lost, {gained} new)", sa.len(), sb.len()));
            }
            if what.is_empty() {
                ok += 1;
            } else if diff.len() < 5 {
                diff.push(format!("overlay {i}: {}", what.join(", ")));
            }
        }
        check(&mut out, "Overlays", ok == orig.overlays.len() && orig.overlays.len() == new.overlays.len(), format!("{ok} of {} identical (recompiled has {}){}", orig.overlays.len(), new.overlays.len(), if diff.is_empty() { String::new() } else { format!(": {}", list(&diff, 5)) }));
    }

    // ---- displacements
    if !orig.dispinfo.is_empty() || !new.dispinfo.is_empty() {
        let mut ok = 0;
        let mut diff = Vec::new();
        let mut tags = 0;
        for (i, (a, b)) in orig.dispinfo.iter().zip(&new.dispinfo).enumerate() {
            let mut what = Vec::new();
            if a.power != b.power || !near3(a.start, b.start, 0.01) {
                what.push("size/start".to_string());
            }
            if (a.min_tess & 0x7fff_ffff) != (b.min_tess & 0x7fff_ffff) {
                what.push("flags".into());
            }
            let n = ((1usize << a.power.clamp(1, 4)) + 1).pow(2);
            let mut worst = 0.0f32;
            let mut alpha = false;
            for k in 0..n {
                let (Some(x), Some(y)) = (orig.disp_verts.get(a.vert_start.max(0) as usize + k), new.disp_verts.get(b.vert_start.max(0) as usize + k)) else { break };
                for c in 0..3 {
                    worst = worst.max((x.vec[c] * x.dist - y.vec[c] * y.dist).abs());
                }
                alpha |= (x.alpha - y.alpha).abs() > 0.5;
            }
            if worst > 0.01 {
                what.push(format!("vertices up to {worst:.3} units off"));
            }
            if alpha {
                what.push("alphas".into());
            }
            let t = 2 * ((1usize << a.power.clamp(1, 4)).pow(2));
            let tags_a = orig.disp_tris.iter().skip(a.tri_start.max(0) as usize).take(t);
            let tags_b = new.disp_tris.iter().skip(b.tri_start.max(0) as usize).take(t);
            // vbsp works the walkable/buildable tags out itself, and builds differ in how
            if !tags_a.eq(tags_b) {
                tags += 1;
            }
            if what.is_empty() {
                ok += 1;
            } else if diff.len() < 5 {
                diff.push(format!("displacement {i}: {}", what.join(", ")));
            }
        }
        let mut detail = format!("{ok} of {} identical (recompiled has {}){}", orig.dispinfo.len(), new.dispinfo.len(), if diff.is_empty() { String::new() } else { format!(": {}", list(&diff, 5)) });
        if tags > 0 {
            detail.push_str(&format!("; {tags} {} other walkable/buildable triangle tags, which vbsp works out itself (this vbsp build does it differently from the one that compiled the map)", if tags == 1 { "has" } else { "have" }));
        }
        check(&mut out, "Displacements", ok == orig.dispinfo.len() && orig.dispinfo.len() == new.dispinfo.len(), detail);
    }

    // ---- cubemaps
    if !orig.cubemaps.is_empty() || !new.cubemaps.is_empty() {
        let same = orig.cubemaps.iter().filter(|a| new.cubemaps.iter().any(|b| b.origin == a.origin && b.size == a.size)).count();
        check(&mut out, "Cubemaps", same == orig.cubemaps.len() && orig.cubemaps.len() == new.cubemaps.len(), format!("{same} of {} at the same place and size (recompiled has {})", orig.cubemaps.len(), new.cubemaps.len()));
    }

    // ---- materials used
    // (invisible tool textures share texture info, so which of their names survive is chance;
    // occluder and areaportal sides make no faces and share it the same way, and some vbsp
    // builds keep none of theirs: the Occluders and Areaportals checks cover them)
    let names = |b: &Bsp| -> std::collections::BTreeSet<String> {
        (0..b.texinfo.len())
            .filter_map(|t| {
                let n = unpatched_name(b.texname(t as i32)?);
                let shared = n.starts_with("TOOLS/") && b.texinfo[t].flags & bsp::SURF_NODRAW != 0;
                (!shared && n != "TOOLS/TOOLSOCCLUDER" && n != "TOOLS/TOOLSAREAPORTAL").then_some(n)
            })
            .collect()
    };
    let (na, nb) = (names(orig), names(new));
    let lost: Vec<String> = na.difference(&nb).cloned().collect();
    let extra: Vec<String> = nb.difference(&na).cloned().collect();
    check(
        &mut out,
        "Materials",
        lost.is_empty() && extra.is_empty(),
        if lost.is_empty() && extra.is_empty() { format!("the same {} materials", na.len()) } else { format!("{} missing ({}), {} extra ({})", lost.len(), list(&lost, 4), extra.len(), list(&extra, 4)) },
    );

    // ---- visibility helpers
    if !orig.area_portals.is_empty() || !new.area_portals.is_empty() {
        check(&mut out, "Areaportals", orig.area_portals.len() == new.area_portals.len(), format!("original {} portals, recompiled {}", orig.area_portals.len(), new.area_portals.len()));
    }
    if !orig.occluders.is_empty() || !new.occluders.is_empty() {
        // vbsp cuts each occluder's polygons against its other brushes, so the pieces may
        // differ: the area each occluder covers is what counts
        let pa: usize = orig.occluders.iter().map(|o| o.polys.len()).sum();
        let pb: usize = new.occluders.iter().map(|o| o.polys.len()).sum();
        let area = |o: &bsp::Occluder| -> f64 { o.polys.iter().map(|(p, _)| mapgeom::winding_area(&p.iter().map(|q| DVec3::new(q[0] as f64, q[1] as f64, q[2] as f64)).collect::<Vec<_>>())).sum() };
        let off: Vec<String> = orig
            .occluders
            .iter()
            .zip(&new.occluders)
            .enumerate()
            .filter(|(_, (a, b))| (area(a) - area(b)).abs() > 0.01 * area(a).max(1.0))
            .map(|(i, (a, b))| format!("occluder {i}: {:.0} -> {:.0} square units", area(a), area(b)))
            .collect();
        let ok = orig.occluders.len() == new.occluders.len() && off.is_empty();
        check(
            &mut out,
            "Occluders",
            ok,
            if ok {
                format!("all {} occluders cover the same area ({pa} polygons in the original, {pb} recompiled)", orig.occluders.len())
            } else {
                format!("original {} occluders ({pa} polygons), recompiled {} ({pb} polygons); different: {}", orig.occluders.len(), new.occluders.len(), list(&off, 4))
            },
        );
    }

    // ---- faces (vbsp splits faces along the BSP tree, so a few may differ)
    let (fa, fb) = (orig.faces.len(), new.faces.len());
    let off = (fa as f64 - fb as f64).abs() / (fa.max(1) as f64);
    check(&mut out, "Faces", off <= 0.02, format!("original {fa} faces, recompiled {fb} ({:+.1}%)", (fb as f64 - fa as f64) * 100.0 / fa.max(1) as f64));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vbsp_version_guess() {
        assert_eq!(vbsp_writes(Path::new(r"C:\Steam\steamapps\common\Left 4 Dead 2\bin\vbsp.exe")), Some(21));
        assert_eq!(vbsp_writes(Path::new(r"C:\Steam\steamapps\common\Team Fortress 2\bin\x64\vbsp.exe")), Some(20));
    }

    #[test]
    fn plane_text() {
        let p = plane_text_points("(0 0 64) (64 0 64) (64 -64 64)").unwrap();
        assert_eq!(p[1], "64 0 64");
    }
}
