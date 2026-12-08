//! Map decompiler runs on real maps (ignored: they need game files).
//!
//! GS_BSP=<file.bsp> [GS_OUT=<folder>] cargo test --release --test map_decompile -- --ignored --nocapture

use golden_stunstick::mapdecompile::{MapDecompileOptions, MapSource, decompile_map};
use std::path::PathBuf;

fn out_dir() -> PathBuf {
    std::env::var("GS_OUT").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("gs_map_decompile"))
}

#[test]
#[ignore = "needs a BSP: GS_BSP=<file.bsp>"]
fn decompile_one() {
    let Ok(path) = std::env::var("GS_BSP") else { return };
    let src = MapSource::Disk(PathBuf::from(&path));
    let input = src.load(None).unwrap();
    let opts = MapDecompileOptions { extract_pak: std::env::var("GS_PAK").is_ok(), ..Default::default() };
    let mut log = |s: String| println!("{s}");
    let r = decompile_map(&input, &out_dir(), &opts, None, &mut log).unwrap();
    println!("{:#?}", r.stats);
    for n in &r.notes {
        println!("note: {n}");
    }
    for w in r.warnings.iter().take(30) {
        println!("warning: {w}");
    }
    let inexact: Vec<_> = r.brushes.iter().filter(|b| b.inexact > 0).take(10).collect();
    for b in inexact {
        println!("inexact brush {:?} ({}) kinds {:?}", b.bsp_brush, b.owner, b.kinds);
    }
    println!("{:.2}s", r.seconds);
}

/// Decompile, self-check, recompile with vbsp and compare with the original:
/// GS_BSP=<file.bsp> GS_VBSP=<vbsp.exe> GS_GAMEINFO=<gameinfo.txt>
#[test]
#[ignore = "needs a BSP, vbsp.exe and a gameinfo.txt"]
fn round_trip() {
    use golden_stunstick::formats::bsp::Bsp;
    use golden_stunstick::gamefs::GameFs;
    use golden_stunstick::mapverify;
    let (Ok(path), Ok(vbsp), Ok(gi)) = (std::env::var("GS_BSP"), std::env::var("GS_VBSP"), std::env::var("GS_GAMEINFO")) else { return };
    let fs = GameFs::mount(std::path::Path::new(&gi), None).unwrap();
    let input = MapSource::Disk(PathBuf::from(&path)).load(None).unwrap();
    let mut log = |s: String| println!("{s}");
    let opts = MapDecompileOptions { reference: std::env::var("GS_REF").ok().map(PathBuf::from), ..Default::default() };
    let r = decompile_map(&input, &out_dir(), &opts, Some(&fs), &mut log).unwrap();
    let orig = Bsp::parse(&input.data).unwrap();
    println!("--- self-check");
    for c in mapverify::self_check(&orig, &r) {
        println!("[{}] {}: {}", if c.ok { "ok" } else { "FAIL" }, c.category, c.detail);
    }
    let work = out_dir().join("_gs_mapverify");
    let rc = mapverify::recompile(&r.vmf_path, &input.name, &orig, std::path::Path::new(&vbsp), Some(&fs), &work, &mut log).unwrap();
    println!("--- recompiled in {:.1}s (leaked: {})", rc.seconds, rc.leaked);
    let sides = mapverify::VmfSides::read(&r);
    for c in mapverify::compare(&orig, &rc.bsp, sides.as_ref(), &rc.lines) {
        println!("[{}] {}: {}", if c.ok { "ok" } else { "FAIL" }, c.category, c.detail);
    }
}

/// Compare two VMFs (GS_VMF_A original, GS_VMF_B decompiled): solids by their planes as
/// vbsp computes them, sides by material and texture axes.
#[test]
#[ignore = "needs two VMFs: GS_VMF_A, GS_VMF_B"]
fn compare_vmfs() {
    use golden_stunstick::formats::vmf::{self, Block};
    use golden_stunstick::mapgeom::{same_plane, vbsp_side_plane};
    let (Ok(a), Ok(b)) = (std::env::var("GS_VMF_A"), std::env::var("GS_VMF_B")) else { return };
    let load = |p: &str| vmf::parse(&std::fs::read_to_string(p).unwrap());
    let (a, b) = (load(&a), load(&b));
    type Side = (([f32; 3], f32), String, String, String, String);
    fn solids(blocks: &[Block]) -> Vec<(String, Vec<Side>)> {
        let mut out = Vec::new();
        let visit = |owner: &str, origin: [f32; 3], blk: &Block, out: &mut Vec<(String, Vec<Side>)>| {
            for s in blk.blocks("solid") {
                let mut sides = Vec::new();
                for side in s.blocks("side") {
                    let p = side.get("plane").unwrap_or("");
                    let pts: Vec<String> = p.split(')').map(|t| t.trim().trim_start_matches('(').trim().to_string()).filter(|t| !t.is_empty()).collect();
                    if pts.len() != 3 {
                        continue;
                    }
                    let Some(pl) = vbsp_side_plane(&[pts[0].clone(), pts[1].clone(), pts[2].clone()], origin) else { continue };
                    sides.push((pl, side.get("material").unwrap_or("").to_ascii_uppercase(), side.get("uaxis").unwrap_or("").to_string(), side.get("vaxis").unwrap_or("").to_string(), side.get("lightmapscale").unwrap_or("").to_string()));
                }
                out.push((owner.to_string(), sides));
            }
        };
        for blk in blocks {
            if blk.name == "world" {
                visit("worldspawn", [0.0; 3], blk, &mut out);
            } else if blk.name == "entity" {
                let origin = blk.get("origin").and_then(golden_stunstick::formats::bsp::parse_vec3).unwrap_or([0.0; 3]);
                let _ = origin;
                visit(blk.get("classname").unwrap_or(""), [0.0; 3], blk, &mut out);
            }
        }
        out
    }
    let (sa, sb) = (solids(&a), solids(&b));
    println!("solids: original {} decompiled {}", sa.len(), sb.len());
    let mut used = vec![false; sb.len()];
    let (mut found, mut tex_diff, mut owner_diff, mut degenerate) = (0, 0, 0, 0);
    for (owner, sides) in &sa {
        let m = sb.iter().enumerate().position(|(j, (_, s2))| !used[j] && s2.len() == sides.len() && sides.iter().all(|x| s2.iter().any(|y| same_plane(x.0, y.0))));
        match m {
            Some(j) => {
                used[j] = true;
                found += 1;
                if &sb[j].0 != owner {
                    owner_diff += 1;
                    if owner_diff <= 5 {
                        println!("owner differs: {owner} -> {}", sb[j].0);
                    }
                }
                for x in sides {
                    let y = sb[j].1.iter().find(|y| same_plane(x.0, y.0)).unwrap();
                    // vbsp replaces texture axes that lie along the face normal
                    let n = x.0.0;
                    let along = |a: &str| {
                        let v: Vec<f64> = a.replace(['[', ']'], " ").split_whitespace().filter_map(|t| t.parse().ok()).collect();
                        v.len() == 5 && (v[0] * n[0] as f64 + v[1] * n[1] as f64 + v[2] * n[2] as f64).abs() > 0.99
                    };
                    if along(&x.2) || along(&x.3) {
                        degenerate += 1;
                        continue;
                    }
                    if x.1 != y.1 || x.4 != y.4 || !axes_close(&x.2, &y.2) || !axes_close(&x.3, &y.3) {
                        tex_diff += 1;
                        if tex_diff <= 8 {
                            println!("side differs: {:?}\n   vs       {:?}", (&x.1, &x.2, &x.3, &x.4), (&y.1, &y.2, &y.3, &y.4));
                        }
                    }
                }
            }
            None => {
                if sa.len() - found < 1000 {
                    println!("not found: {owner} {:?}", sides.iter().map(|s| s.0).collect::<Vec<_>>());
                }
            }
        }
    }
    println!("matched {found}/{} solids, {tex_diff} sides with different texturing ({degenerate} original sides had axes along the normal), {owner_diff} with a different owner", sa.len());
}

fn axes_close(a: &str, b: &str) -> bool {
    let nums = |s: &str| -> Vec<f64> { s.replace(['[', ']'], " ").split_whitespace().filter_map(|t| t.parse().ok()).collect() };
    let (x, y) = (nums(a), nums(b));
    if x.len() != 5 || y.len() != 5 {
        return false;
    }
    // compare the texel vectors (axis / scale) and the shift
    let tx: Vec<f64> = (0..3).map(|k| x[k] / x[4]).collect();
    let ty: Vec<f64> = (0..3).map(|k| y[k] / y[4]).collect();
    (0..3).all(|k| (tx[k] - ty[k]).abs() < 1e-3) && (x[3] - y[3]).abs() < 0.01
}

/// What became of some brushes of one BSP in another: GS_BSP_A, GS_BSP_B, GS_BRUSHES=1,2,3
#[test]
#[ignore = "needs two BSPs: GS_BSP_A, GS_BSP_B, GS_BRUSHES"]
fn brush_near() {
    use golden_stunstick::formats::bsp::Bsp;
    use golden_stunstick::mapdecompile::{brush_bounds, brush_sides};
    let (Ok(a), Ok(b), Ok(list)) = (std::env::var("GS_BSP_A"), std::env::var("GS_BSP_B"), std::env::var("GS_BRUSHES")) else { return };
    let a = Bsp::parse(&std::fs::read(a).unwrap()).unwrap();
    let b = Bsp::parse(&std::fs::read(b).unwrap()).unwrap();
    let describe = |x: &Bsp, i: usize| -> String {
        let br = x.brushes[i];
        let s: Vec<String> = (0..br.num_sides.max(0) as usize)
            .map(|k| x.brush_sides[br.first_side as usize + k])
            .map(|s| {
                let p = x.planes[s.plane as usize];
                format!("({:?} {:?} {:?} {:?}) plane {} {}{}", p.normal[0], p.normal[1], p.normal[2], p.dist, s.plane, x.texname(s.texinfo as i32).unwrap_or("-"), if s.bevel { " BEVEL" } else { "" })
            })
            .collect();
        format!("contents {:#x}, {} sides ({} without bevels):\n      {}", br.contents, s.len(), brush_sides(x, i).len(), s.join("\n      "))
    };
    let bb: Vec<_> = (0..b.brushes.len()).map(|j| brush_bounds(&b, j)).collect();
    for i in list.split(',').filter_map(|s| s.trim().parse::<usize>().ok()) {
        let Some((lo, hi)) = brush_bounds(&a, i) else {
            println!("A brush {i}: no volume");
            continue;
        };
        println!("A brush {i} ({:.1} {:.1} {:.1})-({:.1} {:.1} {:.1}) {}", lo.x, lo.y, lo.z, hi.x, hi.y, hi.z, describe(&a, i));
        for (j, r) in bb.iter().enumerate() {
            let Some((l2, h2)) = r else { continue };
            if (lo - *l2).abs().max_element() < 8.0 && (hi - *h2).abs().max_element() < 8.0 {
                println!("   B brush {j} ({:.1} {:.1} {:.1})-({:.1} {:.1} {:.1}) {}", l2.x, l2.y, l2.z, h2.x, h2.y, h2.z, describe(&b, j));
            }
        }
    }
}

/// How the decompiled func_detail entities line up with the original VMF's (GS_BSP, GS_VMF):
/// brush order, side ids and contact at every boundary between neighbouring detail brushes.
#[test]
#[ignore = "needs a BSP and the VMF it was compiled from: GS_BSP, GS_VMF"]
fn detail_truth() {
    use golden_stunstick::formats::bsp::Bsp;
    use golden_stunstick::formats::vmf::{self, Block};
    use golden_stunstick::mapdecompile::brush_bounds;
    use std::collections::HashMap;
    let (Ok(bp), Ok(vp)) = (std::env::var("GS_BSP"), std::env::var("GS_VMF")) else { return };
    let orig = vmf::parse(&std::fs::read_to_string(&vp).unwrap());
    // original: side id (as the BSP stores it) -> entity
    let mut side_ent: HashMap<u16, usize> = HashMap::new();
    let mut classes: Vec<String> = vec!["worldspawn".into()];
    let mut dups = 0;
    fn solids<'a>(b: &'a Block, out: &mut Vec<&'a Block>) {
        for c in &b.children {
            if c.name.eq_ignore_ascii_case("solid") {
                out.push(c);
            } else if c.name.eq_ignore_ascii_case("hidden") {
                solids(c, out);
            }
        }
    }
    let mut ents: Vec<&Block> = Vec::new();
    for b in &orig {
        if b.name.eq_ignore_ascii_case("entity") {
            ents.push(b);
        } else if b.name.eq_ignore_ascii_case("hidden") {
            ents.extend(b.blocks("entity"));
        }
    }
    let mut add = |s: &Block, e: usize, side_ent: &mut HashMap<u16, usize>| {
        for side in s.blocks("side") {
            let id: u32 = side.get("id").and_then(|x| x.parse().ok()).unwrap_or(0);
            if side_ent.insert(id as u16, e).is_some_and(|o| o != e) {
                dups += 1;
            }
        }
    };
    for w in orig.iter().filter(|b| b.name.eq_ignore_ascii_case("world")) {
        let mut v = Vec::new();
        solids(w, &mut v);
        for s in v {
            add(s, 0, &mut side_ent);
        }
    }
    let mut orig_detail = 0;
    let mut orig_detail_brushes = 0;
    for e in &ents {
        classes.push(e.get("classname").unwrap_or("").to_string());
        let idx = classes.len() - 1;
        let mut v = Vec::new();
        solids(e, &mut v);
        if classes[idx] == "func_detail" {
            orig_detail += 1;
            orig_detail_brushes += v.len();
        }
        for s in v {
            add(s, idx, &mut side_ent);
        }
    }
    let input = MapSource::Disk(PathBuf::from(&bp)).load(None).unwrap();
    let bsp = Bsp::parse(&input.data).unwrap();
    let mut sink = |_: String| {};
    let r = decompile_map(&input, &out_dir(), &MapDecompileOptions::default(), None, &mut sink).unwrap();
    let dec = vmf::parse(&std::fs::read_to_string(&r.vmf_path).unwrap());
    let solid_brush: HashMap<u32, usize> = r.brushes.iter().filter_map(|b| Some((b.solid_id, b.bsp_brush?))).collect();
    // (bsp brush, our entity, original entity, side ids)
    let mut rows: Vec<(usize, usize, Option<usize>, Vec<u16>)> = Vec::new();
    let mut our = 0;
    for e in dec.iter().filter(|b| b.name == "entity" && b.get("classname") == Some("func_detail")) {
        our += 1;
        for s in e.blocks("solid") {
            let sid: u32 = s.get("id").unwrap().parse().unwrap();
            let Some(&bi) = solid_brush.get(&sid) else { continue };
            let ids: Vec<u16> = s.blocks("side").filter_map(|x| x.get("id")?.parse::<u32>().ok()).map(|x| x as u16).collect();
            let mut votes: HashMap<usize, usize> = HashMap::new();
            for i in &ids {
                if let Some(&e) = side_ent.get(i) {
                    *votes.entry(e).or_default() += 1;
                }
            }
            let truth = votes.into_iter().max_by_key(|x| x.1).map(|x| x.0);
            rows.push((bi, our, truth, ids));
        }
    }
    rows.sort_by_key(|x| x.0);
    if std::env::var("GS_ROWS").is_ok() {
        for x in &rows {
            let (lo, hi) = brush_bounds(&bsp, x.0).unwrap_or_default();
            println!("brush {} ours {} orig {:?} ids {:?} ({:.0} {:.0} {:.0})-({:.0} {:.0} {:.0})", x.0, x.1, x.2, x.3, lo.x, lo.y, lo.z, hi.x, hi.y, hi.z);
        }
    }
    println!("original: {orig_detail} func_detail with {orig_detail_brushes} brushes ({dups} side ids shared); decompiled: {our} func_detail with {} brushes", rows.len());
    let unknown = rows.iter().filter(|x| x.2.is_none()).count();
    let not_detail = rows.iter().filter(|x| x.2.is_some_and(|e| classes[e] != "func_detail")).count();
    println!("brushes with no original side id: {unknown}; from a non-func_detail original entity: {not_detail}");
    // contiguity of the original entities in the BSP order
    let mut runs: HashMap<usize, usize> = HashMap::new();
    for (k, x) in rows.iter().enumerate() {
        if let Some(e) = x.2 {
            if k == 0 || rows[k - 1].2 != Some(e) {
                *runs.entry(e).or_default() += 1;
            }
        }
    }
    let split = runs.values().filter(|&&n| n > 1).count();
    println!("original entities split across non-adjacent BSP runs: {split}");
    // boundary statistics
    let bb: HashMap<usize, (glam::DVec3, glam::DVec3)> = rows.iter().filter_map(|x| Some((x.0, brush_bounds(&bsp, x.0)?))).collect();
    let touch = |a: usize, b: usize| {
        let (Some(x), Some(y)) = (bb.get(&a), bb.get(&b)) else { return false };
        x.0.x <= y.1.x + 0.1 && y.0.x <= x.1.x + 0.1 && x.0.y <= y.1.y + 0.1 && y.0.y <= x.1.y + 0.1 && x.0.z <= y.1.z + 0.1 && y.0.z <= x.1.z + 0.1
    };
    let max_face_id = bsp.face_ids.iter().copied().max().unwrap_or(0) as usize + 1;
    let mut tab: HashMap<(bool, bool, bool), usize> = HashMap::new();
    let mut gaps: HashMap<(bool, i32), usize> = HashMap::new();
    for w in rows.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        let (Some(ta), Some(tb)) = (a.2, b.2) else { continue };
        let truth_same = ta == tb;
        let our_same = a.1 == b.1;
        *tab.entry((truth_same, our_same, touch(a.0, b.0))).or_default() += 1;
        // only ids the BSP kept (the decompiler numbers hidden sides after the largest)
        let real = |v: &Vec<u16>| v.iter().copied().filter(|&i| (i as usize) < max_face_id).collect::<Vec<_>>();
        let (ra, rb) = (real(&a.3), real(&b.3));
        if ra.is_empty() || rb.is_empty() {
            *gaps.entry((truth_same, 9999)).or_default() += 1;
            continue;
        }
        let amax = *ra.iter().max().unwrap() as i32;
        let bmin = *rb.iter().min().unwrap() as i32;
        let g = bmin - amax;
        // ids between the two solids' blocks, if each solid's sides were numbered in a row
        let (na, nb) = (a.3.len() as i32, b.3.len() as i32);
        let (amin, bmax) = (*ra.iter().min().unwrap() as i32, *rb.iter().max().unwrap() as i32);
        let hi = bmin - amax - 1;
        let lo = (bmax - nb + 1) - (amin + na - 1) - 1;
        let bucket = if g < 0 { -1 } else if hi > 64 { 1000 } else if lo == hi { 100 + lo } else { 200 + lo.max(0) * 10 + (hi - lo.max(0)).min(9) };
        *gaps.entry((truth_same, bucket)).or_default() += 1;
    }
    // candidate joining rules: errors over all neighbouring pairs
    // (g, lo, hi) for each pair, and the map's numbering: 0 ids between the solids of one
    // entity (Hammer: sides have a counter of their own) or 1 (one counter for everything)
    let real = |v: &Vec<u16>| v.iter().copied().filter(|&i| (i as usize) < max_face_id).collect::<Vec<_>>();
    let feat = |a: &(usize, usize, Option<usize>, Vec<u16>), b: &(usize, usize, Option<usize>, Vec<u16>)| -> (i32, i32, i32) {
        let (ra, rb) = (real(&a.3), real(&b.3));
        if ra.is_empty() || rb.is_empty() {
            return (100000, 100000, 100000);
        }
        let (amin, amax) = (*ra.iter().min().unwrap() as i32, *ra.iter().max().unwrap() as i32);
        let (bmin, bmax) = (*rb.iter().min().unwrap() as i32, *rb.iter().max().unwrap() as i32);
        let (na, nb) = (a.3.len() as i32, b.3.len() as i32);
        (bmin - amax, (bmax - nb + 1) - (amin + na - 1) - 1, bmin - amax - 1)
    };
    let (mut e0, mut e1) = (0, 0);
    for w in rows.windows(2) {
        let (_, lo, hi) = feat(&w[0], &w[1]);
        if lo == hi && lo == 0 {
            e0 += 1;
        }
        if lo == hi && lo == 1 {
            e1 += 1;
        }
    }
    let s = if e1 > e0 { 1 } else { 0 };
    println!("numbering: {e0} exact 0, {e1} exact 1 -> same-entity gap {s}");
    let rules: Vec<(&str, Box<dyn Fn((i32, i32, i32), bool, bool) -> bool>)> = vec![
        ("current", Box::new(|_, _, ours| ours)),
        ("ids 1..=4 or current", Box::new(|f, _, o| (1..=4).contains(&f.0) || o)),
        ("run+4 or current", Box::new(move |f, _, o| (f.1.max(0) <= s && s <= f.2 && f.2 <= s + 4) || o)),
        ("run+8 or current", Box::new(move |f, _, o| (f.1.max(0) <= s && s <= f.2 && f.2 <= s + 8) || o)),
        ("run+4 or (current and not exact other)", Box::new(move |f, _, o| (f.1.max(0) <= s && s <= f.2 && f.2 <= s + 4) || (o && !(f.1 == f.2 && f.1 > s && f.1 <= s + 2)))),
        ("run+4 or touch", Box::new(move |f, t, _| (f.1.max(0) <= s && s <= f.2 && f.2 <= s + 4) || t)),
    ];
    let mut errs = vec![0usize; rules.len()];
    let mut pairs = 0;
    for w in rows.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        let (Some(ta), Some(tb)) = (a.2, b.2) else { continue };
        let f3 = feat(a, b);
        pairs += 1;
        for (k, (_, f)) in rules.iter().enumerate() {
            if f(f3, touch(a.0, b.0), a.1 == b.1) != (ta == tb) {
                errs[k] += 1;
            }
        }
    }
    for (k, (n, _)) in rules.iter().enumerate() {
        println!("rule {n}: {} wrong of {pairs}", errs[k]);
    }
    let mut t: Vec<_> = tab.into_iter().collect();
    t.sort();
    for ((ts, os, tc), n) in t {
        println!("truth {} ours {} touching {tc}: {n}", if ts { "same" } else { "split" }, if os { "same" } else { "split" });
    }
    let mut g: Vec<_> = gaps.into_iter().collect();
    g.sort();
    for ((ts, b), n) in g {
        println!("truth {} side id gap bucket {b}: {n}", if ts { "same" } else { "split" });
    }
}

/// What two BSPs have at a point (GS_BSP_A, GS_BSP_B, GS_POINT="x y z"): the world leaf and
/// the brushes holding the point.
#[test]
#[ignore = "needs two BSPs and a point: GS_BSP_A, GS_BSP_B, GS_POINT"]
fn point_probe() {
    use golden_stunstick::formats::bsp::Bsp;
    use golden_stunstick::mapdecompile::brush_sides;
    let (Ok(a), Ok(b), Ok(p)) = (std::env::var("GS_BSP_A"), std::env::var("GS_BSP_B"), std::env::var("GS_POINT")) else { return };
    let p: Vec<f32> = p.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    for (label, path) in [("A", a), ("B", b)] {
        let x = Bsp::parse(&std::fs::read(path).unwrap()).unwrap();
        let mut n = x.models[0].headnode;
        while n >= 0 {
            let node = x.nodes[n as usize];
            let pl = x.planes[node.plane as usize];
            let d = pl.normal[0] * p[0] + pl.normal[1] * p[1] + pl.normal[2] * p[2] - pl.dist;
            n = node.children[if d >= 0.0 { 0 } else { 1 }];
        }
        let leaf = x.leafs[(-1 - n) as usize];
        println!("{label}: leaf {} contents {:#x}", -1 - n, leaf.contents);
        for bi in 0..x.brushes.len() {
            let inside = brush_sides(&x, bi).iter().all(|&(pl, _)| {
                let q = x.planes[pl as usize];
                q.normal[0] * p[0] + q.normal[1] * p[1] + q.normal[2] * p[2] - q.dist <= 0.01
            });
            if inside {
                let names: Vec<String> = brush_sides(&x, bi).iter().map(|&(_, t)| x.texname(t as i32).unwrap_or("-").to_string()).collect();
                println!("  brush {bi} contents {:#x} {:?}", x.brushes[bi].contents, names);
            }
        }
    }
}

/// A model's bounds and whether it has a collision model (GS_GAMEINFO, GS_MODEL).
#[test]
#[ignore = "needs a gameinfo.txt and a model path: GS_GAMEINFO, GS_MODEL"]
fn model_bounds() {
    use golden_stunstick::formats::mdl::Mdl;
    use golden_stunstick::gamefs::GameFs;
    let (Ok(gi), Ok(m)) = (std::env::var("GS_GAMEINFO"), std::env::var("GS_MODEL")) else { return };
    let fs = GameFs::mount(std::path::Path::new(&gi), None).unwrap();
    let data = fs.read(&m).expect("model not found");
    let mdl = Mdl::parse(data).unwrap();
    println!("hull {:?} {:?} view {:?} {:?} phy {}", mdl.hull_min, mdl.hull_max, mdl.view_bbmin, mdl.view_bbmax, fs.exists(&m.replace(".mdl", ".phy")));
}

/// The entities of a BSP in order (class, model, name): GS_BSP
#[test]
#[ignore = "needs a BSP: GS_BSP"]
fn entity_list() {
    use golden_stunstick::formats::bsp::Bsp;
    let Ok(p) = std::env::var("GS_BSP") else { return };
    let b = Bsp::parse(&std::fs::read(p).unwrap()).unwrap();
    let range: Vec<usize> = std::env::var("GS_ENT_RANGE").ok().map(|r| r.split('-').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default();
    let name = std::env::var("GS_ENT_NAME").ok();
    for (i, e) in b.entities.iter().enumerate() {
        let c = e.classname();
        if let Some(n) = &name {
            if e.get("targetname") == Some(n.as_str()) {
                println!("{i} {:?}", e.kv);
            }
            continue;
        }
        let in_range = range.len() == 2 && (range[0]..=range[1]).contains(&i);
        if in_range || c.starts_with("func_") || c.starts_with("trigger_") || e.get("model").is_some_and(|m| m.starts_with('*')) {
            println!("{i} {c} {} {}", e.get("model").unwrap_or("-"), e.get("targetname").unwrap_or(""));
        }
    }
}

/// A text file of the mounted game, and the BSP's pakfile copy if it has one
/// (GS_GAMEINFO, GS_FILE, optional GS_BSP)
#[test]
#[ignore = "needs a gameinfo.txt and a file: GS_GAMEINFO, GS_FILE"]
fn game_file() {
    use golden_stunstick::formats::bsp::Bsp;
    use golden_stunstick::gamefs::GameFs;
    let (Ok(gi), Ok(f)) = (std::env::var("GS_GAMEINFO"), std::env::var("GS_FILE")) else { return };
    let fs = GameFs::mount(std::path::Path::new(&gi), None).unwrap();
    match fs.read(&f) {
        Some(d) => println!("--- game: {f}\n{}", String::from_utf8_lossy(&d)),
        None => println!("--- game: {f} not found"),
    }
    if let Ok(b) = std::env::var("GS_BSP") {
        let b = Bsp::parse(&std::fs::read(b).unwrap()).unwrap();
        let want = f.replace('\\', "/").to_ascii_lowercase();
        for e in b.pak.entries.iter().filter(|e| e.name.to_ascii_lowercase() == want) {
            println!("--- pakfile: {}\n{}", e.name, String::from_utf8_lossy(&b.pak.read(e).unwrap()));
        }
    }
}

/// Brushes in BSP order around the models: which model's tree has each, its bounds, contents
/// and materials (GS_BSP, optional GS_MODELS=12,13 to show only brushes near those models'
/// brushes)
#[test]
#[ignore = "needs a BSP: GS_BSP"]
fn model_brush_list() {
    use golden_stunstick::formats::bsp::Bsp;
    use golden_stunstick::mapdecompile::{brush_bounds, brush_sides};
    let Ok(p) = std::env::var("GS_BSP") else { return };
    let b = Bsp::parse(&std::fs::read(p).unwrap()).unwrap();
    let mut tree = vec![usize::MAX; b.brushes.len()];
    for m in 0..b.models.len() {
        for i in b.model_brushes(m) {
            if tree[i] == usize::MAX {
                tree[i] = m;
            }
        }
    }
    for (m, md) in b.models.iter().enumerate() {
        println!("model *{m} bounds {:?} {:?}", md.mins, md.maxs);
    }
    for (k, o) in b.occluders.iter().enumerate() {
        for (pts, pl) in &o.polys {
            let lo = pts.iter().fold([f32::MAX; 3], |a, p| [a[0].min(p[0]), a[1].min(p[1]), a[2].min(p[2])]);
            let hi = pts.iter().fold([f32::MIN; 3], |a, p| [a[0].max(p[0]), a[1].max(p[1]), a[2].max(p[2])]);
            let q = b.planes[(*pl).max(0) as usize];
            println!("occluder {k} flags {:#x} poly {} pts ({:.0} {:.0} {:.0})-({:.0} {:.0} {:.0}) plane {:?} {}", o.flags, pts.len(), lo[0], lo[1], lo[2], hi[0], hi[1], hi[2], q.normal, q.dist);
        }
    }
    let models: Vec<usize> = std::env::var("GS_MODELS").ok().map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
    let first = tree.iter().position(|&t| models.contains(&t)).unwrap_or(0);
    let last = tree.iter().rposition(|&t| models.contains(&t)).unwrap_or(b.brushes.len() - 1);
    for i in first.saturating_sub(3)..(last + 30).min(b.brushes.len()) {
        let (lo, hi) = brush_bounds(&b, i).unwrap_or_default();
        let mut mats: Vec<String> = brush_sides(&b, i).iter().map(|&(_, t)| b.texname(t as i32).unwrap_or("-").to_string()).collect();
        mats.dedup();
        let t = if tree[i] == usize::MAX { "-".to_string() } else { format!("*{}", tree[i]) };
        println!("brush {i} tree {t} contents {:#x} ({:.0} {:.0} {:.0})-({:.0} {:.0} {:.0}) {:?}", b.brushes[i].contents, lo.x, lo.y, lo.z, hi.x, hi.y, hi.z, mats);
    }
}

/// The files in a BSP's pakfile whose name contains GS_PAK_FILTER (GS_BSP)
#[test]
#[ignore = "needs a BSP: GS_BSP"]
fn pak_list() {
    use golden_stunstick::formats::bsp::Bsp;
    let Ok(p) = std::env::var("GS_BSP") else { return };
    let b = Bsp::parse(&std::fs::read(p).unwrap()).unwrap();
    let f = std::env::var("GS_PAK_FILTER").unwrap_or_default().to_ascii_lowercase();
    let list: Vec<_> = b.pak.entries.iter().filter(|e| e.name.to_ascii_lowercase().contains(&f)).collect();
    println!("pakfile: {} files, {} matching", b.pak.entries.len(), list.len());
    for e in list {
        println!("pak {}", e.name);
    }
}

/// A BSP's static prop lump: version, layout and the first props (GS_BSP, GS_PROPS=n)
#[test]
#[ignore = "needs a BSP: GS_BSP"]
fn prop_list() {
    use golden_stunstick::formats::bsp::Bsp;
    let Ok(p) = std::env::var("GS_BSP") else { return };
    let b = Bsp::parse(&std::fs::read(p).unwrap()).unwrap();
    println!("game lumps: {:?}", b.game_lumps);
    let Some(sp) = &b.static_props else { return };
    let n: usize = std::env::var("GS_PROPS").ok().and_then(|x| x.parse().ok()).unwrap_or(10);
    println!("version {} layout {:?}, {} props", sp.version, sp.layout, sp.props.len());
    let mut flags: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    for p in &sp.props {
        *flags.entry(p.flags).or_default() += 1;
    }
    println!("flags: {:?}", flags.iter().map(|(f, n)| format!("{f:#x} x{n}")).collect::<Vec<_>>());
    for (i, p) in sp.props.iter().take(n).enumerate() {
        println!("{i} {} flags {:#x} lightmap {:?} dx {}-{}", p.model, p.flags, p.lightmap_res, p.min_dx, p.max_dx);
    }
}

/// Every map in a folder (GS_BSP_DIR): no failures, few inexact sides.
#[test]
#[ignore = "needs a folder of BSPs: GS_BSP_DIR=<folder>"]
fn decompile_dir() {
    let Ok(dir) = std::env::var("GS_BSP_DIR") else { return };
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "bsp")).collect();
    files.sort();
    for p in files {
        let input = MapSource::Disk(p.clone()).load(None).unwrap();
        let mut sink = |_: String| {};
        match decompile_map(&input, &out_dir(), &MapDecompileOptions::default(), None, &mut sink) {
            Ok(r) => {
                let s = &r.stats;
                println!(
                    "{}: {:.2}s world {} detail {}/{} ent {} props {} ov {} cube {} disp {} sides {} inexact {} spread {} withfaces {} idskept {} skipped {} warn {}",
                    input.name,
                    r.seconds,
                    s.world_brushes,
                    s.detail_brushes,
                    s.detail_entities,
                    s.entities,
                    s.props,
                    s.overlays,
                    s.cubemaps,
                    s.disp_brushes,
                    s.sides,
                    s.sides_inexact,
                    s.sides_spread,
                    s.sides_with_faces,
                    s.side_ids_kept,
                    s.brushes_skipped,
                    r.warnings.len()
                );
            }
            Err(e) => println!("{}: ERROR {e}", input.name),
        }
    }
}
