//! Source engine BSP maps: versions 19 and 20 (HL2, Source 2013, TF2) and 21 (L4D2 and
//! CS:GO lump layouts). Reads every lump the map decompiler needs, decompressing
//! LZMA-compressed lumps and game lumps on the way.

use super::bin::{Bin, FResult, FormatError, err};
use super::zip::{Zip, lzma_decode};

pub const LUMP_ENTITIES: usize = 0;
pub const LUMP_PLANES: usize = 1;
pub const LUMP_TEXDATA: usize = 2;
pub const LUMP_VERTEXES: usize = 3;
pub const LUMP_NODES: usize = 5;
pub const LUMP_TEXINFO: usize = 6;
pub const LUMP_FACES: usize = 7;
pub const LUMP_OCCLUSION: usize = 9;
pub const LUMP_LEAFS: usize = 10;
pub const LUMP_FACEIDS: usize = 11;
pub const LUMP_EDGES: usize = 12;
pub const LUMP_SURFEDGES: usize = 13;
pub const LUMP_MODELS: usize = 14;
pub const LUMP_LEAFBRUSHES: usize = 17;
pub const LUMP_BRUSHES: usize = 18;
pub const LUMP_BRUSHSIDES: usize = 19;
pub const LUMP_AREAS: usize = 20;
pub const LUMP_AREAPORTALS: usize = 21;
pub const LUMP_DISPINFO: usize = 26;
pub const LUMP_ORIGINALFACES: usize = 27;
pub const LUMP_DISP_VERTS: usize = 33;
pub const LUMP_GAME_LUMP: usize = 35;
pub const LUMP_PAKFILE: usize = 40;
pub const LUMP_CLIPPORTALVERTS: usize = 41;
pub const LUMP_CUBEMAPS: usize = 42;
pub const LUMP_TEXDATA_STRING_DATA: usize = 43;
pub const LUMP_TEXDATA_STRING_TABLE: usize = 44;
pub const LUMP_OVERLAYS: usize = 45;
pub const LUMP_DISP_TRIS: usize = 48;
pub const LUMP_WATEROVERLAYS: usize = 50;
pub const LUMP_OVERLAY_FADES: usize = 60;
pub const LUMP_OVERLAY_SYSTEM_LEVELS: usize = 61;

// brush contents
pub const CONTENTS_SOLID: i32 = 0x1;
pub const CONTENTS_WINDOW: i32 = 0x2;
pub const CONTENTS_GRATE: i32 = 0x8;
pub const CONTENTS_SLIME: i32 = 0x10;
pub const CONTENTS_WATER: i32 = 0x20;
pub const CONTENTS_BLOCKLOS: i32 = 0x40;
pub const CONTENTS_OPAQUE: i32 = 0x80;
pub const CONTENTS_MOVEABLE: i32 = 0x4000;
pub const CONTENTS_AREAPORTAL: i32 = 0x8000;
pub const CONTENTS_PLAYERCLIP: i32 = 0x10000;
pub const CONTENTS_MONSTERCLIP: i32 = 0x20000;
pub const CONTENTS_ORIGIN: i32 = 0x0100_0000;
pub const CONTENTS_DETAIL: i32 = 0x0800_0000;
pub const CONTENTS_TRANSLUCENT: i32 = 0x1000_0000;
pub const CONTENTS_LADDER: i32 = 0x2000_0000;

// texinfo flags
pub const SURF_LIGHT: i32 = 0x1;
pub const SURF_SKY2D: i32 = 0x2;
pub const SURF_SKY: i32 = 0x4;
pub const SURF_WARP: i32 = 0x8;
pub const SURF_TRANS: i32 = 0x10;
pub const SURF_NOPORTAL: i32 = 0x20;
pub const SURF_TRIGGER: i32 = 0x40;
pub const SURF_NODRAW: i32 = 0x80;
pub const SURF_HINT: i32 = 0x100;
pub const SURF_SKIP: i32 = 0x200;
pub const SURF_NOLIGHT: i32 = 0x400;
pub const SURF_BUMPLIGHT: i32 = 0x800;
pub const SURF_NOSHADOWS: i32 = 0x1000;
pub const SURF_NODECALS: i32 = 0x2000;
pub const SURF_NOCHOP: i32 = 0x4000;
pub const SURF_HITBOX: i32 = 0x8000;

// static prop flags
pub const STATIC_PROP_FLAG_FADES: u32 = 0x1;
pub const STATIC_PROP_USE_LIGHTING_ORIGIN: u32 = 0x2;
pub const STATIC_PROP_IGNORE_NORMALS: u32 = 0x8;
pub const STATIC_PROP_NO_SHADOW: u32 = 0x10;
pub const STATIC_PROP_SCREEN_SPACE_FADE: u32 = 0x20;
pub const STATIC_PROP_NO_PER_VERTEX_LIGHTING: u32 = 0x40;
pub const STATIC_PROP_NO_SELF_SHADOWING: u32 = 0x80;
pub const STATIC_PROP_NO_PER_TEXEL_LIGHTING: u32 = 0x100;

#[derive(Clone, Copy, Debug, Default)]
pub struct LumpInfo {
    pub offset: usize,
    pub len: usize,
    pub version: i32,
    /// uncompressed size when the lump is LZMA-compressed, else 0
    pub fourcc: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub normal: [f32; 3],
    pub dist: f32,
    pub kind: i32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TexData {
    pub reflectivity: [f32; 3],
    pub name_id: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TexInfo {
    /// texels per world unit: s = dot(p, vecs[0].xyz) + vecs[0].w
    pub vecs: [[f32; 4]; 2],
    /// luxels per world unit
    pub lm_vecs: [[f32; 4]; 2],
    pub flags: i32,
    pub texdata: i32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Face {
    pub plane: u16,
    pub side: u8,
    pub first_edge: i32,
    pub num_edges: i16,
    pub texinfo: i16,
    pub dispinfo: i16,
    pub orig_face: i32,
    pub smoothing_groups: u32,
}

impl Face {
    /// The plane the face lies on, facing the way the face does. Source's vbsp stores that
    /// plane directly (side = its low bit); Quake-style compilers store the even plane of the
    /// pair and the side: both come out right here.
    pub fn oriented_plane(&self) -> u16 {
        (self.plane & !1) | (self.side as u16 & 1)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Model {
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub origin: [f32; 3],
    pub headnode: i32,
    pub first_face: i32,
    pub num_faces: i32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Node {
    pub plane: i32,
    pub children: [i32; 2],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Leaf {
    pub contents: i32,
    pub first_leaf_brush: u16,
    pub num_leaf_brushes: u16,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Brush {
    pub first_side: i32,
    pub num_sides: i32,
    pub contents: i32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BrushSide {
    pub plane: u16,
    pub texinfo: i16,
    pub dispinfo: i16,
    pub bevel: bool,
    pub thin: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AreaPortal {
    pub portal_key: u16,
    pub other_area: u16,
    pub first_vert: u16,
    pub num_verts: u16,
    pub plane: i32,
}

#[derive(Clone, Debug, Default)]
pub struct DispInfo {
    pub start: [f32; 3],
    pub vert_start: i32,
    pub tri_start: i32,
    pub power: i32,
    /// holds the Hammer displacement flags (no physics / hull / ray collision)
    pub min_tess: i32,
    pub smoothing_angle: f32,
    pub contents: i32,
    pub map_face: u16,
    pub allowed_verts: [u32; 10],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DispVert {
    pub vec: [f32; 3],
    pub dist: f32,
    pub alpha: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Cubemap {
    pub origin: [i32; 3],
    pub size: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Overlay {
    pub id: i32,
    pub texinfo: i16,
    pub render_order: u16,
    pub faces: Vec<i32>,
    pub u: [f32; 2],
    pub v: [f32; 2],
    pub uv_points: [[f32; 3]; 4],
    pub origin: [f32; 3],
    pub normal: [f32; 3],
}

#[derive(Clone, Debug, Default)]
pub struct Occluder {
    pub flags: i32,
    /// polygons: vertex positions and plane index
    pub polys: Vec<(Vec<[f32; 3]>, i32)>,
}

#[derive(Clone, Debug, Default)]
pub struct StaticProp {
    pub origin: [f32; 3],
    pub angles: [f32; 3],
    pub model: String,
    pub solid: u8,
    pub flags: u32,
    pub skin: i32,
    pub fade_min: f32,
    pub fade_max: f32,
    pub lighting_origin: [f32; 3],
    pub forced_fade_scale: f32,
    pub min_dx: u16,
    pub max_dx: u16,
    pub min_cpu: u8,
    pub max_cpu: u8,
    pub min_gpu: u8,
    pub max_gpu: u8,
    pub diffuse: [u8; 4],
    pub disable_x360: bool,
    pub flags_ex: u32,
    pub scale: f32,
    pub lightmap_res: [u16; 2],
}

/// Which fields a static prop lump has (from its version and struct size).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PropLayout {
    #[default]
    V4,
    V5,
    V6,
    /// L4D: v6 + diffuse modulation
    V7,
    /// Source 2013 / TF2 (stored as version 10, 72 bytes): u32 flags and lightmap resolution
    V10Sdk2013,
    /// L4D2: CPU/GPU levels + diffuse
    V8,
    /// v8 + disable on X360
    V9,
    /// CS:GO: v9 + extra flags
    V10Csgo,
    /// v10 CS:GO + uniform scale
    V11,
}

#[derive(Clone, Debug, Default)]
pub struct StaticProps {
    pub version: u16,
    pub layout: PropLayout,
    pub props: Vec<StaticProp>,
}

#[derive(Clone, Debug, Default)]
pub struct Entity {
    pub kv: Vec<(String, String)>,
}

impl Entity {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.kv.iter().find(|(a, _)| a.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
    pub fn classname(&self) -> &str {
        self.get("classname").unwrap_or("")
    }
    pub fn set(&mut self, k: &str, v: impl Into<String>) {
        match self.kv.iter_mut().find(|(a, _)| a.eq_ignore_ascii_case(k)) {
            Some(slot) => slot.1 = v.into(),
            None => self.kv.push((k.to_string(), v.into())),
        }
    }
    pub fn remove(&mut self, k: &str) -> Option<String> {
        let i = self.kv.iter().position(|(a, _)| a.eq_ignore_ascii_case(k))?;
        Some(self.kv.remove(i).1)
    }
    pub fn vec3(&self, k: &str) -> Option<[f32; 3]> {
        parse_vec3(self.get(k)?)
    }
}

pub fn parse_vec3(s: &str) -> Option<[f32; 3]> {
    let v: Vec<f32> = s.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    (v.len() >= 3).then(|| [v[0], v[1], v[2]])
}

/// The entity lump: `{ "key" "value" ... }` blocks.
pub fn parse_entities(text: &str) -> Vec<Entity> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut cur: Option<Entity> = None;
    let mut pending: Option<String> = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'{' => {
                cur = Some(Entity::default());
                pending = None;
                i += 1;
            }
            b'}' => {
                if let Some(e) = cur.take() {
                    out.push(e);
                }
                i += 1;
            }
            b'"' => {
                let start = i + 1;
                let mut j = start;
                while j < b.len() && b[j] != b'"' {
                    j += 1;
                }
                let s = String::from_utf8_lossy(&b[start..j.min(b.len())]).into_owned();
                i = j + 1;
                if let Some(e) = &mut cur {
                    match pending.take() {
                        None => pending = Some(s),
                        Some(k) => e.kv.push((k, s)),
                    }
                }
            }
            _ => i += 1,
        }
    }
    out
}

#[derive(Default)]
pub struct Bsp {
    pub version: i32,
    pub map_revision: i32,
    /// v21 with L4D2's lump_t field order
    pub l4d2: bool,
    pub lumps: Vec<LumpInfo>,
    /// lumps that were LZMA-compressed
    pub compressed: Vec<usize>,
    pub entities: Vec<Entity>,
    pub planes: Vec<Plane>,
    pub texdata: Vec<TexData>,
    /// material name of each texdata
    pub texnames: Vec<String>,
    pub texinfo: Vec<TexInfo>,
    pub vertexes: Vec<[f32; 3]>,
    pub edges: Vec<[u16; 2]>,
    pub surfedges: Vec<i32>,
    pub faces: Vec<Face>,
    pub orig_faces: Vec<Face>,
    pub face_ids: Vec<u16>,
    pub models: Vec<Model>,
    pub nodes: Vec<Node>,
    pub leafs: Vec<Leaf>,
    pub leaf_brushes: Vec<u16>,
    pub brushes: Vec<Brush>,
    pub brush_sides: Vec<BrushSide>,
    pub area_portals: Vec<AreaPortal>,
    pub clip_portal_verts: Vec<[f32; 3]>,
    pub dispinfo: Vec<DispInfo>,
    pub disp_verts: Vec<DispVert>,
    pub disp_tris: Vec<u16>,
    pub cubemaps: Vec<Cubemap>,
    pub overlays: Vec<Overlay>,
    /// (min, max) fade distance of each overlay, as Hammer's fademindist / fademaxdist
    pub overlay_fades: Vec<[f32; 2]>,
    /// (min CPU, max CPU, min GPU, max GPU) of each overlay
    pub overlay_levels: Vec<[u8; 4]>,
    pub water_overlays: Vec<Overlay>,
    pub occluders: Vec<Occluder>,
    pub static_props: Option<StaticProps>,
    /// game lumps present: (id as text, version, compressed)
    pub game_lumps: Vec<(String, u16, bool)>,
    pub pak: Zip,
    /// problems that did not stop the parse
    pub warnings: Vec<String>,
}

fn fourcc_text(id: i32) -> String {
    id.to_be_bytes().iter().map(|&c| if c.is_ascii_graphic() { c as char } else { '?' }).collect()
}

/// Decompress a lump stored with Valve's LZMA header ("LZMA", size, compressed size, props).
fn decompress(raw: &[u8]) -> FResult<Vec<u8>> {
    let b = Bin::new(raw);
    if raw.len() < 17 || &raw[..4] != b"LZMA" {
        return err("compressed lump without an LZMA header");
    }
    let size = b.u32(4)? as usize;
    let csize = b.u32(8)? as usize;
    let stream = raw.get(17..17 + csize).unwrap_or(&raw[17..]);
    lzma_decode(&raw[12..17], stream, size)
}

fn count(len: usize, size: usize, what: &str) -> FResult<usize> {
    if len % size != 0 {
        return err(format!("{what} lump is {len} bytes, not a multiple of {size}"));
    }
    Ok(len / size)
}

impl Bsp {
    pub fn parse(data: &[u8]) -> FResult<Bsp> {
        let b = Bin::new(data);
        if data.len() < 1036 {
            return err("file too small to be a BSP");
        }
        let ident = b.bytes(0, 4)?;
        if ident != b"VBSP" {
            if ident == b"PSBV" {
                return err("big-endian (console) BSPs are not supported");
            }
            return err("not a Source engine BSP (no VBSP header)");
        }
        let version = b.i32(4)?;
        if !(17..=21).contains(&version) {
            return err(format!("BSP version {version} is not supported (17-21: HL2, Source 2013, TF2, L4D2, CS:GO)"));
        }
        // L4D2 stores lump_t as {version, offset, length, fourcc}; everything else as
        // {offset, length, version, fourcc}. The entity lump's offset tells them apart.
        let l4d2 = version == 21 && (b.i32(8)? as usize) < 1036;
        let mut lumps = Vec::with_capacity(64);
        for i in 0..64 {
            let o = 8 + i * 16;
            let (version, offset, len) = if l4d2 { (b.i32(o)?, b.i32(o + 4)?, b.i32(o + 8)?) } else { (b.i32(o + 8)?, b.i32(o)?, b.i32(o + 4)?) };
            lumps.push(LumpInfo { offset: offset.max(0) as usize, len: len.max(0) as usize, version, fourcc: b.u32(o + 12)? });
        }
        let map_revision = b.i32(1032)?;
        let mut bsp = Bsp {
            version,
            map_revision,
            l4d2,
            lumps,
            compressed: Vec::new(),
            entities: Vec::new(),
            planes: Vec::new(),
            texdata: Vec::new(),
            texnames: Vec::new(),
            texinfo: Vec::new(),
            vertexes: Vec::new(),
            edges: Vec::new(),
            surfedges: Vec::new(),
            faces: Vec::new(),
            orig_faces: Vec::new(),
            face_ids: Vec::new(),
            models: Vec::new(),
            nodes: Vec::new(),
            leafs: Vec::new(),
            leaf_brushes: Vec::new(),
            brushes: Vec::new(),
            brush_sides: Vec::new(),
            area_portals: Vec::new(),
            clip_portal_verts: Vec::new(),
            dispinfo: Vec::new(),
            disp_verts: Vec::new(),
            disp_tris: Vec::new(),
            cubemaps: Vec::new(),
            overlays: Vec::new(),
            overlay_fades: Vec::new(),
            overlay_levels: Vec::new(),
            water_overlays: Vec::new(),
            occluders: Vec::new(),
            static_props: None,
            game_lumps: Vec::new(),
            pak: Zip::default(),
            warnings: Vec::new(),
        };
        let lump = |bsp: &mut Bsp, i: usize| -> FResult<Vec<u8>> {
            let l = bsp.lumps[i];
            if l.len == 0 {
                return Ok(Vec::new());
            }
            let raw = data.get(l.offset..l.offset + l.len).ok_or_else(|| FormatError(format!("lump {i} lies outside the file")))?;
            if l.fourcc != 0 && i != LUMP_GAME_LUMP && raw.starts_with(b"LZMA") {
                bsp.compressed.push(i);
                return decompress(raw).map_err(|e| FormatError(format!("lump {i}: {e}")));
            }
            Ok(raw.to_vec())
        };

        // entities
        let ents = lump(&mut bsp, LUMP_ENTITIES)?;
        bsp.entities = parse_entities(&String::from_utf8_lossy(&ents));

        // planes
        let d = lump(&mut bsp, LUMP_PLANES)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 20, "plane")? {
            let o = i * 20;
            bsp.planes.push(Plane { normal: r.vec3(o)?, dist: r.f32(o + 12)?, kind: r.i32(o + 16)? });
        }

        // texture names
        let strings = lump(&mut bsp, LUMP_TEXDATA_STRING_DATA)?;
        let table = lump(&mut bsp, LUMP_TEXDATA_STRING_TABLE)?;
        let (sb, tb) = (Bin::new(&strings), Bin::new(&table));
        let d = lump(&mut bsp, LUMP_TEXDATA)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 32, "texdata")? {
            let o = i * 32;
            let td = TexData { reflectivity: r.vec3(o)?, name_id: r.i32(o + 12)?, width: r.i32(o + 16)?, height: r.i32(o + 20)? };
            let name = if td.name_id >= 0 && (td.name_id as usize) * 4 + 4 <= table.len() { sb.cstr(tb.i32(td.name_id as usize * 4)?.max(0) as usize) } else { String::new() };
            bsp.texnames.push(name);
            bsp.texdata.push(td);
        }

        let d = lump(&mut bsp, LUMP_TEXINFO)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 72, "texinfo")? {
            let o = i * 72;
            bsp.texinfo.push(TexInfo {
                vecs: [r.vec4(o)?, r.vec4(o + 16)?],
                lm_vecs: [r.vec4(o + 32)?, r.vec4(o + 48)?],
                flags: r.i32(o + 64)?,
                texdata: r.i32(o + 68)?,
            });
        }

        let d = lump(&mut bsp, LUMP_VERTEXES)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 12, "vertex")? {
            bsp.vertexes.push(r.vec3(i * 12)?);
        }
        let d = lump(&mut bsp, LUMP_EDGES)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 4, "edge")? {
            bsp.edges.push([r.u16(i * 4)?, r.u16(i * 4 + 2)?]);
        }
        let d = lump(&mut bsp, LUMP_SURFEDGES)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 4, "surfedge")? {
            bsp.surfedges.push(r.i32(i * 4)?);
        }

        let read_faces = |d: &[u8]| -> FResult<Vec<Face>> {
            let r = Bin::new(d);
            let mut v = Vec::new();
            for i in 0..count(d.len(), 56, "face")? {
                let o = i * 56;
                v.push(Face {
                    plane: r.u16(o)?,
                    side: r.u8(o + 2)?,
                    first_edge: r.i32(o + 4)?,
                    num_edges: r.i16(o + 8)?,
                    texinfo: r.i16(o + 10)?,
                    dispinfo: r.i16(o + 12)?,
                    orig_face: r.i32(o + 44)?,
                    smoothing_groups: r.u32(o + 52)?,
                });
            }
            Ok(v)
        };
        let d = lump(&mut bsp, LUMP_FACES)?;
        bsp.faces = read_faces(&d)?;
        let d = lump(&mut bsp, LUMP_ORIGINALFACES)?;
        bsp.orig_faces = read_faces(&d).unwrap_or_default();
        let d = lump(&mut bsp, LUMP_FACEIDS)?;
        let r = Bin::new(&d);
        for i in 0..d.len() / 2 {
            bsp.face_ids.push(r.u16(i * 2)?);
        }

        let d = lump(&mut bsp, LUMP_MODELS)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 48, "model")? {
            let o = i * 48;
            bsp.models.push(Model { mins: r.vec3(o)?, maxs: r.vec3(o + 12)?, origin: r.vec3(o + 24)?, headnode: r.i32(o + 36)?, first_face: r.i32(o + 40)?, num_faces: r.i32(o + 44)? });
        }
        let d = lump(&mut bsp, LUMP_NODES)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 32, "node")? {
            let o = i * 32;
            bsp.nodes.push(Node { plane: r.i32(o)?, children: [r.i32(o + 4)?, r.i32(o + 8)?] });
        }
        let lv = bsp.lumps[LUMP_LEAFS].version;
        let d = lump(&mut bsp, LUMP_LEAFS)?;
        let r = Bin::new(&d);
        // version 0 leaves carry their ambient lighting (56 bytes)
        let leaf_size = if lv == 0 && d.len() % 56 == 0 { 56 } else { 32 };
        for i in 0..count(d.len(), leaf_size, "leaf")? {
            let o = i * leaf_size;
            bsp.leafs.push(Leaf { contents: r.i32(o)?, first_leaf_brush: r.u16(o + 24)?, num_leaf_brushes: r.u16(o + 26)? });
        }
        let d = lump(&mut bsp, LUMP_LEAFBRUSHES)?;
        let r = Bin::new(&d);
        for i in 0..d.len() / 2 {
            bsp.leaf_brushes.push(r.u16(i * 2)?);
        }
        let d = lump(&mut bsp, LUMP_BRUSHES)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 12, "brush")? {
            let o = i * 12;
            bsp.brushes.push(Brush { first_side: r.i32(o)?, num_sides: r.i32(o + 4)?, contents: r.i32(o + 8)? });
        }
        let d = lump(&mut bsp, LUMP_BRUSHSIDES)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 8, "brush side")? {
            let o = i * 8;
            bsp.brush_sides.push(BrushSide { plane: r.u16(o)?, texinfo: r.i16(o + 2)?, dispinfo: r.i16(o + 4)?, bevel: r.u8(o + 6)? != 0, thin: version >= 21 && r.u8(o + 7)? != 0 });
        }

        let d = lump(&mut bsp, LUMP_AREAPORTALS)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 12, "areaportal")? {
            let o = i * 12;
            bsp.area_portals.push(AreaPortal { portal_key: r.u16(o)?, other_area: r.u16(o + 2)?, first_vert: r.u16(o + 4)?, num_verts: r.u16(o + 6)?, plane: r.i32(o + 8)? });
        }
        let d = lump(&mut bsp, LUMP_CLIPPORTALVERTS)?;
        let r = Bin::new(&d);
        for i in 0..d.len() / 12 {
            bsp.clip_portal_verts.push(r.vec3(i * 12)?);
        }

        // displacements
        let d = lump(&mut bsp, LUMP_DISPINFO)?;
        let r = Bin::new(&d);
        if !d.is_empty() {
            let size = 176;
            for i in 0..count(d.len(), size, "dispinfo")? {
                let o = i * size;
                let mut allowed = [0u32; 10];
                for (k, a) in allowed.iter_mut().enumerate() {
                    *a = r.u32(o + 136 + k * 4)?;
                }
                bsp.dispinfo.push(DispInfo {
                    start: r.vec3(o)?,
                    vert_start: r.i32(o + 12)?,
                    tri_start: r.i32(o + 16)?,
                    power: r.i32(o + 20)?,
                    min_tess: r.i32(o + 24)?,
                    smoothing_angle: r.f32(o + 28)?,
                    contents: r.i32(o + 32)?,
                    map_face: r.u16(o + 36)?,
                    allowed_verts: allowed,
                });
            }
        }
        let d = lump(&mut bsp, LUMP_DISP_VERTS)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 20, "displacement vertex")? {
            let o = i * 20;
            bsp.disp_verts.push(DispVert { vec: r.vec3(o)?, dist: r.f32(o + 12)?, alpha: r.f32(o + 16)? });
        }
        let d = lump(&mut bsp, LUMP_DISP_TRIS)?;
        let r = Bin::new(&d);
        for i in 0..d.len() / 2 {
            bsp.disp_tris.push(r.u16(i * 2)?);
        }

        let d = lump(&mut bsp, LUMP_CUBEMAPS)?;
        let r = Bin::new(&d);
        for i in 0..count(d.len(), 16, "cubemap")? {
            let o = i * 16;
            bsp.cubemaps.push(Cubemap { origin: [r.i32(o)?, r.i32(o + 4)?, r.i32(o + 8)?], size: r.i32(o + 12)? });
        }

        // overlays
        let read_overlays = |d: &[u8], max_faces: usize| -> FResult<Vec<Overlay>> {
            let r = Bin::new(d);
            let size = 8 + max_faces * 4 + 88;
            let mut v = Vec::new();
            for i in 0..count(d.len(), size, "overlay")? {
                let o = i * size;
                let fc = r.u16(o + 6)?;
                let n = (fc & 0x3fff) as usize;
                let mut faces = Vec::new();
                for k in 0..n.min(max_faces) {
                    faces.push(r.i32(o + 8 + k * 4)?);
                }
                let p = o + 8 + max_faces * 4;
                v.push(Overlay {
                    id: r.i32(o)?,
                    texinfo: r.i16(o + 4)?,
                    render_order: fc >> 14,
                    faces,
                    u: [r.f32(p)?, r.f32(p + 4)?],
                    v: [r.f32(p + 8)?, r.f32(p + 12)?],
                    uv_points: [r.vec3(p + 16)?, r.vec3(p + 28)?, r.vec3(p + 40)?, r.vec3(p + 52)?],
                    origin: r.vec3(p + 64)?,
                    normal: r.vec3(p + 76)?,
                });
            }
            Ok(v)
        };
        let d = lump(&mut bsp, LUMP_OVERLAYS)?;
        bsp.overlays = read_overlays(&d, 64)?;
        let d = lump(&mut bsp, LUMP_WATEROVERLAYS)?;
        bsp.water_overlays = read_overlays(&d, 256).unwrap_or_default();
        let d = lump(&mut bsp, LUMP_OVERLAY_FADES)?;
        let r = Bin::new(&d);
        // vbsp squares positive fade distances and stores the others (-1, 0) as they are
        let unsquare = |v: f32| if v > 0.0 { v.sqrt() } else { v };
        for i in 0..d.len() / 8 {
            bsp.overlay_fades.push([unsquare(r.f32(i * 8)?), unsquare(r.f32(i * 8 + 4)?)]);
        }
        let d = lump(&mut bsp, LUMP_OVERLAY_SYSTEM_LEVELS)?;
        for c in d.chunks_exact(4) {
            bsp.overlay_levels.push([c[0], c[1], c[2], c[3]]);
        }

        // occluders
        let ov = bsp.lumps[LUMP_OCCLUSION].version;
        let d = lump(&mut bsp, LUMP_OCCLUSION)?;
        if d.len() >= 12 {
            match Self::parse_occlusion(&d, ov, &bsp.vertexes) {
                Ok(o) => bsp.occluders = o,
                Err(e) => bsp.warnings.push(format!("occluder lump: {e}")),
            }
        }

        // game lumps (static props)
        let gl = bsp.lumps[LUMP_GAME_LUMP];
        if gl.len >= 4 {
            let r = Bin::new(data);
            let n = r.i32(gl.offset)?.max(0) as usize;
            for k in 0..n {
                let o = gl.offset + 4 + k * 16;
                let id = r.i32(o)?;
                let flags = r.u16(o + 4)?;
                let ver = r.u16(o + 6)?;
                let mut ofs = r.i32(o + 8)?.max(0) as usize;
                let len = r.i32(o + 12)?.max(0) as usize;
                // a few builds store offsets relative to the game lump
                if ofs < gl.offset && ofs + len <= gl.len {
                    ofs += gl.offset;
                }
                bsp.game_lumps.push((fourcc_text(id), ver, flags & 1 != 0));
                if fourcc_text(id) != "sprp" || len == 0 {
                    continue;
                }
                let raw = data.get(ofs..ofs + len).ok_or_else(|| FormatError("static prop lump lies outside the file".into()))?;
                let body = if flags & 1 != 0 || raw.starts_with(b"LZMA") { decompress(raw)? } else { raw.to_vec() };
                match Self::parse_static_props(&body, ver) {
                    Ok(p) => bsp.static_props = Some(p),
                    Err(e) => bsp.warnings.push(format!("static props: {e}")),
                }
            }
        }

        let d = lump(&mut bsp, LUMP_PAKFILE)?;
        match Zip::parse(d) {
            Ok(z) => bsp.pak = z,
            Err(e) => bsp.warnings.push(e.to_string()),
        }
        Ok(bsp)
    }

    fn parse_occlusion(d: &[u8], version: i32, verts: &[[f32; 3]]) -> FResult<Vec<Occluder>> {
        let r = Bin::new(d);
        let n = r.i32(0)?.max(0) as usize;
        let osize = if version >= 1 { 40 } else { 36 };
        let mut occ = Vec::new();
        let mut p = 4;
        let mut ranges = Vec::new();
        for _ in 0..n {
            ranges.push((r.i32(p)?, r.i32(p + 4)?.max(0) as usize, r.i32(p + 8)?.max(0) as usize));
            p += osize;
        }
        let np = r.i32(p)?.max(0) as usize;
        p += 4;
        let mut polys = Vec::new();
        for _ in 0..np {
            polys.push((r.i32(p)?.max(0) as usize, r.i32(p + 4)?.max(0) as usize, r.i32(p + 8)?));
            p += 12;
        }
        let ni = r.i32(p)?.max(0) as usize;
        p += 4;
        let mut idx = Vec::with_capacity(ni);
        for _ in 0..ni {
            idx.push(r.i32(p)?.max(0) as usize);
            p += 4;
        }
        for (flags, first, cnt) in ranges {
            let mut o = Occluder { flags, polys: Vec::new() };
            for &(fv, vc, plane) in polys.iter().skip(first).take(cnt) {
                let pts: Vec<[f32; 3]> = idx.iter().skip(fv).take(vc).filter_map(|&i| verts.get(i).copied()).collect();
                o.polys.push((pts, plane));
            }
            occ.push(o);
        }
        Ok(occ)
    }

    fn parse_static_props(d: &[u8], version: u16) -> FResult<StaticProps> {
        let r = Bin::new(d);
        let nd = r.i32(0)?.max(0) as usize;
        let mut names = Vec::with_capacity(nd);
        for i in 0..nd {
            names.push(r.fixed_str(4 + i * 128, 128)?);
        }
        let mut p = 4 + nd * 128;
        let nl = r.i32(p)?.max(0) as usize;
        p += 4 + nl * 2;
        let np = r.i32(p)?.max(0) as usize;
        p += 4;
        let mut out = StaticProps { version, layout: PropLayout::V4, props: Vec::new() };
        if np == 0 {
            return Ok(out);
        }
        let size = (d.len() - p) / np;
        out.layout = match (version, size) {
            (4, 56) => PropLayout::V4,
            (5, 60) => PropLayout::V5,
            (6, 64) => PropLayout::V6,
            (7, 68) => PropLayout::V7,
            (7 | 10, 72) => PropLayout::V10Sdk2013,
            (8, 68) => PropLayout::V8,
            (9, 72) => PropLayout::V9,
            (10, 76) => PropLayout::V10Csgo,
            (11, 80) => PropLayout::V11,
            _ => return err(format!("version {version} static props with {size}-byte entries are not supported")),
        };
        use PropLayout::*;
        for i in 0..np {
            let o = p + i * size;
            let mut s = StaticProp {
                origin: r.vec3(o)?,
                angles: r.vec3(o + 12)?,
                model: names.get(r.u16(o + 24)? as usize).cloned().unwrap_or_default(),
                solid: r.u8(o + 30)?,
                flags: r.u8(o + 31)? as u32,
                skin: r.i32(o + 32)?,
                fade_min: r.f32(o + 36)?,
                fade_max: r.f32(o + 40)?,
                lighting_origin: r.vec3(o + 44)?,
                forced_fade_scale: 1.0,
                scale: 1.0,
                diffuse: [255; 4],
                ..Default::default()
            };
            if out.layout != V4 {
                s.forced_fade_scale = r.f32(o + 56)?;
            }
            match out.layout {
                V6 | V7 | V10Sdk2013 => {
                    s.min_dx = r.u16(o + 60)?;
                    s.max_dx = r.u16(o + 62)?;
                }
                V8 | V9 | V10Csgo | V11 => {
                    let c = r.bytes(o + 60, 4)?;
                    (s.min_cpu, s.max_cpu, s.min_gpu, s.max_gpu) = (c[0], c[1], c[2], c[3]);
                }
                _ => {}
            }
            match out.layout {
                V7 | V8 | V9 | V10Csgo | V11 => {
                    let c = r.bytes(o + 64, 4)?;
                    s.diffuse = [c[0], c[1], c[2], c[3]];
                }
                V10Sdk2013 => {
                    s.flags = r.u32(o + 64)?;
                    s.lightmap_res = [r.u16(o + 68)?, r.u16(o + 70)?];
                }
                _ => {}
            }
            if matches!(out.layout, V9 | V10Csgo | V11) {
                s.disable_x360 = r.u8(o + 68)? != 0;
            }
            if matches!(out.layout, V10Csgo | V11) {
                s.flags_ex = r.u32(o + 72)?;
            }
            if out.layout == V11 {
                s.scale = r.f32(o + 76)?;
            }
            out.props.push(s);
        }
        Ok(out)
    }

    pub fn texname(&self, texinfo: i32) -> Option<&str> {
        let ti = self.texinfo.get(usize::try_from(texinfo).ok()?)?;
        self.texnames.get(usize::try_from(ti.texdata).ok()?).map(|s| s.as_str())
    }

    /// The vertices of a face, in order.
    pub fn face_verts(&self, f: &Face) -> Vec<[f32; 3]> {
        let mut v = Vec::with_capacity(f.num_edges.max(0) as usize);
        for k in 0..f.num_edges.max(0) as usize {
            let Some(&se) = self.surfedges.get(f.first_edge as usize + k) else { break };
            let Some(e) = self.edges.get(se.unsigned_abs() as usize) else { break };
            let vi = if se >= 0 { e[0] } else { e[1] };
            if let Some(p) = self.vertexes.get(vi as usize) {
                v.push(*p);
            }
        }
        v
    }

    /// Every brush index reachable from a model's head node (through its leaves).
    pub fn model_brushes(&self, model: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let Some(m) = self.models.get(model) else { return out };
        let mut seen = vec![false; self.brushes.len()];
        let mut stack = vec![m.headnode];
        let mut guard = 0usize;
        while let Some(n) = stack.pop() {
            guard += 1;
            if guard > 4 * (self.nodes.len() + self.leafs.len()) + 16 {
                break;
            }
            if n >= 0 {
                if let Some(node) = self.nodes.get(n as usize) {
                    stack.push(node.children[0]);
                    stack.push(node.children[1]);
                }
            } else {
                let Some(leaf) = self.leafs.get((-1 - n) as usize) else { continue };
                for k in 0..leaf.num_leaf_brushes as usize {
                    if let Some(&bi) = self.leaf_brushes.get(leaf.first_leaf_brush as usize + k) {
                        let bi = bi as usize;
                        if bi < seen.len() && !seen[bi] {
                            seen[bi] = true;
                            out.push(bi);
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }
}
