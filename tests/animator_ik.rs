//! Easy-rig IK on a real rig (the FC SDK john QC). Skipped when the source files are absent.

use glam::{Affine3A, Quat, Vec3};
use golden_stunstick::anim::{detect_chains, pelvis_bone, pin_limbs, restore_limbs, solve_ik, Rig};
use golden_stunstick::formats::smd::SmdNode;
use std::path::PathBuf;

fn pos(rig: &Rig, pose: &[(Vec3, Quat)], i: usize) -> Vec3 {
    rig.world(pose)[i].translation.into()
}

fn rot(rig: &Rig, pose: &[(Vec3, Quat)], i: usize) -> Quat {
    rig.world(pose)[i].to_scale_rotation_translation().1.normalize()
}

/// Move bone `i` to world position `p` (keeping its rotation), like the Move tool on the pelvis.
fn set_world_pos(rig: &Rig, pose: &mut [(Vec3, Quat)], i: usize, p: Vec3) {
    let parent = rig.bones[i].parent;
    let pw = if parent >= 0 { rig.world(pose)[parent as usize] } else { Affine3A::IDENTITY };
    pose[i].0 = pw.inverse().transform_point3(p);
}

/// Turn bone `i` by world rotation `q` about its own joint, like the Rotate tool.
fn turn(rig: &Rig, pose: &mut [(Vec3, Quat)], i: usize, q: Quat) {
    let parent = rig.bones[i].parent;
    let parent_rot = if parent >= 0 { rot(rig, pose, parent as usize) } else { Quat::IDENTITY };
    pose[i].1 = (parent_rot.inverse() * (q * rot(rig, pose, i))).normalize();
}

fn john() -> Option<Rig> {
    let qc = PathBuf::from(r"D:\GITREPOS\fc_tfsdk_assetsrc\content (ingame)\fc_tfsdk\models\player\john\John_XSI\Male_07.qc");
    if !qc.is_file() {
        println!("skipped: {} not found", qc.display());
        return None;
    }
    Some(Rig::load(&qc).unwrap())
}

/// Source Filmmaker's easy rig: moving / turning the pelvis or spine leaves the hands and
/// feet where they are, and the knees keep pointing forward.
#[test]
fn easy_rig_body_moves_leave_hands_and_feet() {
    let Some(rig) = john() else { return };
    let chains = detect_chains(&rig);
    let pelvis = pelvis_bone(&rig, &chains).expect("pelvis found");
    println!("pelvis: {}", rig.bones[pelvis].name);
    let bind = rig.bind.clone();
    let ends: Vec<usize> = chains.iter().map(|c| *c.bones.last().unwrap()).collect();
    let up = rig.body_up(&bind).unwrap_or(Vec3::Z);
    let foot = rig.bone_index("ValveBiped.Bip01_L_Foot").unwrap();
    let fw = {
        let v = pos(&rig, &bind, rig.children(foot)[0]) - pos(&rig, &bind, foot);
        (v - up * v.dot(up)).normalize()
    };
    let planted = |pose: &[(Vec3, Quat)], label: &str| {
        for (c, &e) in chains.iter().zip(&ends) {
            let n = c.bones.len();
            let (ia, ib) = (c.bones[n - 3], c.bones[n - 2]);
            let reach = (pos(&rig, &bind, ib) - pos(&rig, &bind, ia)).length() + (pos(&rig, &bind, e) - pos(&rig, &bind, ib)).length();
            let (target, a) = (pos(&rig, &bind, e), pos(&rig, pose, ia));
            let miss = (pos(&rig, pose, e) - target).length();
            let turned = rot(&rig, pose, e).angle_between(rot(&rig, &bind, e)).to_degrees();
            println!("{label:<16} {:<40} miss {miss:.4}  rot change {turned:.3}°  reach {:.3}", c.name, (target - a).length() / reach);
            assert!(turned < 0.1, "{label}: {} keeps its rotation", c.name);
            if (target - a).length() < reach {
                assert!(miss < 0.01, "{label}: {} stays put", c.name);
            } else {
                // out of reach (like SFM): stretched straight towards where it was
                let got = pos(&rig, pose, e);
                assert!((got - a).normalize().dot((target - a).normalize()) > 0.9999, "{label}: {} reaches for its spot", c.name);
            }
        }
    };
    let bend = |pose: &[(Vec3, Quat)], chain: &[usize]| {
        let n = chain.len();
        let (a, b, c) = (pos(&rig, pose, chain[n - 3]), pos(&rig, pose, chain[n - 2]), pos(&rig, pose, chain[n - 1]));
        let d = (c - a).normalize();
        ((b - a) - d * (b - a).dot(d)).normalize_or_zero()
    };
    let p0 = pos(&rig, &bind, pelvis);

    // pelvis down, dragged in steps like the viewport does
    // this rig's spine hangs from Bip01 (Biped's centre of mass), its legs from Bip01_Pelvis
    assert_eq!(rig.bones[pelvis].name, "ValveBiped.Bip01");
    let hips = rig.bone_index("ValveBiped.Bip01_Pelvis").unwrap();
    assert_eq!(pin_limbs(&rig, &bind, &chains, hips, true).len(), 2, "Bip01_Pelvis carries the legs");
    let pins = pin_limbs(&rig, &bind, &chains, pelvis, true);
    assert_eq!(pins.len(), 4, "every limb hangs under the pelvis");
    let mut pose = bind.clone();
    for k in 1..=20 {
        set_world_pos(&rig, &mut pose, pelvis, p0 - up * (8.0 * k as f32 / 20.0));
        restore_limbs(&rig, &mut pose, &pins);
    }
    planted(&pose, "pelvis down");
    for c in chains.iter().filter(|c| c.name.contains("leg")) {
        let toward = bend(&pose, &c.bones).dot(fw);
        println!("{:<40} knee bend·forward {toward:+.2}", c.name);
        assert!(toward > 0.3, "{}: knee bends forward ({toward:+.2})", c.name);
    }
    // back where it started: exactly the reference pose again
    set_world_pos(&rig, &mut pose, pelvis, p0);
    restore_limbs(&rig, &mut pose, &pins);
    for i in 0..bind.len() {
        // (angle_between is too coarse near zero: acos of a dot product)
        let d = bind[i].1.normalize().inverse() * pose[i].1.normalize();
        let e = (2.0 * Vec3::new(d.x, d.y, d.z).length().atan2(d.w.abs())).to_degrees();
        assert!(e < 0.01, "bone {} drifted {e}°", rig.bones[i].name);
    }

    // up past the legs' reach and back down again: the feet come back to where they were
    let mut pose = bind.clone();
    for k in 1..=10 {
        set_world_pos(&rig, &mut pose, pelvis, p0 + up * (30.0 * k as f32 / 10.0));
        restore_limbs(&rig, &mut pose, &pins);
    }
    assert!((pos(&rig, &pose, foot) - pos(&rig, &bind, foot)).length() > 1.0, "out of reach: the foot lifts");
    for k in 1..=10 {
        set_world_pos(&rig, &mut pose, pelvis, p0 + up * (30.0 - 34.0 * k as f32 / 10.0));
        restore_limbs(&rig, &mut pose, &pins);
    }
    planted(&pose, "pelvis up+down");

    // pelvis lowered, turned and tilted
    let mut pose = bind.clone();
    for k in 1..=10 {
        set_world_pos(&rig, &mut pose, pelvis, p0 - up * (0.5 * k as f32));
        turn(&rig, &mut pose, pelvis, Quat::from_axis_angle(up, 0.04) * Quat::from_axis_angle(fw, 0.01));
        restore_limbs(&rig, &mut pose, &pins);
    }
    planted(&pose, "pelvis turned");
    for c in chains.iter().filter(|c| c.name.contains("leg")) {
        assert!(bend(&pose, &c.bones).dot(fw) > 0.3, "{}: knee still points forward", c.name);
    }

    // the chest turned: the hands stay, the legs are not touched
    let arm = chains.iter().find(|c| c.name.contains("arm")).unwrap();
    let chest = rig.bones[arm.bones[0]].parent as usize;
    let pins = pin_limbs(&rig, &bind, &chains, chest, false);
    assert_eq!(pins.len(), 2, "only the arms hang under {}", rig.bones[chest].name);
    let mut pose = bind.clone();
    turn(&rig, &mut pose, chest, Quat::from_axis_angle(up, 0.4) * Quat::from_axis_angle(fw, 0.2));
    restore_limbs(&rig, &mut pose, &pins);
    planted(&pose, "chest turned");

    // a bone inside a limb is still posed by hand (forward kinematics): nothing pinned
    let leg = chains.iter().find(|c| c.name.contains("leg")).unwrap();
    assert!(pin_limbs(&rig, &bind, &chains, leg.bones[0], false).is_empty());
    assert!(pin_limbs(&rig, &bind, &chains, leg.bones[1], false).is_empty());
}

/// A root bone above the pelvis carries the whole character (Source Filmmaker's rig_root).
#[test]
fn easy_rig_root_above_pelvis_carries_everything() {
    let names = [("root", -1), ("pelvis", 0), ("thigh_L", 1), ("calf_L", 2), ("foot_L", 3), ("toe_L", 4), ("spine", 1), ("clavicle_L", 6), ("upperarm_L", 7), ("forearm_L", 8), ("hand_L", 9)];
    let offsets = [Vec3::ZERO, Vec3::Z * 40.0, Vec3::new(0.0, 5.0, -2.0), Vec3::new(1.0, 0.0, -18.0), Vec3::new(-1.0, 0.0, -18.0), Vec3::new(5.0, 0.0, -2.0), Vec3::Z * 10.0, Vec3::new(0.0, 3.0, 8.0), Vec3::new(0.0, 5.0, 0.0), Vec3::new(-1.0, 0.0, -11.0), Vec3::new(1.0, 0.0, -10.0)];
    let rig = Rig {
        qc_path: PathBuf::new(),
        qc_name: "test".into(),
        bones: names.iter().map(|(n, p)| SmdNode { name: n.to_string(), parent: *p }).collect(),
        bind: offsets.iter().map(|&o| (o, Quat::IDENTITY)).collect(),
        meshes: Vec::new(),
        cdmaterials: Vec::new(),
        warnings: Vec::new(),
        eyeballs: Vec::new(),
    };
    let chains = detect_chains(&rig);
    assert_eq!(chains.len(), 2, "{:?}", chains.iter().map(|c| &c.name).collect::<Vec<_>>());
    assert_eq!(pelvis_bone(&rig, &chains), Some(1));
    assert!(pin_limbs(&rig, &rig.bind, &chains, 0, true).is_empty(), "the root carries the hands and feet");
    assert_eq!(pin_limbs(&rig, &rig.bind, &chains, 1, true).len(), 2, "the pelvis leaves them");
    // the leg is posed with a bent knee; the pelvis drops and the foot stays
    let mut pose = rig.bind.clone();
    let foot_start = pos(&rig, &pose, 4);
    let pins = pin_limbs(&rig, &pose, &chains, 1, true);
    set_world_pos(&rig, &mut pose, 1, pos(&rig, &rig.bind, 1) - Vec3::Z * 6.0);
    restore_limbs(&rig, &mut pose, &pins);
    assert!((pos(&rig, &pose, 4) - foot_start).length() < 1e-3);
    assert!((pos(&rig, &pose, 10) - pos(&rig, &rig.bind, 10)).length() < 1e-3, "hand stays");
}

#[test]
fn easy_rig_two_bone_ik() {
    let qc = PathBuf::from(r"D:\GITREPOS\fc_tfsdk_assetsrc\content (ingame)\fc_tfsdk\models\player\john\John_XSI\Male_07.qc");
    if !qc.is_file() {
        println!("skipped: {} not found", qc.display());
        return;
    }
    let rig = Rig::load(&qc).unwrap();
    let chains = detect_chains(&rig);
    let names: Vec<&str> = chains.iter().map(|c| c.name.as_str()).collect();
    println!("chains: {names:?}");
    assert_eq!(chains.len(), 4, "two arms + two legs (no wrist helper duplicates)");

    // character forward = foot -> toe
    let foot = rig.bone_index("ValveBiped.Bip01_L_Foot").unwrap();
    let toe = rig.children(foot)[0];
    let fw = {
        let v = pos(&rig, &rig.bind, toe) - pos(&rig, &rig.bind, foot);
        Vec3::new(v.x, v.y, 0.0).normalize()
    };

    for c in &chains {
        let n = c.bones.len();
        let (ia, ib, ic) = (c.bones[n - 3], c.bones[n - 2], c.bones[n - 1]);
        let is_leg = c.name.contains("leg");
        let start = pos(&rig, &rig.bind, ic);
        let eff_rot = rot(&rig, &rig.bind, ic);
        // straight up (the case that used to need a detour), forward, sideways
        for (label, offset) in [("up", Vec3::Z * 12.0), ("forward", fw * 10.0), ("side", fw.cross(Vec3::Z) * 8.0), ("up+fwd", Vec3::Z * 8.0 + fw * 8.0)] {
            let mut pose = rig.bind.clone();
            let target = start + offset;
            // drag there in small steps, like the viewport does
            for k in 1..=20 {
                let cur = pos(&rig, &pose, ic);
                let step = start + offset * (k as f32 / 20.0);
                solve_ik(&rig, &mut pose, &c.bones, cur + (step - cur));
            }
            let got = pos(&rig, &pose, ic);
            let (a, b) = (pos(&rig, &pose, ia), pos(&rig, &pose, ib));
            let d = (got - a).normalize();
            let bend = (b - a) - d * (b - a).dot(d);
            let toward = bend.normalize_or_zero().dot(fw);
            let rot_err = rot(&rig, &pose, ic).normalize().angle_between(eff_rot.normalize()).to_degrees();
            println!("{:<40} {label:<8} miss {:.4}  bend·forward {:+.2}  hand rot change {:.3}°", c.name, (got - target).length(), toward, rot_err);
            let reach = (pos(&rig, &rig.bind, ib) - pos(&rig, &rig.bind, ia)).length() + (pos(&rig, &rig.bind, ic) - pos(&rig, &rig.bind, ib)).length();
            if (target - a).length() < reach * 0.999 {
                assert!((got - target).length() < 0.02, "{} {label}: effector reaches the target", c.name);
            } else {
                // out of reach: fully stretched toward it
                assert!((got - a).normalize().dot((target - a).normalize()) > 0.9999, "{} {label}: stretches toward the target", c.name);
                assert!(((got - a).length() - reach).abs() < 0.05);
                continue;
            }
            assert!(rot_err < 0.2, "effector keeps its world rotation");
            if is_leg {
                assert!(toward > 0.3, "{} {label}: knee points forward", c.name);
            } else {
                assert!(toward < 0.0, "{} {label}: elbow points back", c.name);
            }
            // bone lengths are untouched (rotation only)
            let lb = (pos(&rig, &rig.bind, ib) - pos(&rig, &rig.bind, ia)).length();
            assert!(((b - a).length() - lb).abs() < 1e-3);
        }
        // no drift: wiggle away and come back -> same pose as solving straight to the start
        let mut direct = rig.bind.clone();
        solve_ik(&rig, &mut direct, &c.bones, start);
        let mut wiggle = rig.bind.clone();
        for k in 0..60 {
            let t = k as f32 * 0.3;
            solve_ik(&rig, &mut wiggle, &c.bones, start + Vec3::new(t.sin() * 6.0, t.cos() * 4.0, (t * 0.7).sin() * 7.0));
        }
        solve_ik(&rig, &mut wiggle, &c.bones, start);
        for &j in &c.bones {
            let e = direct[j].1.normalize().angle_between(wiggle[j].1.normalize()).to_degrees();
            assert!(e < 0.05, "{}: bone {} drifted {e}°", c.name, rig.bones[j].name);
        }
    }
}
