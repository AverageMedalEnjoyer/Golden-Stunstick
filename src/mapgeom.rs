//! Brush geometry for the map decompiler: brush faces rebuilt from planes, plane points
//! chosen so vbsp gets the same planes back, and vbsp's own plane arithmetic (single
//! precision, snapping and epsilons) to check that before anything is written.

use glam::DVec3;

/// vbsp's plane comparison epsilons (map.cpp)
pub const NORMAL_EPSILON: f32 = 0.00001;
pub const DIST_EPSILON: f32 = 0.01;
const BIG: f64 = 262144.0;
const CLIP_EPSILON: f64 = 0.0001;

pub type Winding = Vec<DVec3>;

pub fn dv(a: [f32; 3]) -> DVec3 {
    DVec3::new(a[0] as f64, a[1] as f64, a[2] as f64)
}

/// A square on the plane, larger than any map.
pub fn base_winding(n: DVec3, d: f64) -> Winding {
    let a = n.abs();
    let up = if a.z >= a.x && a.z >= a.y { DVec3::X } else { DVec3::Z };
    let up = (up - n * up.dot(n)).normalize();
    let right = up.cross(n);
    let org = n * d;
    let (up, right) = (up * BIG, right * BIG);
    vec![org - right + up, org + right + up, org + right - up, org - right - up]
}

/// The part of `w` behind the plane (dot(p, n) <= d).
pub fn clip_back(w: &Winding, n: DVec3, d: f64) -> Winding {
    let dists: Vec<f64> = w.iter().map(|p| p.dot(n) - d).collect();
    if dists.iter().all(|&x| x <= CLIP_EPSILON) {
        return w.clone();
    }
    if dists.iter().all(|&x| x >= -CLIP_EPSILON) {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(w.len() + 1);
    for i in 0..w.len() {
        let (p, dp) = (w[i], dists[i]);
        let j = (i + 1) % w.len();
        let (q, dq) = (w[j], dists[j]);
        if dp <= CLIP_EPSILON {
            out.push(p);
        }
        if (dp > CLIP_EPSILON && dq < -CLIP_EPSILON) || (dp < -CLIP_EPSILON && dq > CLIP_EPSILON) {
            let t = dp / (dp - dq);
            let mut m = p + (q - p) * t;
            // keep exact coordinates on axial planes
            for k in 0..3 {
                if n[k] == 1.0 {
                    m[k] = d;
                } else if n[k] == -1.0 {
                    m[k] = -d;
                }
            }
            out.push(m);
        }
    }
    out
}

/// The face of every plane of a convex brush (empty where a plane does not touch it).
pub fn brush_windings(planes: &[(DVec3, f64)]) -> Vec<Winding> {
    (0..planes.len())
        .map(|i| {
            let (n, d) = planes[i];
            let mut w = base_winding(n, d);
            for (j, &(m, e)) in planes.iter().enumerate() {
                if j == i || (m - n).length_squared() < 1e-12 && (e - d).abs() < 1e-9 {
                    continue;
                }
                w = clip_back(&w, m, e);
                if w.is_empty() {
                    break;
                }
            }
            w
        })
        .collect()
}

pub fn winding_area(w: &Winding) -> f64 {
    if w.len() < 3 {
        return 0.0;
    }
    let mut s = DVec3::ZERO;
    for i in 1..w.len() - 1 {
        s += (w[i] - w[0]).cross(w[i + 1] - w[0]);
    }
    s.length() * 0.5
}

pub fn winding_center(w: &Winding) -> DVec3 {
    if w.is_empty() {
        return DVec3::ZERO;
    }
    w.iter().copied().sum::<DVec3>() / w.len() as f64
}

pub fn bounds(points: impl IntoIterator<Item = DVec3>) -> (DVec3, DVec3) {
    let mut lo = DVec3::splat(f64::MAX);
    let mut hi = DVec3::splat(f64::MIN);
    for p in points {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    (lo, hi)
}

/// `p` lies inside the convex winding (on its plane, normal `n`), within `eps`.
pub fn winding_contains(w: &Winding, n: DVec3, p: DVec3, eps: f64) -> bool {
    if w.len() < 3 {
        return false;
    }
    // the winding's orientation decides which side is inside: test against the center
    let c = winding_center(w);
    for i in 0..w.len() {
        let a = w[i];
        let b = w[(i + 1) % w.len()];
        let edge_n = (b - a).cross(n);
        let len = edge_n.length();
        if len < 1e-12 {
            continue;
        }
        let side_c = (c - a).dot(edge_n);
        let side_p = (p - a).dot(edge_n) / len;
        if side_c > 0.0 && side_p < -eps || side_c < 0.0 && side_p > eps {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// vbsp's plane arithmetic
// ---------------------------------------------------------------------------

/// Plane through three points the way vbsp computes it (floats, PlaneFromPoints +
/// SnapPlane). `None` for collinear points.
pub fn vbsp_plane(p: [[f32; 3]; 3]) -> Option<([f32; 3], f32)> {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let t1 = sub(p[0], p[1]);
    let t2 = sub(p[2], p[1]);
    let mut n = [t1[1] * t2[2] - t1[2] * t2[1], t1[2] * t2[0] - t1[0] * t2[2], t1[0] * t2[1] - t1[1] * t2[0]];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len == 0.0 || !len.is_finite() {
        return None;
    }
    let inv = 1.0 / (len + f32::EPSILON);
    for v in &mut n {
        *v *= inv;
    }
    let mut d = p[0][0] * n[0] + p[0][1] * n[1] + p[0][2] * n[2];
    snap_plane(&mut n, &mut d);
    Some((n, d))
}

/// vbsp's SnapPlane: near-axial normals become axial, near-integer distances integers.
pub fn snap_plane(n: &mut [f32; 3], d: &mut f32) {
    for i in 0..3 {
        if (n[i] - 1.0).abs() < NORMAL_EPSILON {
            *n = [0.0; 3];
            n[i] = 1.0;
            break;
        }
        if (n[i] + 1.0).abs() < NORMAL_EPSILON {
            *n = [0.0; 3];
            n[i] = -1.0;
            break;
        }
    }
    let r = d.round();
    if (*d - r).abs() < DIST_EPSILON {
        *d = r;
    }
}

/// How far a plane is from another: (largest normal component difference, distance difference).
pub fn plane_error(a: ([f32; 3], f32), b: ([f32; 3], f32)) -> (f32, f32) {
    let dn = (0..3).map(|i| (a.0[i] - b.0[i]).abs()).fold(0.0, f32::max);
    (dn, (a.1 - b.1).abs())
}

/// vbsp would treat these as the same plane (with a safety margin below its epsilons).
pub fn same_plane(a: ([f32; 3], f32), b: ([f32; 3], f32)) -> bool {
    let (dn, dd) = plane_error(a, b);
    dn < NORMAL_EPSILON * 0.5 && dd < DIST_EPSILON * 0.5
}

// ---------------------------------------------------------------------------
// Numbers and plane points written to a VMF
// ---------------------------------------------------------------------------

/// `v` rounded to `decimals`, without trailing zeros (and never "-0").
pub fn fmt_num(v: f64, decimals: usize) -> String {
    let mut s = format!("{:.*}", decimals, v);
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".into();
    }
    s
}

/// The value vbsp reads back from `s`.
pub fn read_f32(s: &str) -> f32 {
    s.parse::<f32>().unwrap_or(0.0)
}

/// How a side's three plane points were made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointsKind {
    /// face corners on whole units
    Grid,
    /// face corners with three decimals
    Rounded,
    /// face corners with six decimals
    Exact,
    /// points spread far apart on the plane (tiny or missing faces)
    Spread,
}

/// The three points of a VMF side's "plane" text: "(x y z) (x y z) (x y z)".
pub fn plane_text_points(p: &str) -> Option<[String; 3]> {
    let pts: Vec<String> = p.split(')').map(|t| t.trim().trim_start_matches('(').trim().to_string()).filter(|t| !t.is_empty()).collect();
    (pts.len() == 3).then(|| [pts[0].clone(), pts[1].clone(), pts[2].clone()])
}

/// The plane vbsp stores for a brush side written with these points, in an entity whose
/// brushes it moves by -`origin` (brush entities with an origin).
pub fn vbsp_side_plane(text: &[String; 3], origin: [f32; 3]) -> Option<([f32; 3], f32)> {
    vbsp_side_plane_with(text, origin, false)
}

/// The origin as vbsp reads it from the entity's "origin" text: the shortest text of the
/// float, read back in double precision.
fn origin_f64(origin: [f32; 3]) -> [f64; 3] {
    origin.map(|x| format!("{x}").parse::<f64>().unwrap_or(x as f64))
}

/// [`vbsp_side_plane`] in single precision (how vbsp reads a plain VMF), or with `wide`
/// in double precision throughout (how the brushes of an entity inside a func_instance come
/// out when vbsp collapses the instance).
pub fn vbsp_side_plane_with(text: &[String; 3], origin: [f32; 3], wide: bool) -> Option<([f32; 3], f32)> {
    if wide {
        let mut p = [[0f64; 3]; 3];
        for (k, t) in text.iter().enumerate() {
            let v: Vec<f64> = t.split_whitespace().map(|s| s.parse::<f64>().unwrap_or(0.0)).collect();
            if v.len() < 3 {
                return None;
            }
            p[k] = [v[0], v[1], v[2]];
        }
        let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let (t1, t2) = (sub(p[0], p[1]), sub(p[2], p[1]));
        let mut n = [t1[1] * t2[2] - t1[2] * t2[1], t1[2] * t2[0] - t1[0] * t2[2], t1[0] * t2[1] - t1[1] * t2[0]];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len == 0.0 || !len.is_finite() {
            return None;
        }
        for v in &mut n {
            *v /= len;
        }
        let o = origin_f64(origin);
        let d = (0..3).map(|k| n[k] * p[0][k]).sum::<f64>() - (0..3).map(|k| n[k] * o[k]).sum::<f64>();
        let (mut n2, mut d2) = (n.map(|x| x as f32), d as f32);
        snap_plane(&mut n2, &mut d2);
        return Some((n2, d2));
    }
    let mut p = [[0f32; 3]; 3];
    for (k, t) in text.iter().enumerate() {
        let v: Vec<f32> = t.split_whitespace().map(read_f32).collect();
        if v.len() < 3 {
            return None;
        }
        p[k] = [v[0], v[1], v[2]];
    }
    let (n, mut d) = vbsp_plane(p)?;
    if origin != [0.0; 3] {
        let mut n2 = n;
        d -= n[0] * origin[0] + n[1] * origin[1] + n[2] * origin[2];
        snap_plane(&mut n2, &mut d);
        return Some((n2, d));
    }
    Some((n, d))
}


/// Three points on the plane (world space), as text, plus how they were made. The points
/// are ordered so that vbsp's (p0 - p1) x (p2 - p1) points along `n`; every candidate is
/// checked with vbsp's own arithmetic and the first that gives back the stored plane
/// `target` (in the brush's own space, `origin` away) is used.
pub fn plane_points(w: &Winding, n: DVec3, d: f64, target: ([f32; 3], f32), origin: [f32; 3], wide: bool, allow_snap: bool) -> ([String; 3], PointsKind, bool) {
    let fmt3 = |p: DVec3, dec: usize| format!("{} {} {}", fmt_num(p.x, dec), fmt_num(p.y, dec), fmt_num(p.z, dec));
    let try_points = |pts: &[DVec3], dec: usize| -> Option<[String; 3]> {
        let tri = best_triangle(pts, n)?;
        let text = [fmt3(tri[0], dec), fmt3(tri[1], dec), fmt3(tri[2], dec)];
        let pl = vbsp_side_plane_with(&text, origin, wide)?;
        same_plane(pl, target).then_some(text)
    };
    if w.len() >= 3 {
        if allow_snap {
            let grid: Vec<DVec3> = w.iter().map(|p| p.round()).collect();
            if w.iter().zip(&grid).all(|(p, g)| (*p - *g).abs().max_element() < 0.02) {
                if let Some(t) = try_points(&grid, 0) {
                    return (t, PointsKind::Grid, true);
                }
            }
            let r3: Vec<DVec3> = w.iter().map(|p| (*p * 1000.0).round() / 1000.0).collect();
            if let Some(t) = try_points(&r3, 3) {
                return (t, PointsKind::Rounded, true);
            }
        }
        if let Some(t) = try_points(w, 6) {
            return (t, PointsKind::Exact, true);
        }
    }
    // spread points: centred on the face (or on the plane), far apart
    let c = if w.len() >= 3 { winding_center(w) } else { n * d };
    let c = c - n * (c.dot(n) - d);
    let a = n.abs();
    let up = if a.z >= a.x && a.z >= a.y { DVec3::X } else { DVec3::Z };
    let u = (up - n * up.dot(n)).normalize();
    let v = n.cross(u);
    for scale in [1024.0, 4096.0, 256.0, 16384.0] {
        let pts = [c + u * scale, c, c + v * scale];
        for dec in [3, 6] {
            if let Some(t) = try_points(&pts, dec) {
                return (t, PointsKind::Spread, true);
            }
        }
    }
    let pts = [c + u * 1024.0, c, c + v * 1024.0];
    let tri = best_triangle(&pts, n).unwrap_or(pts);
    ([fmt3(tri[0], 6), fmt3(tri[1], 6), fmt3(tri[2], 6)], PointsKind::Spread, false)
}

/// The three points spanning the largest triangle, ordered for vbsp's winding convention.
fn best_triangle(pts: &[DVec3], n: DVec3) -> Option<[DVec3; 3]> {
    let m = pts.len();
    if m < 3 {
        return None;
    }
    let mut best = (0.0, 0, 1, 2);
    if m <= 16 {
        for i in 0..m {
            for j in i + 1..m {
                for k in j + 1..m {
                    let a = (pts[j] - pts[i]).cross(pts[k] - pts[i]).length();
                    if a > best.0 {
                        best = (a, i, j, k);
                    }
                }
            }
        }
    } else {
        // farthest pair, then the point farthest from that line
        let mut far = (0.0, 0, 1);
        for i in 0..m {
            for j in i + 1..m {
                let d = (pts[j] - pts[i]).length_squared();
                if d > far.0 {
                    far = (d, i, j);
                }
            }
        }
        for k in 0..m {
            let a = (pts[far.2] - pts[far.1]).cross(pts[k] - pts[far.1]).length();
            if a > best.0 {
                best = (a, far.1, far.2, k);
            }
        }
    }
    if best.0 < 1e-6 {
        return None;
    }
    let (a, b, c) = (pts[best.1], pts[best.2], pts[best.3]);
    // vbsp: normal = (p0 - p1) x (p2 - p1)
    if (a - b).cross(c - b).dot(n) > 0.0 { Some([a, b, c]) } else { Some([c, b, a]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_faces_and_points() {
        let planes = vec![(DVec3::X, 32.0), (-DVec3::X, 0.0), (DVec3::Y, 0.0), (-DVec3::Y, 32.0), (DVec3::Z, 32.0), (-DVec3::Z, 0.0)];
        let w = brush_windings(&planes);
        assert!(w.iter().all(|f| f.len() == 4));
        assert!((winding_area(&w[0]) - 1024.0).abs() < 1e-6);
        for (i, &(n, d)) in planes.iter().enumerate() {
            let target = ([n.x as f32, n.y as f32, n.z as f32], d as f32);
            let (pts, kind, ok) = plane_points(&w[i], n, d, target, [0.0; 3], false, true);
            assert!(ok && kind == PointsKind::Grid, "{pts:?}");
        }
    }

    #[test]
    fn vbsp_plane_orientation() {
        // the first side of a Hammer cube: (-3328 1152 64) (-1152 1152 64) (-1152 -128 64) faces up
        let (n, d) = vbsp_plane([[-3328.0, 1152.0, 64.0], [-1152.0, 1152.0, 64.0], [-1152.0, -128.0, 64.0]]).unwrap();
        assert_eq!((n, d), ([0.0, 0.0, 1.0], 64.0));
    }

    #[test]
    fn numbers() {
        assert_eq!(fmt_num(-0.0000001, 3), "0");
        assert_eq!(fmt_num(131.521, 6), "131.521");
        assert_eq!(fmt_num(64.0, 0), "64");
    }
}
