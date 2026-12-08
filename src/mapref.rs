//! A reference VMF: a VMF of the same map (the original source, an older save, or someone
//! else's decompile) for what a BSP cannot hold.
//!
//! vbsp keeps no visgroups, Hammer groups, editor colours, hidden state, func_detail
//! entities, solid ids, or the materials of sides that make no face. When a VMF of the map
//! is at hand, every solid and entity of the decompiled VMF that is also in it (found by
//! the Hammer side ids the BSP kept and by the planes, so moved or edited brushes are not
//! taken for the same) gets those back:
//!
//! * the editor block (visgroups, group, colour, shown state) and the hidden state,
//! * the solid's and entity's ids, and side ids past 65535 (the BSP keeps 16 bits),
//! * func_detail brushes go back into the entities the reference had them in,
//! * sides that made no face get the reference's material and texture alignment,
//! * brushes under displacements come back whole (the BSP keeps only the displaced face),
//! * the reference's visgroups, groups, cameras, cordons and view settings.
//!
//! Whatever the BSP says still wins: planes, visible materials, entity keys. Solids and
//! entities that are not in the reference keep what the decompiler gave them and go in a
//! visgroup of their own, so they are easy to find.

use crate::formats::vmf::Block;
use crate::mapdecompile::MapReport;
use crate::mapgeom::{self, plane_text_points, vbsp_side_plane};
use glam::DVec3;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct RefStats {
    pub path: PathBuf,
    pub ref_solids: usize,
    pub ref_entities: usize,
    /// solids of the decompiled VMF
    pub solids: usize,
    pub solids_matched: usize,
    /// matched with every plane the same
    pub solids_exact: usize,
    pub entities: usize,
    pub entities_matched: usize,
    /// func_detail entities rebuilt as the reference had them
    pub detail_entities: usize,
    pub detail_brushes: usize,
    /// sides that make no face given the reference's material and alignment
    pub hidden_sides: usize,
    /// side ids put back past 65535
    pub wide_side_ids: usize,
    pub disp_brushes: usize,
    pub visgroups: usize,
    pub groups: usize,
    pub hidden_objects: usize,
    pub unmatched_solids: usize,
    pub unmatched_entities: usize,
}

type Plane = ([f32; 3], f32);

/// Where to look for a VMF of a map without being told: next to the BSP, in a mapsrc
/// folder beside the maps folder, and in the game's sdk_content/mapsrc.
pub fn find_reference(bsp_path: Option<&Path>, map_name: &str, game_dir: Option<&Path>) -> Option<PathBuf> {
    let file = format!("{map_name}.vmf");
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(dir) = bsp_path.and_then(|p| p.parent()) {
        cands.push(dir.join(&file));
        if let Some(up) = dir.parent() {
            cands.push(up.join("mapsrc").join(&file));
        }
    }
    if let Some(g) = game_dir {
        cands.push(g.join("mapsrc").join(&file));
        if let Some(root) = g.parent() {
            cands.push(root.join("sdk_content").join("mapsrc").join(&file));
        }
    }
    cands.into_iter().find(|p| p.is_file())
}

/// Every `<map>.vmf` in `dirs` and the folders under them, newest first: where a mapper keeps
/// their map sources (`maps\<category>\<map>.vmf`...). Only that exact name is taken, so
/// Hammer's backups (`.vmx`) and this decompiler's own `<map>_d.vmf` are not.
pub fn search_reference(map_name: &str, dirs: &[PathBuf]) -> Vec<PathBuf> {
    const MAX_DEPTH: usize = 16;
    const MAX_FOLDERS: usize = 50_000;
    let want = format!("{map_name}.vmf").to_ascii_lowercase();
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = dirs.iter().rev().map(|d| (d.clone(), 0)).collect();
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        seen += 1;
        if seen > MAX_FOLDERS {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            // (file_type does not follow links, so a junction back up the tree is not walked)
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if ft.is_dir() {
                if depth < MAX_DEPTH && !name.starts_with('.') {
                    stack.push((e.path(), depth + 1));
                }
            } else if ft.is_file() && name == want {
                let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                if !found.iter().any(|(_, p)| *p == e.path()) {
                    found.push((t, e.path()));
                }
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().map(|(_, p)| p).collect()
}

fn side_plane(side: &Block) -> Option<Plane> {
    vbsp_side_plane(&plane_text_points(side.get("plane")?)?, [0.0; 3])
}

fn close(a: Plane, b: Plane) -> bool {
    let (dn, dd) = mapgeom::plane_error(a, b);
    dn < 1e-3 && dd < 0.05
}

fn id_of(b: &Block) -> u32 {
    b.get("id").and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

fn set_kv(b: &mut Block, k: &str, v: String) {
    if let Some(e) = b.kv.iter_mut().find(|(a, _)| a.eq_ignore_ascii_case(k)) {
        e.1 = v;
    } else {
        b.kv.push((k.to_string(), v));
    }
}

fn remove_kv(b: &mut Block, k: &str) {
    b.kv.retain(|(a, _)| !a.eq_ignore_ascii_case(k));
}

fn vec3(s: &str) -> Option<[f32; 3]> {
    let v: Vec<f32> = s.trim_matches(|c| c == '[' || c == ']').split_whitespace().filter_map(|x| x.parse().ok()).collect();
    (v.len() == 3).then(|| [v[0], v[1], v[2]])
}

/// Centre of a solid's bounds, from its planes.
fn centre(planes: &[Plane]) -> Option<DVec3> {
    let p: Vec<(DVec3, f64)> = planes.iter().map(|(n, d)| (DVec3::new(n[0] as f64, n[1] as f64, n[2] as f64), *d as f64)).collect();
    let pts: Vec<DVec3> = mapgeom::brush_windings(&p).into_iter().flatten().collect();
    let first = *pts.first()?;
    let (lo, hi) = pts.iter().fold((first, first), |(lo, hi), q| (lo.min(*q), hi.max(*q)));
    Some((lo + hi) * 0.5)
}

fn cell(c: DVec3) -> (i64, i64, i64) {
    ((c.x / 32.0).floor() as i64, (c.y / 32.0).floor() as i64, (c.z / 32.0).floor() as i64)
}

/// Marks blocks this pass has settled (removed before the file is written).
const MARK: &str = "__gs_ref";
const HIDE: &str = "__gs_hidden";

fn marked(b: &Block) -> bool {
    b.get(MARK).is_some()
}

struct RefSolid<'a> {
    block: &'a Block,
    entity: Option<usize>,
    hidden: bool,
    planes: Vec<Plane>,
    /// displaced sides: (index among the block's children, plane, start position)
    disps: Vec<(usize, Plane, [f32; 3])>,
}

/// What a decompiled solid is in the reference.
enum Found {
    /// a solid, and whether every plane is the same
    Solid(usize, bool),
    /// one displaced side of a reference brush (the BSP keeps each as a brush of its own)
    Disp(usize, usize),
}

fn disp_of(side: &Block) -> Option<(Plane, [f32; 3])> {
    let d = side.block("dispinfo")?;
    Some((side_plane(side)?, vec3(d.get("startposition")?)?))
}

struct RefEntity<'a> {
    block: &'a Block,
    class: String,
    hidden: bool,
    origin: Option<[f32; 3]>,
}

struct Reference<'a> {
    solids: Vec<RefSolid<'a>>,
    entities: Vec<RefEntity<'a>>,
    by_side: HashMap<u16, Vec<usize>>,
    cells: HashMap<(i64, i64, i64), Vec<usize>>,
    groups: Vec<&'a Block>,
    visgroups: Option<&'a Block>,
    others: Vec<&'a Block>,
}

fn solids_of<'a>(b: &'a Block, hidden: bool, out: &mut Vec<(&'a Block, bool)>) {
    for c in &b.children {
        if c.name.eq_ignore_ascii_case("solid") {
            out.push((c, hidden));
        } else if c.name.eq_ignore_ascii_case("hidden") {
            solids_of(c, true, out);
        }
    }
}

fn add_solid<'a>(r: &mut Reference<'a>, s: &'a Block, entity: Option<usize>, hidden: bool) {
    let sides: Vec<&Block> = s.blocks("side").collect();
    let planes: Vec<Plane> = sides.iter().filter_map(|x| side_plane(x)).collect();
    let disps: Vec<(usize, Plane, [f32; 3])> = s.children.iter().enumerate().filter(|(_, c)| c.name.eq_ignore_ascii_case("side")).filter_map(|(i, c)| disp_of(c).map(|(p, st)| (i, p, st))).collect();
    let k = r.solids.len();
    for x in &sides {
        let id = id_of(x);
        if id != 0 {
            r.by_side.entry(id as u16).or_default().push(k);
        }
    }
    if let Some(c) = centre(&planes) {
        r.cells.entry(cell(c)).or_default().push(k);
    }
    r.solids.push(RefSolid { block: s, entity, hidden, planes, disps });
}

fn index(blocks: &[Block]) -> Reference<'_> {
    let mut r = Reference { solids: Vec::new(), entities: Vec::new(), by_side: HashMap::new(), cells: HashMap::new(), groups: Vec::new(), visgroups: None, others: Vec::new() };
    for b in blocks {
        let name = b.name.to_ascii_lowercase();
        match name.as_str() {
            "world" => {
                let mut v = Vec::new();
                solids_of(b, false, &mut v);
                for (s, h) in v {
                    add_solid(&mut r, s, None, h);
                }
                r.groups.extend(b.blocks("group"));
                // groups can also sit inside hidden blocks
                for h in b.blocks("hidden") {
                    r.groups.extend(h.blocks("group"));
                }
            }
            "entity" | "hidden" => {
                let ents: Vec<(&Block, bool)> = if name == "entity" { vec![(b, false)] } else { b.blocks("entity").map(|e| (e, true)).collect() };
                for (e, h) in ents {
                    let k = r.entities.len();
                    r.entities.push(RefEntity { block: e, class: e.get("classname").unwrap_or("").to_ascii_lowercase(), hidden: h, origin: e.get("origin").and_then(vec3) });
                    let mut v = Vec::new();
                    solids_of(e, false, &mut v);
                    for (s, sh) in v {
                        add_solid(&mut r, s, Some(k), h || sh);
                    }
                }
            }
            "visgroups" => r.visgroups = Some(b),
            "viewsettings" | "cameras" | "cordon" | "cordons" => r.others.push(b),
            _ => {}
        }
    }
    r
}

/// The reference solid a decompiled solid is: found through its side ids (the BSP keeps
/// them) or its position, and accepted only with (nearly) the same planes.
fn find(r: &Reference, s: &Block, used: &HashSet<usize>, used_disp: &HashSet<(usize, usize)>) -> Option<Found> {
    let sides: Vec<&Block> = s.blocks("side").collect();
    let ours: Vec<Plane> = sides.iter().filter_map(|x| side_plane(x)).collect();
    let mut cands: Vec<usize> = sides.iter().map(|x| id_of(x)).filter(|&i| i != 0).flat_map(|i| r.by_side.get(&(i as u16)).into_iter().flatten().copied()).collect();
    let c = centre(&ours);
    if let Some(c) = c {
        let (x, y, z) = cell(c);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(v) = r.cells.get(&(x + dx, y + dy, z + dz)) {
                        cands.extend(v.iter().copied());
                    }
                }
            }
        }
    }
    cands.sort_unstable();
    cands.dedup();
    // a displacement brush: the BSP has only its displaced side
    if let Some((p, start)) = sides.iter().find_map(|x| disp_of(x)) {
        for k in cands {
            if used.contains(&k) {
                continue;
            }
            if let Some(j) = r.solids[k].disps.iter().position(|&(_, rp, rs)| close(p, rp) && (0..3).all(|i| (start[i] - rs[i]).abs() < 0.1)) {
                if !used_disp.contains(&(k, j)) {
                    return Some(Found::Disp(k, j));
                }
            }
        }
        return None;
    }
    let mut best: Option<(usize, (bool, usize))> = None;
    for k in cands {
        if used.contains(&k) || !r.solids[k].disps.is_empty() {
            continue;
        }
        let theirs = &r.solids[k].planes;
        let m = ours.iter().filter(|p| theirs.iter().any(|q| close(**p, *q))).count();
        let n = ours.len().max(theirs.len());
        let exact = m == ours.len() && ours.len() == theirs.len();
        if m >= 4 && m * 4 >= n * 3 && best.is_none_or(|(_, s)| (exact, m) > s) {
            best = Some((k, (exact, m)));
        }
    }
    best.map(|(k, (e, _))| Found::Solid(k, e))
}

/// The editor block of a reference object, marked as settled.
fn ref_editor(b: &Block) -> Option<Block> {
    let mut e = b.block("editor")?.clone();
    e.add(MARK, "1");
    Some(e)
}

fn replace_editor(target: &mut Block, ed: Option<Block>) {
    let Some(ed) = ed else { return };
    match target.children.iter_mut().find(|c| c.name.eq_ignore_ascii_case("editor")) {
        Some(e) => *e = ed,
        None => target.children.push(ed),
    }
}

/// Sides of a matched solid: hidden sides take the reference's material and alignment,
/// and every side whose id the BSP cut to 16 bits gets the whole id back.
fn apply_sides(our: &mut Block, rs: &RefSolid, hidden_ids: &HashSet<u32>, side_map: &mut HashMap<u32, u32>, st: &mut RefStats) {
    let theirs: Vec<(&Block, Option<Plane>)> = rs.block.blocks("side").map(|x| (x, side_plane(x))).collect();
    let mut taken: HashSet<usize> = HashSet::new();
    for side in our.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("side")) {
        let Some(p) = side_plane(side) else { continue };
        let Some(j) = theirs.iter().enumerate().position(|(j, (_, q))| !taken.contains(&j) && q.is_some_and(|q| close(p, q))) else { continue };
        taken.insert(j);
        let rside = theirs[j].0;
        let (ours_id, rid) = (id_of(side), id_of(rside));
        if hidden_ids.contains(&ours_id) {
            // vbsp hands a side with no face the texture info of some face with the same
            // surface type; when that is still the reference's material, it is the side's
            // own (vbsp kept it), and the BSP's alignment is the one it was compiled with
            let same = side.get("material").zip(rside.get("material")).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
            if !same {
                for k in ["material", "uaxis", "vaxis", "rotation", "lightmapscale", "smoothing_groups"] {
                    if let Some(v) = rside.get(k) {
                        set_kv(side, k, v.to_string());
                    }
                }
                st.hidden_sides += 1;
            }
            if rid != 0 {
                side_map.insert(ours_id, rid);
                set_kv(side, "id", rid.to_string());
                side.add(MARK, "1");
            }
        } else if rid != 0 && rid & 0xffff == ours_id & 0xffff {
            if rid != ours_id {
                st.wide_side_ids += 1;
                side_map.insert(ours_id, rid);
                set_kv(side, "id", rid.to_string());
            }
            side.add(MARK, "1");
        }
    }
}

/// Carry the reference over into the decompiled VMF `blocks`. `hidden_ids`: the side ids the
/// decompiler gave sides that made no face; `bsp_entity_ids`: entity ids that are the BSP's
/// own hammerids (those stay, whatever the reference says).
pub fn apply(blocks: &mut Vec<Block>, reference: &[Block], path: &Path, hidden_ids: &HashSet<u32>, bsp_entity_ids: &HashSet<u32>, report: &mut MapReport) -> RefStats {
    let r = index(reference);
    let mut st = RefStats { path: path.to_path_buf(), ref_solids: r.solids.len(), ref_entities: r.entities.len(), ..Default::default() };
    let mut solid_map: HashMap<u32, u32> = HashMap::new();
    let mut side_map: HashMap<u32, u32> = HashMap::new();

    // ---- solids
    let mut locs: Vec<(usize, usize)> = Vec::new();
    for (bi, b) in blocks.iter().enumerate() {
        if b.name == "world" || b.name == "entity" {
            for (ci, c) in b.children.iter().enumerate() {
                if c.name == "solid" {
                    locs.push((bi, ci));
                }
            }
        }
    }
    st.solids = locs.len();
    let mut used: HashSet<usize> = HashSet::new();
    let mut used_disp: HashSet<(usize, usize)> = HashSet::new();
    let mut matches: HashMap<(usize, usize), usize> = HashMap::new();
    let mut disp_found: BTreeMap<usize, Vec<((usize, usize), usize)>> = BTreeMap::new();
    for &(bi, ci) in &locs {
        match find(&r, &blocks[bi].children[ci], &used, &used_disp) {
            Some(Found::Solid(k, exact)) => {
                used.insert(k);
                matches.insert((bi, ci), k);
                st.solids_matched += 1;
                if exact {
                    st.solids_exact += 1;
                }
            }
            Some(Found::Disp(k, j)) => {
                used_disp.insert((k, j));
                disp_found.entry(k).or_default().push(((bi, ci), j));
            }
            None => {}
        }
    }
    // a brush under displacements comes back whole when the BSP has every displaced side
    // it had (each is a brush of its own in the decompiled VMF until then)
    let mut drop: HashSet<(usize, usize)> = HashSet::new();
    for (&k, list) in &disp_found {
        let rs = &r.solids[k];
        if list.len() != rs.disps.len() {
            continue;
        }
        let mut whole = rs.block.clone();
        for &((bi, ci), j) in list {
            let Some(mut d) = blocks[bi].children[ci].children.iter().find(|c| c.block("dispinfo").is_some()).cloned() else { continue };
            let slot = rs.disps[j].0;
            let (oid, rid) = (id_of(&d), id_of(&whole.children[slot]));
            if rid != 0 && rid & 0xffff == oid & 0xffff {
                side_map.insert(oid, rid);
                set_kv(&mut d, "id", rid.to_string());
            }
            whole.children[slot] = d;
        }
        for c in whole.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("side")) {
            c.add(MARK, "1");
        }
        if let Some(e) = whole.children.iter_mut().find(|c| c.name.eq_ignore_ascii_case("editor")) {
            e.add(MARK, "1");
        }
        whole.add(MARK, "1");
        if rs.hidden {
            whole.add(HIDE, "1");
        }
        let rid = id_of(rs.block);
        let first = list.iter().map(|x| x.0).min().unwrap();
        for &((bi, ci), _) in list {
            let old = id_of(&blocks[bi].children[ci]);
            if rid != 0 {
                solid_map.insert(old, rid);
            }
            if (bi, ci) != first {
                drop.insert((bi, ci));
            }
        }
        blocks[first.0].children[first.1] = whole;
        matches.insert(first, k);
        st.solids_matched += list.len();
        st.disp_brushes += 1;
    }
    for (&(bi, ci), &k) in &matches {
        let rs = &r.solids[k];
        if !rs.disps.is_empty() {
            continue;
        }
        let our = &mut blocks[bi].children[ci];
        let old = id_of(our);
        apply_sides(our, rs, hidden_ids, &mut side_map, &mut st);
        replace_editor(our, ref_editor(rs.block));
        let rid = id_of(rs.block);
        if rid != 0 {
            set_kv(our, "id", rid.to_string());
            solid_map.insert(old, rid);
        }
        our.add(MARK, "1");
        if rs.hidden {
            our.add(HIDE, "1");
        }
    }
    if !drop.is_empty() {
        // the other pieces of whole brushes go, and the matches follow the solids that stay
        let mut moved: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
        for (bi, b) in blocks.iter_mut().enumerate() {
            let kids = std::mem::take(&mut b.children);
            for (ci, c) in kids.into_iter().enumerate() {
                if drop.contains(&(bi, ci)) {
                    continue;
                }
                moved.insert((bi, ci), (bi, b.children.len()));
                b.children.push(c);
            }
        }
        matches = matches.into_iter().filter_map(|(at, k)| moved.get(&at).map(|&n| (n, k))).collect();
    }

    // ---- entities (func_detail is rebuilt below)
    let mut used_ent: HashSet<usize> = HashSet::new();
    let mut ent_match: HashMap<usize, usize> = HashMap::new();
    let by_id: HashMap<u32, usize> = r.entities.iter().enumerate().map(|(k, e)| (id_of(e.block), k)).collect();
    let our_ids: HashSet<u32> = blocks.iter().filter(|b| b.name == "entity").map(id_of).collect();
    // the hammerid the BSP keeps says which entity it is
    for (bi, b) in blocks.iter().enumerate() {
        let class = b.get("classname").unwrap_or("").to_ascii_lowercase();
        if b.name != "entity" || class == "func_detail" {
            continue;
        }
        if let Some(&e) = by_id.get(&id_of(b)).filter(|_| bsp_entity_ids.contains(&id_of(b))) {
            if r.entities[e].class == class && used_ent.insert(e) {
                ent_match.insert(bi, e);
            }
        }
    }
    // another entity by that id elsewhere: a different one, even with the same brushes
    let other_entity = |bi: usize, e: usize, blocks: &[Block]| {
        let (ours, theirs) = (id_of(&blocks[bi]), id_of(r.entities[e].block));
        ours != theirs && bsp_entity_ids.contains(&ours) && (our_ids.contains(&theirs) || by_id.contains_key(&ours))
    };
    let mut votes: HashMap<usize, HashMap<usize, usize>> = HashMap::new();
    for (&(bi, _), &k) in &matches {
        if blocks[bi].name == "entity" {
            if let Some(e) = r.solids[k].entity {
                *votes.entry(bi).or_default().entry(e).or_default() += 1;
            }
        }
    }
    let mut vote_list: Vec<(usize, usize)> = votes.iter().filter_map(|(&bi, v)| v.iter().max_by_key(|x| (*x.1, std::cmp::Reverse(*x.0))).map(|(&e, _)| (bi, e))).collect();
    vote_list.sort_unstable();
    for (bi, e) in vote_list {
        let class = blocks[bi].get("classname").unwrap_or("").to_ascii_lowercase();
        if class != "func_detail" && !ent_match.contains_key(&bi) && r.entities[e].class == class && !used_ent.contains(&e) && !other_entity(bi, e, blocks) {
            used_ent.insert(e);
            ent_match.insert(bi, e);
        }
    }
    let mut by_class: HashMap<&str, Vec<usize>> = HashMap::new();
    for (k, e) in r.entities.iter().enumerate() {
        by_class.entry(e.class.as_str()).or_default().push(k);
    }
    for (bi, b) in blocks.iter().enumerate() {
        if b.name != "entity" || ent_match.contains_key(&bi) {
            continue;
        }
        let class = b.get("classname").unwrap_or("").to_ascii_lowercase();
        if class == "func_detail" {
            continue;
        }
        let origin = b.get("origin").and_then(vec3);
        let near = |o: Option<[f32; 3]>, limit: f32| match (origin, o) {
            (Some(a), Some(b)) => (0..3).all(|i| (a[i] - b[i]).abs() < limit),
            (None, None) => true,
            _ => false,
        };
        if let Some(&e) = by_id.get(&id_of(b)) {
            if !used_ent.contains(&e) && r.entities[e].class == class && near(r.entities[e].origin, 1.0) {
                used_ent.insert(e);
                ent_match.insert(bi, e);
                continue;
            }
        }
        if origin.is_none() {
            continue;
        }
        if let Some(list) = by_class.get(class.as_str()) {
            if let Some(&e) = list.iter().find(|&&e| !used_ent.contains(&e) && near(r.entities[e].origin, 0.1) && !other_entity(bi, e, blocks)) {
                used_ent.insert(e);
                ent_match.insert(bi, e);
            }
        }
    }
    for (&bi, &e) in &ent_match {
        let re = &r.entities[e];
        let keep_id = bsp_entity_ids.contains(&id_of(&blocks[bi]));
        let b = &mut blocks[bi];
        // keys the BSP does not keep (a prop_static's targetname...) come back
        let made_up = matches!(re.class.as_str(), "prop_static" | "info_overlay" | "env_cubemap" | "info_lighting" | "func_ladder");
        if made_up {
            for (k, v) in &re.block.kv {
                if !k.eq_ignore_ascii_case("id") && b.get(k).is_none() {
                    b.kv.push((k.clone(), v.clone()));
                }
            }
        }
        replace_editor(b, ref_editor(re.block));
        let rid = id_of(re.block);
        if rid != 0 && !keep_id {
            set_kv(b, "id", rid.to_string());
        }
        b.add(MARK, "1");
        if re.hidden {
            b.add(HIDE, "1");
        }
        st.entities_matched += 1;
    }

    // ---- func_detail: back into the reference's entities, keeping the brush order
    let detail: Vec<usize> = blocks.iter().enumerate().filter(|(_, b)| b.name == "entity" && b.get("classname") == Some("func_detail")).map(|(i, _)| i).collect();
    if let Some(&first) = detail.first() {
        let mut seq: Vec<(Block, usize, Option<usize>)> = Vec::new();
        for &bi in &detail {
            for (ci, c) in blocks[bi].children.iter().enumerate() {
                if c.name != "solid" {
                    continue;
                }
                let re = matches.get(&(bi, ci)).and_then(|&k| r.solids[k].entity).filter(|&e| r.entities[e].class == "func_detail");
                seq.push((c.clone(), bi, re));
            }
        }
        let mut out: Vec<Block> = Vec::new();
        let mut cur: Option<(Option<usize>, usize)> = None;
        let (mut seen_ours, mut seen_ref): (HashSet<usize>, HashSet<usize>) = (HashSet::new(), HashSet::new());
        for (s, bi, re) in seq {
            let key = (re, if re.is_some() { usize::MAX } else { bi });
            if cur != Some(key) {
                let mut e = Block::new("entity");
                match re {
                    Some(k) => {
                        let src = &r.entities[k];
                        e.kv = src.block.kv.clone();
                        if !seen_ref.insert(k) {
                            // the reference's entity, split by brushes it did not have
                            set_kv(&mut e, "id", "0".into());
                        } else {
                            e.add(MARK, "1");
                            st.detail_entities += 1;
                            st.entities_matched += 1;
                        }
                        e.children.extend(src.block.children.iter().filter(|c| !c.name.eq_ignore_ascii_case("solid") && !c.name.eq_ignore_ascii_case("hidden") && !c.name.eq_ignore_ascii_case("editor")).cloned());
                        e.children.extend(ref_editor(src.block));
                        if src.hidden {
                            e.add(HIDE, "1");
                        }
                    }
                    None => {
                        let src = &blocks[bi];
                        e.kv = src.kv.clone();
                        if !seen_ours.insert(bi) {
                            set_kv(&mut e, "id", "0".into());
                        }
                        e.children = src.children.iter().filter(|c| c.name != "solid").cloned().collect();
                    }
                }
                out.push(e);
                cur = Some(key);
            }
            if re.is_some() {
                st.detail_brushes += 1;
            }
            let e = out.last_mut().unwrap();
            let pos = e.children.iter().position(|c| c.name.eq_ignore_ascii_case("editor")).unwrap_or(e.children.len());
            e.children.insert(pos, s);
        }
        let n = detail.len();
        // the func_detail entities are written one after another
        if detail.iter().enumerate().all(|(k, &i)| i == first + k) {
            blocks.splice(first..first + n, out);
        }
    }

    // ---- ids: what came from the reference stays; anything else that now clashes is renumbered
    let mut objs: Vec<u32> = Vec::new();
    let mut sides: Vec<u32> = Vec::new();
    fn walk_ids(b: &Block, objs: &mut Vec<u32>, sides: &mut Vec<u32>, all: bool) {
        for c in &b.children {
            match c.name.as_str() {
                "solid" => {
                    if all || marked(c) {
                        objs.push(id_of(c));
                    }
                    for s in c.blocks("side") {
                        if all || marked(s) {
                            sides.push(id_of(s));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for b in blocks.iter() {
        if b.name == "world" || b.name == "entity" {
            if b.name == "entity" && marked(b) {
                objs.push(id_of(b));
            }
            walk_ids(b, &mut objs, &mut sides, false);
        }
    }
    let taken_obj: HashSet<u32> = objs.iter().copied().collect();
    let taken_side: HashSet<u32> = sides.iter().copied().collect();
    let (mut all_obj, mut all_side) = (Vec::new(), Vec::new());
    for b in blocks.iter() {
        if b.name == "world" || b.name == "entity" {
            all_obj.push(id_of(b));
            walk_ids(b, &mut all_obj, &mut all_side, true);
        }
    }
    let ref_max_obj = r.solids.iter().map(|s| id_of(s.block)).chain(r.entities.iter().map(|e| id_of(e.block))).max().unwrap_or(0);
    let ref_max_side = r.solids.iter().flat_map(|s| s.block.blocks("side").map(id_of)).max().unwrap_or(0);
    let mut next_obj = all_obj.iter().copied().max().unwrap_or(0).max(ref_max_obj) + 1;
    let mut next_side = all_side.iter().copied().max().unwrap_or(0).max(ref_max_side) + 1;
    let mut seen_obj: HashSet<u32> = HashSet::new();
    let mut seen_side: HashSet<u32> = HashSet::new();
    seen_obj.insert(1);
    for b in blocks.iter_mut() {
        if b.name != "world" && b.name != "entity" {
            continue;
        }
        if b.name == "entity" {
            let id = id_of(b);
            if !(marked(b) && seen_obj.insert(id)) && (id == 0 || taken_obj.contains(&id) || !seen_obj.insert(id)) {
                set_kv(b, "id", next_obj.to_string());
                seen_obj.insert(next_obj);
                next_obj += 1;
            }
        }
        for c in b.children.iter_mut().filter(|c| c.name == "solid") {
            let id = id_of(c);
            if !(marked(c) && seen_obj.insert(id)) && (taken_obj.contains(&id) || !seen_obj.insert(id)) {
                solid_map.insert(id, next_obj);
                set_kv(c, "id", next_obj.to_string());
                seen_obj.insert(next_obj);
                next_obj += 1;
            }
            for s in c.children.iter_mut().filter(|s| s.name == "side") {
                let id = id_of(s);
                if !(marked(s) && seen_side.insert(id)) && (taken_side.contains(&id) || !seen_side.insert(id)) {
                    side_map.entry(id).or_insert(next_side);
                    set_kv(s, "id", next_side.to_string());
                    seen_side.insert(next_side);
                    next_side += 1;
                }
            }
        }
    }

    // ---- lists of side ids (overlays, cubemaps) follow the sides
    if !side_map.is_empty() {
        for b in blocks.iter_mut().filter(|b| b.name == "entity") {
            let class = b.get("classname").unwrap_or("").to_ascii_lowercase();
            if !matches!(class.as_str(), "info_overlay" | "env_cubemap" | "info_overlay_transition" | "func_instance_io_proxy") {
                continue;
            }
            if let Some(v) = b.get("sides").map(str::to_string) {
                let nv: Vec<String> = v.split_whitespace().map(|t| t.parse::<u32>().ok().and_then(|i| side_map.get(&i)).map(|i| i.to_string()).unwrap_or_else(|| t.to_string())).collect();
                set_kv(b, "sides", nv.join(" "));
            }
        }
    }

    // ---- visgroups: the reference's; what it does not have goes in a visgroup of its own
    let ref_vgs = r.visgroups.filter(|v| !v.children.is_empty());
    let mut unmatched_vg: Option<u32> = None;
    if let Some(v) = ref_vgs {
        fn vg_ids(b: &Block, out: &mut Vec<u32>) {
            for c in b.blocks("visgroup") {
                if let Some(id) = c.get("visgroupid").and_then(|x| x.parse().ok()) {
                    out.push(id);
                }
                vg_ids(c, out);
            }
        }
        let mut ids = Vec::new();
        vg_ids(v, &mut ids);
        st.visgroups = ids.len();
        unmatched_vg = Some(ids.iter().copied().max().unwrap_or(0) + 1);
    }
    let mut groups: BTreeSet<u32> = BTreeSet::new();
    let mut fix_editor = |ed: &mut Block, unmatched: &mut usize| {
        if marked(ed) {
            if let Some(g) = ed.get("groupid").and_then(|x| x.parse().ok()) {
                groups.insert(g);
            }
            remove_kv(ed, MARK);
        } else {
            *unmatched += 1;
            if let Some(id) = unmatched_vg {
                remove_kv(ed, "visgroupid");
                let pos = ed.kv.iter().position(|(k, _)| k.eq_ignore_ascii_case("visgroupshown")).unwrap_or(ed.kv.len());
                ed.kv.insert(pos, ("visgroupid".into(), id.to_string()));
            }
        }
    };
    let (mut us, mut ue) = (0usize, 0usize);
    for b in blocks.iter_mut() {
        if b.name == "entity" {
            let class = b.get("classname").unwrap_or("").to_string();
            if let Some(ed) = b.children.iter_mut().find(|c| c.name.eq_ignore_ascii_case("editor")) {
                // a func_detail the decompiler grouped counts by its brushes
                let mut n = 0;
                fix_editor(ed, &mut n);
                if class != "func_detail" {
                    ue += n;
                }
            }
        }
        if b.name == "world" || b.name == "entity" {
            for c in b.children.iter_mut().filter(|c| c.name == "solid") {
                if let Some(ed) = c.children.iter_mut().find(|c| c.name.eq_ignore_ascii_case("editor")) {
                    fix_editor(ed, &mut us);
                }
            }
        }
    }
    st.unmatched_solids = us;
    st.unmatched_entities = ue;
    st.entities = blocks.iter().filter(|b| b.name == "entity").count();
    if let Some(v) = ref_vgs {
        let mut v = v.clone();
        if us + ue > 0 {
            if let Some(id) = unmatched_vg {
                v.children.push(Block::new("visgroup").with("name", "Not in the reference VMF (new or changed)").with("visgroupid", id.to_string()).with("color", "255 64 64"));
            }
        }
        if let Some(slot) = blocks.iter_mut().find(|b| b.name == "visgroups") {
            *slot = v;
        }
    }

    // ---- Hammer groups the copied editors belong to (and the groups those are in)
    let by_gid: HashMap<u32, &Block> = r.groups.iter().filter_map(|g| Some((g.get("id")?.parse().ok()?, *g))).collect();
    let mut want: Vec<u32> = groups.iter().copied().collect();
    let mut have: BTreeSet<u32> = BTreeSet::new();
    while let Some(g) = want.pop() {
        if !have.insert(g) {
            continue;
        }
        if let Some(parent) = by_gid.get(&g).and_then(|b| b.block("editor")).and_then(|e| e.get("groupid")).and_then(|x| x.parse().ok()) {
            want.push(parent);
        }
    }
    if let Some(w) = blocks.iter_mut().find(|b| b.name == "world") {
        for g in &have {
            if let Some(b) = by_gid.get(g) {
                w.children.push((*b).clone());
                st.groups += 1;
            }
        }
    }

    // ---- cameras, cordons, view settings
    for o in &r.others {
        let name = o.name.to_ascii_lowercase();
        let same = |b: &Block| {
            let n = b.name.to_ascii_lowercase();
            n == name || (name.starts_with("cordon") && n.starts_with("cordon"))
        };
        match blocks.iter().position(same) {
            Some(i) => blocks[i] = (*o).clone(),
            None => blocks.push((*o).clone()),
        }
    }

    // ---- markers off, hidden objects wrapped as Hammer saves them
    for b in blocks.iter_mut() {
        remove_kv(b, MARK);
        if b.name == "world" || b.name == "entity" {
            let mut kids = Vec::with_capacity(b.children.len());
            for mut c in std::mem::take(&mut b.children) {
                remove_kv(&mut c, MARK);
                for s in c.children.iter_mut() {
                    remove_kv(s, MARK);
                }
                if c.get(HIDE).is_some() {
                    remove_kv(&mut c, HIDE);
                    st.hidden_objects += 1;
                    let mut h = Block::new("hidden");
                    h.children.push(c);
                    kids.push(h);
                } else {
                    kids.push(c);
                }
            }
            b.children = kids;
        }
    }
    let mut out = Vec::with_capacity(blocks.len());
    for mut b in std::mem::take(blocks) {
        if b.get(HIDE).is_some() {
            remove_kv(&mut b, HIDE);
            st.hidden_objects += 1;
            let mut h = Block::new("hidden");
            h.children.push(b);
            out.push(h);
        } else {
            out.push(b);
        }
    }
    *blocks = out;

    for br in report.brushes.iter_mut() {
        if let Some(&n) = solid_map.get(&br.solid_id) {
            br.solid_id = n;
        }
    }
    st
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::vmf;

    const REF: &str = r#"
visgroups
{
	visgroup
	{
		"name" "Walls"
		"visgroupid" "5"
		"color" "1 2 3"
	}
}
world
{
	"id" "1"
	"classname" "worldspawn"
	group
	{
		"id" "70"
		editor
		{
			"color" "0 255 0"
		}
	}
}
entity
{
	"id" "40"
	"classname" "func_detail"
	solid
	{
		"id" "41"
		side { "id" "100" "plane" "(0 0 64) (64 0 64) (64 -64 64)" "material" "A" }
		side { "id" "101" "plane" "(0 -64 0) (64 -64 0) (64 0 0)" "material" "HIDDEN/REAL" }
		side { "id" "102" "plane" "(0 0 64) (0 -64 64) (0 -64 0)" "material" "A" }
		side { "id" "103" "plane" "(64 0 0) (64 -64 0) (64 -64 64)" "material" "A" }
		side { "id" "104" "plane" "(64 0 64) (0 0 64) (0 0 0)" "material" "A" }
		side { "id" "105" "plane" "(64 -64 0) (0 -64 0) (0 -64 64)" "material" "A" }
		editor
		{
			"color" "1 1 1"
			"visgroupid" "5"
			"groupid" "70"
			"visgroupshown" "1"
		}
	}
	editor
	{
		"color" "9 9 9"
		"visgroupid" "5"
		"visgroupshown" "1"
	}
}
"#;

    #[test]
    fn carries_editor_data_over() {
        let reference = vmf::parse(REF);
        // the decompiled cube: same planes, side 101 made no face (new id 900)
        let ours = r#"
visgroups
{
}
world
{
	"id" "1"
	"classname" "worldspawn"
}
entity
{
	"id" "7"
	"classname" "func_detail"
	solid
	{
		"id" "8"
		side { "id" "100" "plane" "(0 0 64) (64 0 64) (64 -64 64)" "material" "A" }
		side { "id" "900" "plane" "(0 -64 0) (64 -64 0) (64 0 0)" "material" "SOMETHING/ELSE" }
		side { "id" "102" "plane" "(0 0 64) (0 -64 64) (0 -64 0)" "material" "A" }
		side { "id" "103" "plane" "(64 0 0) (64 -64 0) (64 -64 64)" "material" "A" }
		side { "id" "104" "plane" "(64 0 64) (0 0 64) (0 0 0)" "material" "A" }
		side { "id" "105" "plane" "(64 -64 0) (0 -64 0) (0 -64 64)" "material" "A" }
		editor
		{
			"color" "0 0 0"
			"visgroupid" "3"
			"visgroupshown" "1"
		}
	}
	editor
	{
		"color" "0 0 0"
		"visgroupid" "3"
	}
}
"#;
        let mut blocks = vmf::parse(ours);
        let hidden: HashSet<u32> = [900].into_iter().collect();
        let mut report = MapReport::default();
        let st = apply(&mut blocks, &reference, Path::new("ref.vmf"), &hidden, &HashSet::new(), &mut report);
        assert_eq!(st.solids_matched, 1);
        assert_eq!(st.solids_exact, 1);
        assert_eq!(st.detail_entities, 1);
        assert_eq!(st.hidden_sides, 1);
        assert_eq!(st.groups, 1);
        let e = blocks.iter().find(|b| b.name == "entity").unwrap();
        assert_eq!(e.get("id"), Some("40"));
        let s = e.block("solid").unwrap();
        assert_eq!(s.get("id"), Some("41"));
        let hidden_side = s.blocks("side").find(|x| x.get("id") == Some("101")).unwrap();
        assert_eq!(hidden_side.get("material"), Some("HIDDEN/REAL"));
        assert_eq!(s.block("editor").unwrap().get("groupid"), Some("70"));
        assert!(s.block("editor").unwrap().get(MARK).is_none());
        let vg = blocks.iter().find(|b| b.name == "visgroups").unwrap();
        assert_eq!(vg.blocks("visgroup").next().unwrap().get("name"), Some("Walls"));
        let w = blocks.iter().find(|b| b.name == "world").unwrap();
        assert!(w.block("group").is_some());
    }

    #[test]
    fn searches_folders_for_the_map_vmf() {
        let root = std::env::temp_dir().join(format!("gs_vmf_search_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pvp = root.join("maps").join("fc pvp maps");
        let old = root.join("maps").join("old").join("deeper");
        let git = root.join(".git");
        for d in [&pvp, &old, &git] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(old.join("koth_test.vmf"), "world {}").unwrap();
        std::fs::write(git.join("koth_test.vmf"), "world {}").unwrap();
        std::fs::write(pvp.join("koth_test.vmx"), "world {}").unwrap();
        std::fs::write(pvp.join("koth_test_d.vmf"), "world {}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(pvp.join("KOTH_TEST.vmf"), "world {}").unwrap();
        let found = search_reference("koth_test", std::slice::from_ref(&root.join("maps")));
        assert_eq!(found, vec![pvp.join("KOTH_TEST.vmf"), old.join("koth_test.vmf")]);
        // hidden folders (.git...) are not searched
        assert!(search_reference("koth_test", std::slice::from_ref(&root)).iter().all(|p| !p.starts_with(&git)));
        assert!(search_reference("ctf_none", std::slice::from_ref(&root)).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
