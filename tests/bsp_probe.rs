//! Prints what a BSP contains (GS_BSP=<path>): used while building the map decompiler.

use golden_stunstick::formats::bsp::*;
use std::collections::BTreeMap;

/// One line per map of a folder (GS_BSP_DIR): features the decompiler has to handle.
#[test]
#[ignore = "diagnostic: GS_BSP_DIR=<folder> cargo test --test bsp_probe -- --ignored --nocapture"]
fn probe_dir() {
    let Ok(dir) = std::env::var("GS_BSP_DIR") else { return };
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "bsp")).collect();
    files.sort();
    for p in files {
        let data = std::fs::read(&p).unwrap();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let b = match Bsp::parse(&data) {
            Ok(b) => b,
            Err(e) => {
                println!("{name}: ERROR {e}");
                continue;
            }
        };
        let mut owner = vec![usize::MAX; b.brushes.len()];
        for m in 0..b.models.len() {
            for i in b.model_brushes(m) {
                owner[i] = m;
            }
        }
        let orphans = owner.iter().filter(|&&o| o == usize::MAX).count();
        let ent_models: std::collections::BTreeSet<usize> = b.entities.iter().filter_map(|e| e.get("model").and_then(|m| m.strip_prefix('*')).and_then(|m| m.parse().ok())).collect();
        let unused_models: Vec<usize> = (1..b.models.len()).filter(|m| !ent_models.contains(m)).collect();
        let cls = |c: &str| b.entities.iter().filter(|e| e.classname() == c).count();
        let ap = b.brushes.iter().filter(|x| x.contents & CONTENTS_AREAPORTAL != 0).count();
        let lad = b.brushes.iter().filter(|x| x.contents & CONTENTS_LADDER != 0).count();
        let det = b.brushes.iter().filter(|x| x.contents & CONTENTS_DETAIL != 0).count();
        let occ_ents: Vec<String> = b.entities.iter().filter(|e| e.classname() == "func_occluder").take(2).map(|e| format!("{:?}", e.kv.iter().filter(|(k, _)| k == "model" || k == "occludernumber").collect::<Vec<_>>())).collect();
        let props = b.static_props.as_ref().map(|s| format!("v{} {:?} {}", s.version, s.layout, s.props.len())).unwrap_or_default();
        let bevels = b.brush_sides.iter().filter(|s| s.bevel).count();
        let mt: std::collections::BTreeSet<i32> = b.dispinfo.iter().map(|d| d.min_tess).collect();
        println!(
            "{name}: v{} br {} det {det} lad {lad} ap {ap}/{} apents {} occ {}/{} {occ_ents:?} orphans {orphans} unusedmodels {:?} disp {} mintess {mt:?} ov {} wov {} cube {} props [{props}] bevels {bevels} ladders {} visclust {} warn {:?}",
            b.version,
            b.brushes.len(),
            b.area_portals.len(),
            cls("func_areaportal") + cls("func_areaportalwindow"),
            b.occluders.len(),
            cls("func_occluder"),
            unused_models.iter().take(6).collect::<Vec<_>>(),
            b.dispinfo.len(),
            b.overlays.len(),
            b.water_overlays.len(),
            b.cubemaps.len(),
            cls("func_ladder"),
            cls("func_viscluster"),
            b.warnings
        );
    }
}

#[test]
#[ignore = "diagnostic: GS_BSP=<file.bsp> cargo test --test bsp_probe -- --ignored --nocapture"]
fn probe_bsp() {
    let Ok(path) = std::env::var("GS_BSP") else { return };
    let data = std::fs::read(&path).unwrap();
    let t = std::time::Instant::now();
    let b = Bsp::parse(&data).unwrap();
    println!("parsed in {:?}: v{} rev {} l4d2={} compressed={:?}", t.elapsed(), b.version, b.map_revision, b.l4d2, b.compressed);
    println!("planes {} texinfo {} texdata {} faces {} origfaces {} faceids {} models {} brushes {} sides {} leafs {} nodes {}", b.planes.len(), b.texinfo.len(), b.texdata.len(), b.faces.len(), b.orig_faces.len(), b.face_ids.len(), b.models.len(), b.brushes.len(), b.brush_sides.len(), b.leafs.len(), b.nodes.len());
    println!("disp {} dispverts {} disptris {} cubemaps {} overlays {} fades {} levels {} wateroverlays {} occluders {} areaportals {} clipverts {}", b.dispinfo.len(), b.disp_verts.len(), b.disp_tris.len(), b.cubemaps.len(), b.overlays.len(), b.overlay_fades.len(), b.overlay_levels.len(), b.water_overlays.len(), b.occluders.len(), b.area_portals.len(), b.clip_portal_verts.len());
    println!("game lumps {:?}", b.game_lumps);
    if let Some(sp) = &b.static_props {
        println!("static props v{} {:?} count {}", sp.version, sp.layout, sp.props.len());
        for p in sp.props.iter().take(3) {
            println!("  {p:?}");
        }
    }
    println!("pak entries {}; warnings {:?}", b.pak.entries.len(), b.warnings);
    for e in b.pak.entries.iter().take(8) {
        println!("  pak {} m{} {}->{}", e.name, e.method, e.compressed_size, e.size);
    }
    if let Ok(list) = std::env::var("GS_BRUSH_LIST") {
        for i in list.split(',').filter_map(|s| s.trim().parse::<usize>().ok()) {
            let br = b.brushes[i];
            let sides: Vec<String> = (0..br.num_sides as usize)
                .map(|k| &b.brush_sides[br.first_side as usize + k])
                .map(|s| {
                    let p = b.planes[s.plane as usize];
                    let ti = b.texinfo.get(s.texinfo.max(0) as usize);
                    format!("{}{} ({:.3},{:.3},{:.3} {}) {:?} flags {:#x}", b.texname(s.texinfo as i32).unwrap_or("-"), if s.bevel { " BEVEL" } else { "" }, p.normal[0], p.normal[1], p.normal[2], p.dist, ti.map(|t| t.vecs), ti.map(|t| t.flags).unwrap_or(0))
                })
                .collect();
            println!("brush {i}: contents {:#x}\n    {}", br.contents, sides.join("\n    "));
        }
        for i in std::env::var("GS_OVERLAY_LIST").unwrap_or_default().split(',').filter_map(|s| s.trim().parse::<usize>().ok()) {
            let o = &b.overlays[i];
            let faces: Vec<String> = o.faces.iter().map(|&f| {
                let fc = b.faces[f as usize];
                let model = b.models.iter().position(|m| (m.first_face..m.first_face + m.num_faces).contains(&f));
                format!("face {f} model {model:?} disp {} id {} tex {}", fc.dispinfo, b.face_ids.get(f as usize).copied().unwrap_or(0), b.texname(fc.texinfo as i32).unwrap_or("-"))
            }).collect();
            println!("overlay {i}: {} faces: {}", b.texname(o.texinfo as i32).unwrap_or("-"), faces.join("; "));
            for &f in &o.faces {
                let fc = b.faces[f as usize];
                let oriented = fc.oriented_plane();
                let sides: Vec<String> = b
                    .brushes
                    .iter()
                    .enumerate()
                    .flat_map(|(bi, br)| (0..br.num_sides as usize).map(move |k| (bi, br.first_side as usize + k)))
                    .filter(|&(_, s)| b.brush_sides[s].plane == oriented)
                    .map(|(bi, s)| format!("brush {bi} tex {} ti {}", b.texname(b.brush_sides[s].texinfo as i32).unwrap_or("-"), b.brush_sides[s].texinfo))
                    .collect();
                println!("   face {f} plane {} side {} texinfo {}: {}", fc.plane, fc.side, fc.texinfo, sides.join("; "));
            }
        }
        for i in std::env::var("GS_DISP_LIST").unwrap_or_default().split(',').filter_map(|s| s.trim().parse::<usize>().ok()) {
            let d = &b.dispinfo[i];
            let t = 2 * (1usize << d.power).pow(2);
            println!("disp {i}: power {} tags {:?}", d.power, &b.disp_tris[d.tri_start as usize..d.tri_start as usize + t]);
        }
        return;
    }
    if std::env::var("GS_BSP_BRUSHES").is_ok() {
        for (i, br) in b.brushes.iter().enumerate().take(60) {
            let sides: Vec<String> = (0..br.num_sides as usize)
                .map(|k| &b.brush_sides[br.first_side as usize + k])
                .map(|s| {
                    let p = b.planes[s.plane as usize];
                    format!("{}({:.0},{:.0},{:.0} {}){}", s.plane, p.normal[0], p.normal[1], p.normal[2], p.dist, if s.bevel { "b" } else { "" })
                })
                .collect();
            println!("  brush {i}: contents {:#x} {}", br.contents, sides.join(" "));
        }
        for m in &b.models {
            println!("  model {m:?}");
        }
        for t in &b.texinfo {
            println!("  texinfo {t:?} {}", b.texnames.get(t.texdata as usize).cloned().unwrap_or_default());
        }
    }
    // contents
    let mut hist: BTreeMap<i32, usize> = BTreeMap::new();
    for br in &b.brushes {
        *hist.entry(br.contents).or_default() += 1;
    }
    println!("brush contents: {}", hist.iter().map(|(c, n)| format!("{c:#x}x{n}")).collect::<Vec<_>>().join(" "));
    // models
    let mut owner = vec![usize::MAX; b.brushes.len()];
    for m in 0..b.models.len() {
        let v = b.model_brushes(m);
        if m < 12 || m + 2 >= b.models.len() {
            println!("model {m}: {} brushes, range {:?}..{:?}", v.len(), v.first(), v.last());
        }
        for i in v {
            if owner[i] != usize::MAX {
                println!("  brush {i} in models {} and {m}", owner[i]);
            }
            owner[i] = m;
        }
    }
    let orphans: Vec<usize> = (0..b.brushes.len()).filter(|&i| owner[i] == usize::MAX).collect();
    for &i in orphans.iter().take(40) {
        let br = &b.brushes[i];
        let texs: std::collections::BTreeSet<String> = (0..br.num_sides as usize).map(|k| &b.brush_sides[br.first_side as usize + k]).filter(|s| !s.bevel).map(|s| b.texname(s.texinfo as i32).unwrap_or("-").to_string()).collect();
        let prev = (0..i).rev().find(|&j| owner[j] != usize::MAX).map(|j| owner[j]);
        let next = (i + 1..b.brushes.len()).find(|&j| owner[j] != usize::MAX).map(|j| owner[j]);
        println!("  orphan {i}: contents {:#x} between models {prev:?}/{next:?} tex {texs:?}", br.contents);
    }
    println!("orphan brushes: {} {:?}", orphans.len(), orphans.iter().take(30).map(|&i| (i, format!("{:#x}", b.brushes[i].contents), b.texname(b.brush_sides[b.brushes[i].first_side as usize].texinfo as i32).unwrap_or("-").to_string())).collect::<Vec<_>>());
    // run structure of world brushes
    let mut runs = Vec::new();
    let mut last = (usize::MAX, -1);
    for i in 0..b.brushes.len() {
        let key = (owner[i], b.brushes[i].contents & (CONTENTS_DETAIL | CONTENTS_LADDER | CONTENTS_AREAPORTAL));
        if key != last {
            runs.push((i, key.0, format!("{:#x}", key.1)));
            last = key;
        }
    }
    println!("runs ({}): {:?}", runs.len(), runs.iter().take(40).collect::<Vec<_>>());
    // full-contents runs
    let mut runs2: Vec<(usize, usize, String, usize)> = Vec::new();
    for i in 0..b.brushes.len() {
        let c = format!("{:#x}", b.brushes[i].contents);
        match runs2.last_mut() {
            Some(r) if r.2 == c && r.1 == owner[i] => r.3 += 1,
            _ => runs2.push((i, owner[i], c, 1)),
        }
    }
    println!("full runs ({}): {}", runs2.len(), runs2.iter().take(120).map(|r| format!("{}:{}x{}", r.0, r.2, r.3)).collect::<Vec<_>>().join(" "));
    let solid_detail_first = (0..b.brushes.len()).find(|&i| b.brushes[i].contents & CONTENTS_DETAIL != 0 && b.brushes[i].contents & CONTENTS_SOLID != 0);
    let last_structural = (0..b.brushes.len()).filter(|&i| owner[i] == 0 && b.brushes[i].contents & CONTENTS_DETAIL == 0 && b.brushes[i].contents & CONTENTS_SOLID != 0).max();
    println!("first solid detail {solid_detail_first:?}, last solid structural {last_structural:?}");
    // sides
    let bevels = b.brush_sides.iter().filter(|s| s.bevel).count();
    let sdisp = b.brush_sides.iter().filter(|s| s.dispinfo >= 0).count();
    let notex = b.brush_sides.iter().filter(|s| s.texinfo < 0).count();
    println!("sides: bevel {bevels} with dispinfo {sdisp} no texinfo {notex} thin {}", b.brush_sides.iter().filter(|s| s.thin).count());
    let mut mt: BTreeMap<i32, usize> = BTreeMap::new();
    for d in &b.dispinfo {
        *mt.entry(d.min_tess).or_default() += 1;
    }
    println!("disp minTess {mt:?}; contents {:?}", b.dispinfo.iter().map(|d| d.contents).collect::<std::collections::BTreeSet<_>>());
    // entities
    let mut cls: BTreeMap<String, usize> = BTreeMap::new();
    for e in &b.entities {
        *cls.entry(e.classname().to_string()).or_default() += 1;
    }
    println!("entities {}: {cls:?}", b.entities.len());
    for e in b.entities.iter().take(3) {
        println!("  {:?}", e.kv);
    }
    for e in b.entities.iter().filter(|e| e.get("model").is_some_and(|m| m.starts_with('*'))).take(4) {
        println!("  brush ent {:?}", e.kv);
    }
    for e in b.entities.iter().filter(|e| e.classname().contains("areaportal") || e.classname().contains("occluder")).take(4) {
        println!("  {:?}", e.kv);
    }
    let with_hid = b.entities.iter().filter(|e| e.get("hammerid").is_some()).count();
    println!("entities with hammerid: {with_hid}");
    for (i, o) in b.overlays.iter().take(2).enumerate() {
        println!("  overlay {i}: {o:?} tex {:?}", b.texname(o.texinfo as i32));
    }
    for o in b.occluders.iter().take(2) {
        println!("  occluder {o:?}");
    }
    for a in b.area_portals.iter().take(4) {
        println!("  areaportal {a:?}");
    }
    let tex: std::collections::BTreeSet<&str> = b.texnames.iter().map(|s| s.as_str()).filter(|s| s.to_ascii_lowercase().starts_with("maps/")).take(6).collect();
    println!("patched texnames (sample): {tex:?}");
}
