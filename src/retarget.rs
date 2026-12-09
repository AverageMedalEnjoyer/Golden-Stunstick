//! Animation retargeting: an animation made for one skeleton played on another (a Half-Life 2
//! citizen's idle on Team Fortress 2's scout, say).
//!
//! 1. Every bone gets a *role* from its name: pelvis, spine 1..n, neck, head, clavicle, upper
//!    arm, forearm, hand, finger segments, thigh, calf, foot, toe, and its side. This reads Valve
//!    biped (`ValveBiped.Bip01_L_Forearm`), TF2 (`bip_lowerArm_L`), Mixamo
//!    (`mixamorig:LeftForeArm`) and most hand-made rigs; helper, jiggle, weapon and face bones get
//!    none. Target bones are mapped to source bones by exact name first, then by role
//!    ([`auto_map`]); every pair can be changed by hand.
//! 2. Both reference poses are turned into animation space (up +Z, facing +X) by a *body frame*
//!    worked out from the pelvis -> head direction and the left / right limbs ([`body_frame`]):
//!    a reference pose can lie down (TF2's are Y-up), animations always stand.
//! 3. *Match rest poses* ([`RestMatch`]): the target's reference pose is bent, bone by bone, so
//!    each mapped arm and leg bone points the same way as its source bone (A-pose against T-pose
//!    arms, say). The pelvis, spine, neck and head keep the target's own posture by default.
//! 4. Every frame, each mapped bone gets the world-space rotation its source bone made away from
//!    the source's reference pose, on top of the target's (matched) reference pose. The pelvis
//!    and root bones also follow the source's position, scaled by the ratio of the hip heights;
//!    every other bone keeps the target's own bone lengths. Unmapped bones keep the target's
//!    reference pose relative to their parent.
//! 5. Hand-made [`Correction`]s turn or move single bones on every frame.

use crate::anim::{AnimDoc, Ease, Keyframe, Rig};
use crate::formats::mdl::Mdl;
use crate::formats::smd::{Smd, SmdNode};
use glam::{Affine3A, Mat3, Quat, Vec3};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Skeleton
// ---------------------------------------------------------------------------

/// Bone names, parents and the reference (bind) pose, local to each parent.
#[derive(Clone, Debug, Default)]
pub struct Skeleton {
    pub names: Vec<String>,
    pub parents: Vec<i32>,
    pub bind: Vec<(Vec3, Quat)>,
}

impl Skeleton {
    pub fn from_mdl(mdl: &Mdl) -> Skeleton {
        Skeleton { names: mdl.bones.iter().map(|b| b.name.clone()).collect(), parents: mdl.bones.iter().map(|b| b.parent).collect(), bind: mdl.bones.iter().map(|b| (b.pos, b.quat)).collect() }
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn index(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n.eq_ignore_ascii_case(name))
    }

    /// The parent of bone `i` (parents always come before their children, as in an MDL).
    pub fn parent(&self, i: usize) -> Option<usize> {
        usize::try_from(*self.parents.get(i)?).ok().filter(|&p| p < i)
    }

    pub fn children(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        (i + 1..self.len()).filter(move |&c| self.parent(c) == Some(i))
    }

    pub fn depth(&self, i: usize) -> usize {
        let mut d = 0;
        let mut p = self.parent(i);
        while let Some(x) = p {
            d += 1;
            p = self.parent(x);
        }
        d
    }

    /// Is `a` above `b` in the hierarchy?
    pub fn is_ancestor(&self, a: usize, b: usize) -> bool {
        let mut p = self.parent(b);
        while let Some(x) = p {
            if x == a {
                return true;
            }
            p = self.parent(x);
        }
        false
    }

    /// World transforms of a local pose (missing bones use the reference pose).
    pub fn world(&self, pose: &[(Vec3, Quat)]) -> Vec<Affine3A> {
        let mut out: Vec<Affine3A> = Vec::with_capacity(self.len());
        for i in 0..self.len() {
            let (p, q) = pose.get(i).copied().unwrap_or(self.bind[i]);
            let l = Affine3A::from_rotation_translation(q, p);
            out.push(match self.parent(i) {
                Some(pi) => out[pi] * l,
                None => l,
            });
        }
        out
    }
}

fn rot_of(a: &Affine3A) -> Quat {
    a.to_scale_rotation_translation().1.normalize()
}

// ---------------------------------------------------------------------------
// Bone roles
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Center,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Pelvis,
    Spine,
    Neck,
    Head,
    Clavicle,
    UpperArm,
    Forearm,
    Hand,
    /// 0 thumb, 1 index, 2 middle, 3 ring, 4 pinky
    Finger(u8),
    Thigh,
    Calf,
    Foot,
    Toe,
}

/// What a bone is in a humanoid body. `index` / `count` number the bones of a chain (spine bones
/// from the pelvis up, finger segments from the hand out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Role {
    pub part: Part,
    pub side: Side,
    pub index: u8,
    pub count: u8,
}

impl Role {
    pub fn label(&self) -> String {
        let part = match self.part {
            Part::Pelvis => "pelvis".to_string(),
            Part::Spine => format!("spine {}/{}", self.index + 1, self.count),
            Part::Neck => "neck".into(),
            Part::Head => "head".into(),
            Part::Clavicle => "clavicle".into(),
            Part::UpperArm => "upper arm".into(),
            Part::Forearm => "forearm".into(),
            Part::Hand => "hand".into(),
            Part::Finger(f) => format!("{} {}", ["thumb", "index finger", "middle finger", "ring finger", "pinky"][(f as usize).min(4)], self.index + 1),
            Part::Thigh => "thigh".into(),
            Part::Calf => "calf".into(),
            Part::Foot => "foot".into(),
            Part::Toe => "toe".into(),
        };
        let s = match self.side {
            Side::Left => format!("left {part}"),
            Side::Right => format!("right {part}"),
            Side::Center => part,
        };
        let mut c = s.chars();
        c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
    }
}

/// Lower-case words of a bone name, split at punctuation, camelCase and digits:
/// `ValveBiped.Bip01_L_UpperArm` -> valve biped bip 01 l upper arm.
fn tokens(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for c in name.chars() {
        let boundary = match prev {
            None => false,
            Some(p) => !c.is_ascii_alphanumeric() || !p.is_ascii_alphanumeric() || (p.is_ascii_lowercase() && c.is_ascii_uppercase()) || (p.is_ascii_digit() != c.is_ascii_digit()),
        };
        if boundary && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if c.is_ascii_alphanumeric() {
            cur.push(c.to_ascii_lowercase());
        }
        prev = Some(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The part a bone name describes, with a priority (higher wins when several bones claim the
/// same part: `Forearm` beats the Valve biped `Elbow` helper) and its side.
fn classify(name: &str) -> Option<(Part, u8, Side)> {
    let t = tokens(name);
    let s: String = t.concat();
    let tok = |k: &str| t.iter().any(|x| x == k);
    let starts = |k: &str| t.iter().any(|x| x.starts_with(k));
    const SKIP_IN: [&str; 30] = [
        "helper", "hlp", "jiggle", "attach", "weapon", "prp", "twist", "ulna", "bicep", "trapez", "dummy", "eyelid", "brow", "cheek", "tongue", "hair", "cape", "skirt", "handle", "pouch", "backpack", "tail", "camera", "effect", "medal", "dogtag", "pupil", "teeth", "holster", "ponytail",
    ];
    const SKIP_TOK: [&str; 16] = ["eye", "eyes", "jaw", "lip", "lips", "ear", "ears", "hat", "cam", "nub", "end", "bag", "pack", "mouth", "nose", "tip"];
    if SKIP_IN.iter().any(|k| s.contains(k)) || SKIP_TOK.iter().any(|k| tok(k)) {
        return None;
    }
    let left = tok("l") || tok("left") || tok("lft");
    let right = tok("r") || tok("right") || tok("rt");
    let side = match (left, right) {
        (true, false) => Side::Left,
        (false, true) => Side::Right,
        _ => Side::Center,
    };
    // fingers first: Mixamo's "LeftHandIndex1" also says "hand"
    let finger = if starts("thumb") {
        Some(0)
    } else if starts("index") {
        Some(1)
    } else if starts("middle") {
        Some(2)
    } else if starts("ring") {
        Some(3)
    } else if starts("pinky") || starts("pinkie") || starts("little") {
        Some(4)
    } else {
        // Valve biped: Finger0, Finger01, Finger02 (thumb), Finger1x (index)...
        t.iter().position(|x| x == "finger" || x == "fingers").and_then(|i| t.get(i + 1)).and_then(|d| d.chars().next()).and_then(|c| c.to_digit(10)).map(|d| d.min(4) as u8)
    };
    if let Some(f) = finger {
        return Some((Part::Finger(f), 3, side));
    }
    let limb = side != Side::Center;
    let (part, prio) = if starts("toe") {
        (Part::Toe, 3)
    } else if starts("foot") {
        (Part::Foot, 3)
    } else if tok("ankle") {
        (Part::Foot, 2)
    } else if tok("hand") {
        (Part::Hand, 3)
    } else if tok("wrist") {
        (Part::Hand, 1)
    } else if s.contains("forearm") || s.contains("lowerarm") {
        (Part::Forearm, 3)
    } else if tok("elbow") {
        (Part::Forearm, 1)
    } else if s.contains("upperarm") || s.contains("uparm") {
        (Part::UpperArm, 3)
    } else if tok("arm") {
        (Part::UpperArm, 2)
    } else if starts("clavicle") || tok("collar") || tok("collarbone") {
        (Part::Clavicle, 3)
    } else if tok("shoulder") {
        (Part::Clavicle, 1)
    } else if tok("thigh") || s.contains("upleg") || s.contains("upperleg") {
        (Part::Thigh, 3)
    } else if tok("hip") && limb {
        (Part::Thigh, 2)
    } else if tok("calf") || tok("shin") || s.contains("lowerleg") {
        (Part::Calf, 3)
    } else if tok("knee") {
        (Part::Calf, 2)
    } else if tok("leg") {
        (Part::Calf, 1)
    } else if tok("pelvis") || tok("hips") {
        (Part::Pelvis, 3)
    } else if tok("hip") {
        (Part::Pelvis, 2)
    } else if starts("spine") || tok("chest") || tok("torso") || tok("abdomen") {
        (Part::Spine, 3)
    } else if starts("neck") {
        (Part::Neck, 3)
    } else if tok("head") {
        (Part::Head, 3)
    } else {
        return None;
    };
    let central = matches!(part, Part::Pelvis | Part::Spine | Part::Neck | Part::Head);
    if central && limb {
        return None;
    }
    Some((part, prio, side))
}

/// The role of every bone (`None` for bones that are not part of a humanoid body, or lost to a
/// better candidate for the same part).
pub fn roles(sk: &Skeleton) -> Vec<Option<Role>> {
    let n = sk.len();
    let mut out: Vec<Option<Role>> = vec![None; n];
    let mut groups: HashMap<(Part, Side), Vec<(usize, u8)>> = HashMap::new();
    for i in 0..n {
        if let Some((part, prio, side)) = classify(&sk.names[i]) {
            groups.entry((part, side)).or_default().push((i, prio));
        }
    }
    for ((part, side), mut bones) in groups {
        if matches!(part, Part::Spine | Part::Finger(_)) {
            // chains, ordered from the body outwards
            bones.sort_by_key(|&(i, _)| (sk.depth(i), i));
            let count = bones.len().min(255) as u8;
            for (k, (i, _)) in bones.into_iter().enumerate().take(255) {
                out[i] = Some(Role { part, side, index: k as u8, count });
            }
        } else if let Some(&(i, _)) = bones.iter().min_by_key(|&&(i, prio)| (std::cmp::Reverse(prio), sk.depth(i), i)) {
            out[i] = Some(Role { part, side, index: 0, count: 1 });
        }
    }
    out
}

fn find_role(roles: &[Option<Role>], part: Part, side: Side) -> Option<usize> {
    roles.iter().position(|r| r.is_some_and(|r| r.part == part && r.side == side && r.index == 0))
}

/// Map every target bone to a source bone: the bone with the same name, otherwise the bone
/// with the same role (spine bones spread proportionally when the chains differ in length).
pub fn auto_map(src: &Skeleton, src_roles: &[Option<Role>], tgt: &Skeleton, tgt_roles: &[Option<Role>]) -> Vec<Option<usize>> {
    let mut map: Vec<Option<usize>> = (0..tgt.len()).map(|t| src.index(&tgt.names[t])).collect();
    let mut src_spine: Vec<(usize, u8)> = (0..src.len()).filter_map(|s| src_roles[s].filter(|r| r.part == Part::Spine).map(|r| (s, r.index))).collect();
    src_spine.sort_by_key(|&(_, k)| k);
    for t in 0..tgt.len() {
        if map[t].is_some() {
            continue;
        }
        let Some(r) = tgt_roles[t] else { continue };
        map[t] = match r.part {
            Part::Spine if !src_spine.is_empty() => {
                let last = src_spine.len() - 1;
                let k = if r.count <= 1 { last } else { ((r.index as f32) * last as f32 / (r.count - 1) as f32).round() as usize };
                Some(src_spine[k.min(last)].0)
            }
            _ => (0..src.len()).find(|&s| src_roles[s].is_some_and(|q| q.part == r.part && q.side == r.side && q.index == r.index)),
        };
    }
    map
}

/// Map only bones with the same name.
pub fn name_map(src: &Skeleton, tgt: &Skeleton) -> Vec<Option<usize>> {
    (0..tgt.len()).map(|t| src.index(&tgt.names[t])).collect()
}

// ---------------------------------------------------------------------------
// Body frame
// ---------------------------------------------------------------------------

/// Rotation taking a skeleton's reference pose into animation space: the body's up direction
/// (pelvis -> head) onto +Z and its left side onto +Y, so it faces +X like every Source
/// animation. Identity when the skeleton has no pelvis / head to go by.
pub fn body_frame(sk: &Skeleton, roles: &[Option<Role>]) -> Quat {
    if sk.is_empty() {
        return Quat::IDENTITY;
    }
    let w = sk.world(&sk.bind);
    let pos = |i: usize| Vec3::from(w[i].translation);
    let last_spine = roles.iter().enumerate().filter(|(_, r)| r.is_some_and(|r| r.part == Part::Spine)).max_by_key(|(_, r)| r.map(|r| r.index)).map(|(i, _)| i);
    let bottom = find_role(roles, Part::Pelvis, Side::Center).or_else(|| (0..sk.len()).find(|&i| sk.parent(i).is_none()));
    let top = find_role(roles, Part::Head, Side::Center).or_else(|| find_role(roles, Part::Neck, Side::Center)).or(last_spine);
    let up = match (bottom, top) {
        (Some(b), Some(t)) if b != t => (pos(t) - pos(b)).normalize_or_zero(),
        _ => Vec3::ZERO,
    };
    if up == Vec3::ZERO {
        return Quat::IDENTITY;
    }
    let mut left = Vec3::ZERO;
    for part in [Part::Clavicle, Part::UpperArm, Part::Forearm, Part::Hand, Part::Thigh, Part::Calf, Part::Foot] {
        if let (Some(l), Some(r)) = (find_role(roles, part, Side::Left), find_role(roles, part, Side::Right)) {
            left += pos(l) - pos(r);
        }
    }
    left -= up * left.dot(up);
    if left.length() < 1e-3 {
        // no left / right limbs: only stand the body up
        return Quat::from_rotation_arc(up, Vec3::Z);
    }
    let left = left.normalize();
    let fwd = left.cross(up);
    Quat::from_mat3(&Mat3::from_cols(fwd, left, up).transpose()).normalize()
}

/// Height of the pelvis above the feet in the reference pose (in animation space).
fn hip_height(sk: &Skeleton, roles: &[Option<Role>], frame: Quat) -> Option<f32> {
    if sk.is_empty() {
        return None;
    }
    let w = sk.world(&sk.bind);
    let z = |i: usize| (frame * Vec3::from(w[i].translation)).z;
    let pelvis = find_role(roles, Part::Pelvis, Side::Center).or_else(|| (0..sk.len()).find(|&i| sk.parent(i).is_none()))?;
    let feet: Vec<usize> = (0..sk.len()).filter(|&i| roles[i].is_some_and(|r| matches!(r.part, Part::Foot | Part::Toe))).collect();
    let low = if feet.is_empty() { (0..sk.len()).map(z).fold(f32::MAX, f32::min) } else { feet.iter().map(|&i| z(i)).fold(f32::MAX, f32::min) };
    let h = z(pelvis) - low;
    (h > 1e-3).then_some(h)
}

// ---------------------------------------------------------------------------
// Retargeting
// ---------------------------------------------------------------------------

/// How much a mapped child is worth aiming a bone at when matching rest poses: the pelvis aims
/// up the spine (not at a thigh), the chest at the neck (not a clavicle), a hand at its middle
/// finger.
fn aim_priority(r: Option<Role>) -> i32 {
    match r.map(|r| r.part) {
        Some(Part::Spine) => 10,
        Some(Part::Neck) => 9,
        Some(Part::Head) => 8,
        Some(Part::Forearm | Part::Hand | Part::Calf | Part::Foot | Part::Toe) => 7,
        Some(Part::Finger(2)) => 6,
        Some(Part::UpperArm | Part::Thigh | Part::Finger(1)) => 5,
        Some(Part::Finger(3)) => 4,
        Some(Part::Finger(_)) => 3,
        Some(Part::Clavicle) => 2,
        Some(Part::Pelvis) => 1,
        None => 0,
    }
}

/// A target bone's aim for matching rest poses: its nearest mapped descendant (through
/// unmapped bones) whose source bone lies below the bone's own source bone.
fn aim_pair(src: &Skeleton, tgt: &Skeleton, tgt_roles: &[Option<Role>], map: &[Option<usize>], t: usize, s: usize) -> Option<(usize, usize)> {
    let mut best: Option<(i32, usize, usize)> = None;
    let mut stack: Vec<usize> = tgt.children(t).collect();
    while let Some(c) = stack.pop() {
        match map[c] {
            Some(cs) if cs != s && cs < src.len() && src.is_ancestor(s, cs) => {
                let pr = aim_priority(tgt_roles[c]);
                if best.is_none_or(|b| pr > b.0 || (pr == b.0 && c < b.1)) {
                    best = Some((pr, c, cs));
                }
            }
            Some(_) => {}
            None => stack.extend(tgt.children(c)),
        }
    }
    best.map(|b| (b.1, b.2))
}

/// Which mapped bones *Match rest poses* bends to point the way their source bones do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestMatch {
    /// arms, legs, hands, fingers and clavicles. The pelvis, spine, neck and head keep the
    /// target's own posture: a straight Half-Life 2 spine would tilt a TF2 pelvis back and bend
    /// its spine into a shrimp
    #[default]
    Limbs,
    /// every mapped bone
    All,
    /// none: the rotations are copied onto the target's own reference pose
    Off,
}

impl RestMatch {
    pub const ALL: [RestMatch; 3] = [RestMatch::Limbs, RestMatch::All, RestMatch::Off];

    pub fn label(self) -> &'static str {
        match self {
            RestMatch::Limbs => "Arms and legs",
            RestMatch::All => "Every bone",
            RestMatch::Off => "Off",
        }
    }

    fn applies(self, role: Option<Role>) -> bool {
        match self {
            RestMatch::Off => false,
            RestMatch::All => true,
            RestMatch::Limbs => role.is_some_and(|r| !matches!(r.part, Part::Pelvis | Part::Spine | Part::Neck | Part::Head)),
        }
    }
}

/// A hand-made fix for one target bone, applied to every frame on top of the retargeted motion.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Correction {
    /// degrees about the body's axes in the target's (stood up) reference pose, which then move
    /// with the bone: x = tilt forward (+) / back, y = lean left (+) / right, z = turn left (+) /
    /// right
    pub turn: Vec3,
    /// units forward, left and up in the parent bone's reference frame (for a root bone: the
    /// animation's own axes)
    pub shift: Vec3,
    /// the bones below follow the turn. Off: only this bone turns (bones below it that follow no
    /// source bone, such as attachments, still move with it)
    pub carry: bool,
}

impl Correction {
    pub fn is_none(&self) -> bool {
        self.turn == Vec3::ZERO && self.shift == Vec3::ZERO
    }

    /// The turn in animation space (forward +X, left +Y, up +Z).
    fn rotation(&self) -> Quat {
        let r = self.turn * (std::f32::consts::PI / 180.0);
        Quat::from_rotation_z(r.z) * Quat::from_rotation_y(r.x) * Quat::from_rotation_x(-r.y)
    }
}

/// A bone map turned into everything needed to retarget frame after frame.
pub struct Retarget {
    /// target bone -> source bone
    pub map: Vec<Option<usize>>,
    /// per target bone (missing = none)
    pub corrections: Vec<Correction>,
    /// root motion scale: target hip height / source hip height (or the given scale)
    pub scale: f32,
    /// the hip height ratio worked out from the two skeletons
    pub auto_scale: f32,
    /// source reference pose rotations in animation space (world)
    src_rest_rot: Vec<Quat>,
    /// target reference pose rotations in animation space (world), matched to the source's
    tgt_rest_rot: Vec<Quat>,
    tgt_frame: Quat,
    /// target bones that take their position from the source (pelvis and root bones)
    moves: Vec<bool>,
    /// per target bone: the scale for how far the animation moves its source bone away from
    /// its reference offset (TF2 animations stretch the spine and move dogtags, backpacks and
    /// weapon bones): the bone length ratio
    stretch: Vec<f32>,
    /// the source's reference offsets (each bone in its parent)
    src_offset: Vec<Vec3>,
    src_parent: Vec<Option<usize>>,
}

impl Retarget {
    /// `scale` overrides the hip height ratio for root motion.
    pub fn new(src: &Skeleton, src_roles: &[Option<Role>], tgt: &Skeleton, tgt_roles: &[Option<Role>], map: Vec<Option<usize>>, match_rest: RestMatch, scale: Option<f32>) -> Retarget {
        let gs = body_frame(src, src_roles);
        let gt = body_frame(tgt, tgt_roles);
        let src_rest: Vec<Affine3A> = src.world(&src.bind).into_iter().map(|w| Affine3A::from_quat(gs) * w).collect();
        let tgt_bind_w = tgt.world(&tgt.bind);
        let nt = tgt.len();
        let map: Vec<Option<usize>> = (0..nt).map(|t| map.get(t).copied().flatten().filter(|&s| s < src.len())).collect();
        let mut rot = vec![Quat::IDENTITY; nt];
        for t in 0..nt {
            let mut r = match tgt.parent(t) {
                Some(p) => rot[p] * tgt.bind[t].1,
                None => gt * tgt.bind[t].1,
            };
            if match_rest.applies(tgt_roles[t]) {
                if let Some(s) = map[t] {
                    if let Some((c, cs)) = aim_pair(src, tgt, tgt_roles, &map, t, s) {
                        let local_dir = tgt_bind_w[t].inverse().transform_point3(Vec3::from(tgt_bind_w[c].translation));
                        let want = Vec3::from(src_rest[cs].translation) - Vec3::from(src_rest[s].translation);
                        let cur = r * local_dir;
                        if cur.length() > 0.01 && want.length() > 0.01 {
                            r = Quat::from_rotation_arc(cur.normalize(), want.normalize()) * r;
                        }
                    }
                }
            }
            rot[t] = r.normalize();
        }
        let moves: Vec<bool> = (0..nt).map(|t| map[t].is_some() && (tgt.parent(t).is_none() || tgt_roles[t].is_some_and(|r| r.part == Part::Pelvis))).collect();
        let auto_scale = match (hip_height(src, src_roles, gs), hip_height(tgt, tgt_roles, gt)) {
            (Some(hs), Some(ht)) => ht / hs,
            _ => 1.0,
        };
        let stretch = (0..nt)
            .map(|t| match map[t] {
                Some(s) if !moves[t] => {
                    let (ls, lt) = (src.bind[s].0.length(), tgt.bind[t].0.length());
                    if ls > 0.5 && lt > 0.5 { (lt / ls).clamp(0.25, 4.0) } else { auto_scale }
                }
                _ => 0.0,
            })
            .collect();
        Retarget {
            map,
            corrections: vec![Correction::default(); nt],
            scale: scale.unwrap_or(auto_scale),
            auto_scale,
            src_rest_rot: src_rest.iter().map(rot_of).collect(),
            tgt_rest_rot: rot,
            tgt_frame: gt,
            moves,
            stretch,
            src_offset: src.bind.iter().map(|b| b.0).collect(),
            src_parent: (0..src.len()).map(|i| src.parent(i)).collect(),
        }
    }

    /// The target's local pose for one source frame (`src_world`: the source skeleton's world
    /// transforms in animation space).
    pub fn frame(&self, tgt: &Skeleton, src_world: &[Affine3A]) -> Vec<(Vec3, Quat)> {
        let n = tgt.len();
        let mut local: Vec<(Vec3, Quat)> = Vec::with_capacity(n);
        let mut world: Vec<Affine3A> = Vec::with_capacity(n);
        for t in 0..n {
            let parent = tgt.parent(t).map(|p| world[p]).unwrap_or(Affine3A::IDENTITY);
            let l = match self.map.get(t).copied().flatten().filter(|&s| s < src_world.len() && s < self.src_rest_rot.len()) {
                Some(s) => {
                    let sw = src_world[s];
                    let delta = rot_of(&sw) * self.src_rest_rot[s].inverse();
                    let wr = (delta * self.tgt_rest_rot[t]).normalize();
                    let wp = if self.moves[t] {
                        Vec3::from(sw.translation) * self.scale
                    } else {
                        // the target's own bone length, plus however far the animation moves
                        // the source bone away from its reference offset (scaled)
                        let moved = match self.src_parent[s] {
                            Some(sp) => Vec3::from(sw.translation) - src_world[sp].transform_point3(self.src_offset[s]),
                            None => Vec3::ZERO,
                        };
                        parent.transform_point3(tgt.bind[t].0) + moved * self.stretch[t]
                    };
                    (parent.inverse().transform_point3(wp), (rot_of(&parent).inverse() * wr).normalize())
                }
                None => match tgt.parent(t) {
                    Some(_) => tgt.bind[t],
                    None => (self.tgt_frame * tgt.bind[t].0, (self.tgt_frame * tgt.bind[t].1).normalize()),
                },
            };
            world.push(parent * Affine3A::from_rotation_translation(l.1, l.0));
            local.push(l);
        }
        self.correct(tgt, &mut local);
        local
    }

    /// Apply the hand-made corrections to a local pose (parents before children).
    fn correct(&self, tgt: &Skeleton, local: &mut [(Vec3, Quat)]) {
        for t in 0..local.len().min(self.corrections.len()) {
            let c = self.corrections[t];
            if c.is_none() {
                continue;
            }
            // the turn about the body's axes, as seen from the bone's own (rest) axes
            let rest = self.tgt_rest_rot[t];
            let q = (rest.inverse() * c.rotation() * rest).normalize();
            local[t].1 = (local[t].1 * q).normalize();
            let parent_rest = tgt.parent(t).map(|p| self.tgt_rest_rot[p]).unwrap_or(Quat::IDENTITY);
            local[t].0 += parent_rest.inverse() * c.shift;
            if !c.carry {
                // mapped bones below keep their own (source driven) rotation
                let undo = q.inverse();
                for ch in tgt.children(t).filter(|&ch| self.map.get(ch).copied().flatten().is_some()).collect::<Vec<_>>() {
                    local[ch].1 = (undo * local[ch].1).normalize();
                }
            }
        }
    }

    /// The target's reference pose as the animation sees it (stood up, matched to the source),
    /// with the corrections: what the retargeted animation starts from.
    pub fn rest_pose(&self, tgt: &Skeleton) -> Vec<(Vec3, Quat)> {
        let mut local: Vec<(Vec3, Quat)> = (0..tgt.len())
            .map(|t| match tgt.parent(t) {
                Some(p) => (tgt.bind[t].0, (self.tgt_rest_rot[p].inverse() * self.tgt_rest_rot[t]).normalize()),
                None => (self.tgt_frame * tgt.bind[t].0, self.tgt_rest_rot[t]),
            })
            .collect();
        self.correct(tgt, &mut local);
        local
    }

    pub fn mapped(&self) -> usize {
        self.map.iter().filter(|m| m.is_some()).count()
    }
}

/// Blend between the poses of two neighbouring frames (`frame` may be fractional).
pub fn sample(frames: &[Vec<(Vec3, Quat)>], frame: f32) -> Option<Vec<(Vec3, Quat)>> {
    let n = frames.len();
    if n == 0 {
        return None;
    }
    let f = frame.clamp(0.0, (n - 1) as f32);
    let i0 = f.floor() as usize;
    let i1 = (i0 + 1).min(n - 1);
    let t = f - i0 as f32;
    if t < 1e-4 || i0 == i1 {
        return Some(frames[i0].clone());
    }
    Some(
        frames[i0]
            .iter()
            .zip(&frames[i1])
            .map(|(a, b)| {
                let qb = if a.1.dot(b.1) < 0.0 { -b.1 } else { b.1 };
                (a.0.lerp(b.0, t), a.1.slerp(qb, t).normalize())
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

fn nodes(mdl: &Mdl) -> Vec<SmdNode> {
    mdl.bones.iter().map(|b| SmdNode { name: b.name.clone(), parent: b.parent }).collect()
}

/// The retargeted frames (local poses in animation space) as an SMD animation for the target
/// model: root bones are turned back the way studiomdl expects, as in the MDL Decompiler's
/// animation SMDs, so the target's decompiled QC can compile it as a `$sequence`.
pub fn to_smd(tgt: &Mdl, frames: &[Vec<(Vec3, Quat)>]) -> Smd {
    Smd { nodes: nodes(tgt), frames: frames.iter().map(|f| crate::decompile::pose_to_smd(tgt, f, true)).collect(), triangles: Vec::new() }
}

/// The retargeted frames as a KeyValues2 DMX animation (the Animation Editor's DMX export).
pub fn to_dmx(tgt: &Mdl, model_name: &str, anim_name: &str, fps: f32, frames: &[Vec<(Vec3, Quat)>]) -> String {
    let r = crate::decompile::rot_qc_point();
    let rig = Rig {
        qc_path: PathBuf::new(),
        qc_name: model_name.to_string(),
        bones: nodes(tgt),
        bind: tgt.bones.iter().map(|b| (b.pos, b.quat)).collect(),
        meshes: Vec::new(),
        cdmaterials: Vec::new(),
        warnings: Vec::new(),
        eyeballs: Vec::new(),
    };
    let keys: BTreeMap<u32, Keyframe> = frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let pose = f.iter().enumerate().map(|(b, (p, q))| if tgt.bones.get(b).is_some_and(|x| x.parent < 0) { (r * *p, (r * *q).normalize()) } else { (*p, *q) }).collect();
            (i as u32, Keyframe { pose, ease: Ease::Linear })
        })
        .collect();
    let doc = AnimDoc { name: Some(anim_name.to_string()), qc_path: PathBuf::new(), fps: fps.max(1.0), frames: frames.len().max(1) as u32, looping: false, smoothing: 0.0, bones: rig.bone_signature(), keys };
    doc.export_dmx(&rig)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names_roles(names: &[&str]) -> Vec<Option<String>> {
        let sk = Skeleton { names: names.iter().map(|s| s.to_string()).collect(), parents: vec![-1; names.len()], bind: vec![(Vec3::ZERO, Quat::IDENTITY); names.len()] };
        roles(&sk).into_iter().map(|r| r.map(|r| r.label())).collect()
    }

    #[test]
    fn roles_from_common_naming_schemes() {
        let r = names_roles(&["ValveBiped.Bip01_Pelvis", "ValveBiped.Bip01_L_Forearm", "ValveBiped.Bip01_L_Elbow", "ValveBiped.Bip01_R_Finger12", "ValveBiped.Bip01_L_Ulna", "ValveBiped.Bip01_R_Thigh", "ValveBiped.Bip01_Head1"]);
        assert_eq!(r[0].as_deref(), Some("Pelvis"));
        assert_eq!(r[1].as_deref(), Some("Left forearm"));
        assert_eq!(r[2], None, "the elbow helper loses to the forearm");
        assert_eq!(r[3].as_deref(), Some("Right index finger 1"));
        assert_eq!(r[4], None);
        assert_eq!(r[5].as_deref(), Some("Right thigh"));
        assert_eq!(r[6].as_deref(), Some("Head"));
        let r = names_roles(&["bip_pelvis", "bip_upperArm_L", "bip_lowerArm_R", "bip_hip_L", "bip_knee_R", "bip_collar_L", "bip_thumb_0_L", "prp_helmet", "weapon_bone"]);
        assert_eq!(r[0].as_deref(), Some("Pelvis"));
        assert_eq!(r[1].as_deref(), Some("Left upper arm"));
        assert_eq!(r[2].as_deref(), Some("Right forearm"));
        assert_eq!(r[3].as_deref(), Some("Left thigh"));
        assert_eq!(r[4].as_deref(), Some("Right calf"));
        assert_eq!(r[5].as_deref(), Some("Left clavicle"));
        assert_eq!(r[6].as_deref(), Some("Left thumb 1"));
        assert_eq!(r[7], None);
        assert_eq!(r[8], None);
        let r = names_roles(&["mixamorig:Hips", "mixamorig:LeftArm", "mixamorig:LeftForeArm", "mixamorig:RightUpLeg", "mixamorig:RightLeg", "mixamorig:LeftHandIndex1", "mixamorig:LeftShoulder"]);
        assert_eq!(r[0].as_deref(), Some("Pelvis"));
        assert_eq!(r[1].as_deref(), Some("Left upper arm"));
        assert_eq!(r[2].as_deref(), Some("Left forearm"));
        assert_eq!(r[3].as_deref(), Some("Right thigh"));
        assert_eq!(r[4].as_deref(), Some("Right calf"));
        assert_eq!(r[5].as_deref(), Some("Left index finger 1"));
        assert_eq!(r[6].as_deref(), Some("Left clavicle"));
    }

    /// A small biped: pelvis, two spine bones, head, arms (clavicle, upper arm, forearm, hand)
    /// and legs (thigh, calf, foot). `arm_drop` lowers the arms from a T-pose (radians),
    /// `scale` sizes it, `lying` lays the whole reference pose down along +Y (like TF2's).
    fn biped(names: &[&str; 17], arm_drop: f32, scale: f32, lying: bool) -> Skeleton {
        // world positions in a standing pose facing +X (left = +Y)
        let s = scale;
        let arm = |side: f32, len: f32| Vec3::new(0.0, side * len * arm_drop.cos(), -len * arm_drop.sin());
        let pts: Vec<(Vec3, i32)> = vec![
            (Vec3::new(0.0, 0.0, 40.0) * s, -1),                        // 0 pelvis
            (Vec3::new(0.0, 0.0, 48.0) * s, 0),                         // 1 spine
            (Vec3::new(0.0, 0.0, 56.0) * s, 1),                         // 2 spine 2
            (Vec3::new(1.0, 0.0, 66.0) * s, 2),                         // 3 head
            (Vec3::new(0.0, 3.0, 60.0) * s, 2),                         // 4 l clavicle
            (Vec3::new(0.0, 7.0, 60.0) * s, 4),                         // 5 l upper arm
            (Vec3::new(0.0, 7.0, 60.0) * s + arm(1.0, 11.0) * s, 5),    // 6 l forearm
            (Vec3::new(0.0, 7.0, 60.0) * s + arm(1.0, 21.0) * s, 6),    // 7 l hand
            (Vec3::new(0.0, -3.0, 60.0) * s, 2),                        // 8 r clavicle
            (Vec3::new(0.0, -7.0, 60.0) * s, 8),                        // 9 r upper arm
            (Vec3::new(0.0, -7.0, 60.0) * s + arm(-1.0, 11.0) * s, 9),  // 10 r forearm
            (Vec3::new(0.0, -7.0, 60.0) * s + arm(-1.0, 21.0) * s, 10), // 11 r hand
            (Vec3::new(0.0, 4.0, 38.0) * s, 0),                         // 12 l thigh
            (Vec3::new(1.0, 4.0, 20.0) * s, 12),                        // 13 l calf
            (Vec3::new(0.0, 4.0, 2.0) * s, 13),                         // 14 l foot
            (Vec3::new(0.0, -4.0, 38.0) * s, 0),                        // 15 r thigh
            (Vec3::new(1.0, -4.0, 20.0) * s, 15),                       // 16 r calf
        ];
        let lay = if lying { Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2) } else { Quat::IDENTITY };
        // every bone gets an arbitrary world orientation (local axes differ between rigs)
        let world_rot = |i: usize| lay * Quat::from_euler(glam::EulerRot::XYZ, 0.3 * i as f32, -0.2 * i as f32, 0.1);
        let mut bind = Vec::new();
        for (i, (p, parent)) in pts.iter().enumerate() {
            let wp = lay * *p;
            let wr = world_rot(i);
            if *parent < 0 {
                bind.push((wp, wr));
            } else {
                let pp = lay * pts[*parent as usize].0;
                let pr = world_rot(*parent as usize);
                bind.push((pr.inverse() * (wp - pp), (pr.inverse() * wr).normalize()));
            }
        }
        Skeleton { names: names.iter().map(|s| s.to_string()).collect(), parents: pts.iter().map(|p| p.1).collect(), bind }
    }

    const VALVE: [&str; 17] = [
        "ValveBiped.Bip01_Pelvis",
        "ValveBiped.Bip01_Spine",
        "ValveBiped.Bip01_Spine2",
        "ValveBiped.Bip01_Head1",
        "ValveBiped.Bip01_L_Clavicle",
        "ValveBiped.Bip01_L_UpperArm",
        "ValveBiped.Bip01_L_Forearm",
        "ValveBiped.Bip01_L_Hand",
        "ValveBiped.Bip01_R_Clavicle",
        "ValveBiped.Bip01_R_UpperArm",
        "ValveBiped.Bip01_R_Forearm",
        "ValveBiped.Bip01_R_Hand",
        "ValveBiped.Bip01_L_Thigh",
        "ValveBiped.Bip01_L_Calf",
        "ValveBiped.Bip01_L_Foot",
        "ValveBiped.Bip01_R_Thigh",
        "ValveBiped.Bip01_R_Calf",
    ];
    const TF: [&str; 17] = [
        "bip_pelvis", "bip_spine_0", "bip_spine_1", "bip_head", "bip_collar_L", "bip_upperArm_L", "bip_lowerArm_L", "bip_hand_L", "bip_collar_R", "bip_upperArm_R", "bip_lowerArm_R", "bip_hand_R", "bip_hip_L", "bip_knee_L", "bip_foot_L", "bip_hip_R", "bip_knee_R",
    ];

    #[test]
    fn retargets_across_rigs_lying_down_and_a_pose() {
        let src = biped(&VALVE, 0.0, 1.0, false); // T-pose, standing
        let tgt = biped(&TF, 0.7, 1.2, true); // A-pose, lying down, 20% bigger
        let (sr, tr) = (roles(&src), roles(&tgt));
        let map = auto_map(&src, &sr, &tgt, &tr);
        for (t, m) in map.iter().enumerate() {
            assert_eq!(*m, Some(t), "{} should map to {}", TF[t], VALVE[t]);
        }
        let rt = Retarget::new(&src, &sr, &tgt, &tr, map, RestMatch::Limbs, None);
        assert!((rt.scale - 1.2).abs() < 1e-3, "hip height ratio {}", rt.scale);
        // a source pose: the whole body turned 30 deg, left arm swung forward, right elbow bent
        let mut pose = src.bind.clone();
        pose[0].1 = (Quat::from_rotation_z(0.5) * pose[0].1).normalize();
        pose[0].0 += Vec3::new(5.0, 2.0, -3.0);
        let bend = |pose: &mut Vec<(Vec3, Quat)>, i: usize, q: Quat| {
            let w = src.world(pose);
            let parent = rot_of(&w[src.parent(i).unwrap()]);
            let world = q * rot_of(&w[i]);
            pose[i].1 = (parent.inverse() * world).normalize();
        };
        bend(&mut pose, 5, Quat::from_rotation_z(1.2));
        bend(&mut pose, 10, Quat::from_rotation_x(-0.9));
        bend(&mut pose, 13, Quat::from_rotation_y(0.6));
        let sw = src.world(&pose);
        let out = rt.frame(&tgt, &sw);
        let tw = tgt.world(&out);
        let dir = |w: &[Affine3A], a: usize, b: usize| (Vec3::from(w[b].translation) - Vec3::from(w[a].translation)).normalize();
        for (a, b) in [(0, 1), (2, 3), (5, 6), (6, 7), (9, 10), (10, 11), (12, 13), (13, 14), (15, 16), (4, 5)] {
            let ang = dir(&sw, a, b).angle_between(dir(&tw, a, b)).to_degrees();
            assert!(ang < 0.05, "{} -> {} points {ang:.3} deg away from the source", TF[a], TF[b]);
        }
        let hip = Vec3::from(tw[0].translation);
        assert!((hip - Vec3::from(sw[0].translation) * 1.2).length() < 1e-3, "pelvis follows the source, scaled: {hip}");
        // bone lengths are the target's own
        let len = |w: &[Affine3A], a: usize, b: usize| (Vec3::from(w[b].translation) - Vec3::from(w[a].translation)).length();
        let bind_w = tgt.world(&tgt.bind);
        assert!((len(&tw, 5, 6) - len(&bind_w, 5, 6)).abs() < 1e-3);
    }

    #[test]
    fn same_skeleton_reproduces_the_animation() {
        let sk = biped(&TF, 0.6, 1.0, true);
        let r = roles(&sk);
        for m in RestMatch::ALL {
            let rt = Retarget::new(&sk, &r, &sk, &r, name_map(&sk, &sk), m, None);
            let mut pose = sk.bind.clone();
            pose[0] = (Vec3::new(3.0, 1.0, 40.0), Quat::from_rotation_z(0.4));
            pose[6].1 = (pose[6].1 * Quat::from_rotation_y(0.8)).normalize();
            let out = rt.frame(&sk, &sk.world(&pose));
            for i in 0..sk.len() {
                assert!(out[i].1.angle_between(pose[i].1).to_degrees() < 0.01, "{m:?}: bone {i}");
                assert!((out[i].0 - pose[i].0).length() < 1e-3, "{m:?}: bone {i}");
            }
        }
    }

    /// The pelvis, spine and head keep the target's own posture unless every bone is matched.
    #[test]
    fn limbs_only_matching_keeps_the_target_torso() {
        let src = biped(&VALVE, 0.0, 1.0, false);
        // a target whose spine leans forward in its reference pose
        let mut tgt = biped(&TF, 0.7, 1.0, true);
        let across = tgt.bind[2].0.normalize().any_orthonormal_vector();
        tgt.bind[1].1 = (tgt.bind[1].1 * Quat::from_axis_angle(across, 0.3)).normalize();
        let (sr, tr) = (roles(&src), roles(&tgt));
        let map = auto_map(&src, &sr, &tgt, &tr);
        let src_rest: Vec<Affine3A> = src.world(&src.bind).into_iter().map(|w| Affine3A::from_quat(body_frame(&src, &sr)) * w).collect();
        let own = tgt.world(&Retarget::new(&src, &sr, &tgt, &tr, map.clone(), RestMatch::Off, None).frame(&tgt, &src_rest));
        let limbs = tgt.world(&Retarget::new(&src, &sr, &tgt, &tr, map.clone(), RestMatch::Limbs, None).frame(&tgt, &src_rest));
        let all = tgt.world(&Retarget::new(&src, &sr, &tgt, &tr, map, RestMatch::All, None).frame(&tgt, &src_rest));
        for t in [0, 1, 2] {
            assert!(rot_of(&own[t]).angle_between(rot_of(&limbs[t])).to_degrees() < 0.01, "{}: torso bone moved", TF[t]);
        }
        assert!(rot_of(&own[1]).angle_between(rot_of(&all[1])).to_degrees() > 5.0, "every bone: the spine is straightened");
        // the arms still match the source's T-pose
        let dir = |w: &[Affine3A], a: usize, b: usize| (Vec3::from(w[b].translation) - Vec3::from(w[a].translation)).normalize();
        assert!(dir(&src_rest, 5, 6).angle_between(dir(&limbs, 5, 6)).to_degrees() < 0.05);
    }

    /// Angle between two rotations in degrees, accurate near zero (`angle_between` uses acos:
    /// f32 rounding alone reads as a few hundredths of a degree).
    fn ang(a: Quat, b: Quat) -> f32 {
        let d = a.inverse() * b;
        2.0 * Vec3::new(d.x, d.y, d.z).length().min(1.0).asin().to_degrees()
    }

    #[test]
    fn corrections_turn_and_move_single_bones() {
        let src = biped(&VALVE, 0.0, 1.0, false);
        let tgt = biped(&TF, 0.7, 1.2, true);
        let (sr, tr) = (roles(&src), roles(&tgt));
        let mut rt = Retarget::new(&src, &sr, &tgt, &tr, auto_map(&src, &sr, &tgt, &tr), RestMatch::Limbs, None);
        let mut pose = src.bind.clone();
        pose[0].1 = (Quat::from_rotation_z(1.0) * pose[0].1).normalize(); // turned 57 deg left
        let sw = src.world(&pose);
        let plain = tgt.world(&rt.frame(&tgt, &sw));
        // tilt the pelvis 20 deg forward: about the body's left axis, which turned with it
        rt.corrections[0] = Correction { turn: Vec3::new(20.0, 0.0, 0.0), ..Default::default() };
        let w = tgt.world(&rt.frame(&tgt, &sw));
        let body_left = Quat::from_rotation_z(1.0) * Vec3::Y;
        let want = Quat::from_axis_angle(body_left, 20f32.to_radians()) * rot_of(&plain[0]);
        assert!(ang(rot_of(&w[0]), want) < 0.01, "pelvis tilt {}", ang(rot_of(&w[0]), want));
        // positive tilt is forward: a point above the pelvis moves along the body's forward axis
        let up = rot_of(&plain[0]).inverse() * Vec3::Z;
        assert!((rot_of(&w[0]) * up).dot(Quat::from_rotation_z(1.0) * Vec3::X) > 0.3);
        // only the pelvis turns: the spine and thighs keep their rotation and stay attached
        for t in [1, 12, 15] {
            let a = ang(rot_of(&w[t]), rot_of(&plain[t]));
            assert!(a < 0.01, "{} turned {a} deg: it should keep its rotation", TF[t]);
            let attached = w[0].transform_point3(tgt.bind[t].0);
            assert!((attached - Vec3::from(w[t].translation)).length() < 1e-3);
        }
        // carried: everything below turns with it
        rt.corrections[0].carry = true;
        let w = tgt.world(&rt.frame(&tgt, &sw));
        let a = ang(rot_of(&w[3]), Quat::from_axis_angle(body_left, 20f32.to_radians()) * rot_of(&plain[3]));
        assert!(a < 0.01, "head should turn along ({a} deg off)");
        // a shift moves the bone along the body's axes
        rt.corrections[0] = Correction { shift: Vec3::new(0.0, 0.0, 3.0), ..Default::default() };
        let w = tgt.world(&rt.frame(&tgt, &sw));
        assert!((Vec3::from(w[0].translation) - Vec3::from(plain[0].translation) - Vec3::new(0.0, 0.0, 3.0)).length() < 1e-3, "pelvis raised 3 units");
        assert!((Vec3::from(w[14].translation) - Vec3::from(plain[14].translation) - Vec3::new(0.0, 0.0, 3.0)).length() < 1e-3, "the foot came along");
        // and the rest pose shows the same corrections
        let rest = tgt.world(&rt.rest_pose(&tgt));
        rt.corrections[0] = Correction::default();
        let rest0 = tgt.world(&rt.rest_pose(&tgt));
        assert!((Vec3::from(rest[0].translation) - Vec3::from(rest0[0].translation) - Vec3::new(0.0, 0.0, 3.0)).length() < 1e-3);
    }
}
