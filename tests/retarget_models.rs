//! Animation Retargeter on real models of the FC SDK mount (Half-Life 2 citizens and TF2
//! characters). Skipped when the mod is not installed.

use glam::{Affine3A, Vec3};
use golden_stunstick::gamefs::GameFs;
use golden_stunstick::retarget::{self, Part, RestMatch, Retarget, Skeleton};
use golden_stunstick::scene::{ModelOrigin, ModelScene};
use std::path::PathBuf;

fn mount() -> Option<GameFs> {
    let gameinfo = std::env::var("GS_GAMEINFO").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Source SDK Base 2013 Multiplayer\FCSDK\gameinfo.txt"));
    if !gameinfo.is_file() {
        println!("skipped: {} not found", gameinfo.display());
        return None;
    }
    GameFs::mount(&gameinfo, None).ok()
}

fn load(fs: &GameFs, candidates: &[&str]) -> Option<ModelScene> {
    let p = candidates.iter().find(|p| fs.find(p).is_some())?;
    ModelScene::load(Some(fs), ModelOrigin::Game(p)).ok()
}

fn pick_idle(scene: &ModelScene) -> usize {
    let pick = |f: &dyn Fn(&str) -> bool| scene.seqs.iter().position(|s| !s.delta && f(&s.name.to_ascii_lowercase()));
    let long = |i: usize| scene.seqs[i].frames > 10;
    pick(&|n| n.starts_with("idle") || n.starts_with("stand_")).filter(|&i| long(i)).or_else(|| (0..scene.seqs.len()).find(|&i| !scene.seqs[i].delta && long(i) && scene.seqs[i].name.to_ascii_lowercase().contains("idle"))).or_else(|| pick(&|_| true)).unwrap_or(0)
}

fn dir(w: &[Affine3A], a: usize, b: usize) -> Vec3 {
    (Vec3::from(w[b].translation) - Vec3::from(w[a].translation)).normalize_or_zero()
}

#[test]
fn citizen_idle_on_scout() {
    let Some(fs) = mount() else { return };
    let Some(src) = load(&fs, &["models/humans/group01/male_07.mdl", "models/humans/group01/male_02.mdl", "models/barney.mdl"]) else {
        println!("skipped: no HL2 citizen in the mounted game");
        return;
    };
    let Some(tgt) = load(&fs, &["models/player/scout.mdl"]) else {
        println!("skipped: no scout in the mounted game");
        return;
    };
    let (ss, ts) = (Skeleton::from_mdl(src.main()), Skeleton::from_mdl(tgt.main()));
    let (sr, tr) = (retarget::roles(&ss), retarget::roles(&ts));
    let show = |sk: &Skeleton, r: &[Option<retarget::Role>]| {
        for (i, role) in r.iter().enumerate() {
            if let Some(role) = role {
                println!("  {:<36} {}", sk.names[i], role.label());
            }
        }
    };
    println!("source {} ({} bones):", src.path, ss.len());
    show(&ss, &sr);
    println!("target {} ({} bones):", tgt.path, ts.len());
    show(&ts, &tr);
    let map = retarget::auto_map(&ss, &sr, &ts, &tr);
    let core = [Part::Pelvis, Part::Spine, Part::Neck, Part::Head, Part::Clavicle, Part::UpperArm, Part::Forearm, Part::Hand, Part::Thigh, Part::Calf, Part::Foot];
    for (t, r) in tr.iter().enumerate() {
        if let Some(r) = r.filter(|r| core.contains(&r.part)) {
            let s = map[t].unwrap_or_else(|| panic!("{} ({}) should be mapped", ts.names[t], r.label()));
            println!("  {:<24} <- {}", ts.names[t], ss.names[s]);
            assert_eq!(sr[s].map(|q| (q.part, q.side)), Some((r.part, r.side)), "{} mapped to {}", ts.names[t], ss.names[s]);
        }
    }
    let rt = Retarget::new(&ss, &sr, &ts, &tr, map.clone(), RestMatch::Limbs, None);
    println!("hip height ratio {:.3}, {} of {} target bones mapped", rt.scale, rt.mapped(), ts.len());
    assert!(rt.scale > 0.6 && rt.scale < 1.6);
    let seq = pick_idle(&src);
    let sq = &src.seqs[seq];
    println!("sequence {} ({} frames)", sq.name, sq.frames);
    let base: Vec<f32> = src.pose_params.iter().map(|p| if p.start <= 0.0 && p.end >= 0.0 { 0.0 } else { (p.start + p.end) * 0.5 }).collect();
    let mut worst = 0.0f32;
    for f in (0..sq.frames.max(1)).step_by(5) {
        let sw = ss.world(&src.sequence_pose(seq, f as f32, &base));
        let tw = ts.world(&rt.frame(&ts, &sw));
        // every mapped limb bone points the same way as its source bone
        for t in 0..ts.len() {
            let Some(s) = map[t] else { continue };
            for c in ts.children(t).collect::<Vec<_>>() {
                let Some(cs) = map[c] else { continue };
                if !ss.is_ancestor(s, cs) || !tr[c].is_some_and(|r| matches!(r.part, Part::Forearm | Part::Hand | Part::Calf | Part::Foot)) {
                    continue;
                }
                let a = dir(&sw, s, cs).angle_between(dir(&tw, t, c)).to_degrees();
                worst = worst.max(a);
                assert!(a < 1.0, "frame {f}: {} -> {} is {a:.2} deg off", ts.names[t], ts.names[c]);
            }
        }
        // standing: the head above the pelvis, the feet below it
        let at = |p: Part| tr.iter().position(|r| r.is_some_and(|r| r.part == p)).map(|i| Vec3::from(tw[i].translation)).unwrap();
        assert!(at(Part::Head).z > at(Part::Pelvis).z + 10.0, "frame {f}: head {:?} pelvis {:?}", at(Part::Head), at(Part::Pelvis));
        assert!(at(Part::Foot).z < at(Part::Pelvis).z - 10.0, "frame {f}: foot below the pelvis");
    }
    println!("worst limb direction difference {worst:.3} deg");
    // the exported SMD has a frame per source frame and the target's skeleton
    let frames: Vec<_> = (0..sq.frames.max(1)).map(|f| rt.frame(&ts, &ss.world(&src.sequence_pose(seq, f as f32, &base)))).collect();
    let smd = retarget::to_smd(tgt.main(), &frames);
    assert_eq!(smd.frames.len(), sq.frames.max(1) as usize);
    assert_eq!(smd.nodes.len(), ts.len());
    let dmx = retarget::to_dmx(tgt.main(), "scout", "citizen_idle", sq.fps, &frames);
    assert!(dmx.contains("DmeChannelsClip"));
}

/// TF2 heavy's taunt01 onto the scout (same bone names, other proportions and reference pose):
/// every limb bone points the way the heavy's does, and the torso turns as the heavy's does.
#[test]
fn heavy_taunt_on_scout() {
    let Some(fs) = mount() else { return };
    let (Some(src), Some(tgt)) = (load(&fs, &["models/player/heavy.mdl"]), load(&fs, &["models/player/scout.mdl"])) else {
        println!("skipped: no heavy / scout in the mounted game");
        return;
    };
    let (ss, ts) = (Skeleton::from_mdl(src.main()), Skeleton::from_mdl(tgt.main()));
    let (sr, tr) = (retarget::roles(&ss), retarget::roles(&ts));
    let map = retarget::auto_map(&ss, &sr, &ts, &tr);
    let rt = Retarget::new(&ss, &sr, &ts, &tr, map.clone(), RestMatch::Limbs, None);
    let src_rest: Vec<Affine3A> = ss.world(&ss.bind).into_iter().map(|w| Affine3A::from_quat(retarget::body_frame(&ss, &sr)) * w).collect();
    let own = ts.world(&Retarget::new(&ss, &sr, &ts, &tr, map.clone(), RestMatch::Off, None).frame(&ts, &src_rest));
    let seq = src.seqs.iter().position(|s| s.name.eq_ignore_ascii_case("taunt01")).unwrap_or_else(|| pick_idle(&src));
    let base: Vec<f32> = src.pose_params.iter().map(|p| if p.start <= 0.0 && p.end >= 0.0 { 0.0 } else { (p.start + p.end) * 0.5 }).collect();
    println!("{} ({} frames), {} of {} mapped, scale {:.3}", src.seqs[seq].name, src.seqs[seq].frames, rt.mapped(), ts.len(), rt.scale);
    let mut worst = (0.0f32, String::new());
    let mut per_pair: std::collections::BTreeMap<String, f32> = Default::default();
    for f in (0..src.seqs[seq].frames.max(1)).step_by(6) {
        let sw = ss.world(&src.sequence_pose(seq, f as f32, &base));
        let tw = ts.world(&rt.frame(&ts, &sw));
        for t in 0..ts.len() {
            let Some(s) = map[t] else { continue };
            if torso(tr[t]) {
                let a = quat_angle(world_delta(&tw[t], &own[t]), world_delta(&sw[s], &src_rest[s]));
                let e = per_pair.entry(format!("{} (turn)", ts.names[t])).or_default();
                *e = e.max(a);
                if a > worst.0 {
                    worst = (a, format!("frame {f}: {} turn", ts.names[t]));
                }
                continue;
            }
            for c in ts.children(t).collect::<Vec<_>>() {
                let Some(cs) = map[c] else { continue };
                if !tr[c].is_some_and(|r| matches!(r.part, Part::UpperArm | Part::Forearm | Part::Hand | Part::Calf | Part::Foot)) || !ss.is_ancestor(s, cs) {
                    continue;
                }
                let a = dir(&sw, s, cs).angle_between(dir(&tw, t, c)).to_degrees();
                let e = per_pair.entry(format!("{} -> {}", ts.names[t], ts.names[c])).or_default();
                *e = e.max(a);
                if a > worst.0 {
                    worst = (a, format!("frame {f}: {} -> {}", ts.names[t], ts.names[c]));
                }
            }
        }
    }
    let mut pairs: Vec<_> = per_pair.into_iter().collect();
    pairs.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (p, a) in pairs.iter().take(10) {
        println!("  {p:<36} {a:.3} deg");
    }
    println!("worst direction difference {:.3} deg ({})", worst.0, worst.1);
    assert!(worst.0 < 1.0, "{} is {:.2} deg off", worst.1, worst.0);
}

fn torso(r: Option<retarget::Role>) -> bool {
    r.is_some_and(|r| matches!(r.part, Part::Pelvis | Part::Spine | Part::Neck | Part::Head))
}

/// Rotation each bone made away from its rest pose (world space).
fn world_delta(pose: &Affine3A, rest: &Affine3A) -> glam::Quat {
    pose.to_scale_rotation_translation().1 * rest.to_scale_rotation_translation().1.inverse()
}

/// Half-Life 2 animations on TF2 classes: the pelvis, spine, neck and head keep the class's own
/// posture and only take the citizen's motion. (Matching them to the citizen's straight spine
/// tilted the scout's pelvis back 18 deg and the soldier's 31 deg: a shrimp.)
#[test]
fn citizen_keeps_the_tf2_torso_posture() {
    let Some(fs) = mount() else { return };
    let Some(src) = load(&fs, &["models/humans/group01/male_07.mdl"]) else { return };
    let ss = Skeleton::from_mdl(src.main());
    let sr = retarget::roles(&ss);
    let gs = retarget::body_frame(&ss, &sr);
    let src_rest: Vec<Affine3A> = ss.world(&ss.bind).into_iter().map(|w| Affine3A::from_quat(gs) * w).collect();
    let base: Vec<f32> = src.pose_params.iter().map(|p| if p.start <= 0.0 && p.end >= 0.0 { 0.0 } else { (p.start + p.end) * 0.5 }).collect();
    for tp in ["models/player/scout.mdl", "models/player/soldier.mdl"] {
        let Some(tgt) = load(&fs, &[tp]) else { continue };
        let ts = Skeleton::from_mdl(tgt.main());
        let tr = retarget::roles(&ts);
        let map = retarget::auto_map(&ss, &sr, &ts, &tr);
        let rt = Retarget::new(&ss, &sr, &ts, &tr, map.clone(), RestMatch::Limbs, None);
        let own = ts.world(&Retarget::new(&ss, &sr, &ts, &tr, map.clone(), RestMatch::Off, None).frame(&ts, &src_rest));
        let rest = ts.world(&rt.frame(&ts, &src_rest));
        let mut worst = 0.0f32;
        for t in (0..ts.len()).filter(|&t| torso(tr[t]) && map[t].is_some()) {
            worst = worst.max(retarget_angle(&own[t], &rest[t]));
        }
        assert!(worst < 0.01, "{tp}: the torso's rest posture changed by {worst:.3} deg");
        // in an idle, every torso bone turns exactly as much as the citizen's does
        let seq = pick_idle(&src);
        let mut worst = (0.0f32, String::new());
        for f in (0..src.seqs[seq].frames.max(1)).step_by(10) {
            let sw = ss.world(&src.sequence_pose(seq, f as f32, &base));
            let tw = ts.world(&rt.frame(&ts, &sw));
            for t in (0..ts.len()).filter(|&t| torso(tr[t])) {
                let Some(s) = map[t] else { continue };
                let a = quat_angle(world_delta(&tw[t], &own[t]), world_delta(&sw[s], &src_rest[s]));
                if a > worst.0 {
                    worst = (a, format!("frame {f} {}", ts.names[t]));
                }
            }
        }
        println!("{tp} on {}: torso motion off by {:.3} deg at most ({})", src.seqs[seq].name, worst.0, worst.1);
        assert!(worst.0 < 0.05, "{tp}: {} moved {:.3} deg differently from the citizen", worst.1, worst.0);
    }
}

#[test]
fn scout_on_scout_is_unchanged() {
    let Some(fs) = mount() else { return };
    let Some(scene) = load(&fs, &["models/player/scout.mdl"]) else {
        println!("skipped: no scout in the mounted game");
        return;
    };
    let sk = Skeleton::from_mdl(scene.main());
    let r = retarget::roles(&sk);
    let rt = Retarget::new(&sk, &r, &sk, &r, retarget::auto_map(&sk, &r, &sk, &r), RestMatch::All, None);
    assert_eq!(rt.mapped(), sk.len());
    assert!((rt.scale - 1.0).abs() < 1e-4);
    let seq = pick_idle(&scene);
    let base: Vec<f32> = scene.pose_params.iter().map(|p| if p.start <= 0.0 && p.end >= 0.0 { 0.0 } else { (p.start + p.end) * 0.5 }).collect();
    let pose = scene.sequence_pose(seq, 3.0, &base);
    let sw = sk.world(&pose);
    let tw = sk.world(&rt.frame(&sk, &sw));
    let mut worst = (0.0f32, 0.0f32);
    for i in 0..sk.len() {
        let a = retarget_angle(&sw[i], &tw[i]);
        let d = (Vec3::from(sw[i].translation) - Vec3::from(tw[i].translation)).length();
        if a > 0.01 || d > 0.5 {
            println!("  {:<28} {a:.4} deg {d:.3} units (local offset in the animation {:.3})", sk.names[i], (pose[i].0 - sk.bind[i].0).length());
        }
        worst = (worst.0.max(a), worst.1.max(d));
    }
    println!("{}: worst {:.4} deg, {:.4} units", scene.seqs[seq].name, worst.0, worst.1);
    assert!(worst.0 < 0.01, "rotations should be unchanged");
    assert!(worst.1 < 0.01, "positions (animated offsets included) should be unchanged");
}

/// Export the citizen's idle retargeted onto the scout as SMD and DMX, compile both with TF2's
/// studiomdl against a decompiled scout (`GS_SCOUT_QC`, default: the `test` session's
/// decompiled hwm scout) and compare the compiled frames with the retargeted ones.
#[test]
#[ignore = "needs TF2's studiomdl and a decompiled scout QC"]
fn retargeted_animation_compiles() {
    use golden_stunstick::anim::Rig;
    use golden_stunstick::compile::{self, CompileJob, CompileMsg};
    use golden_stunstick::formats::mdl::Mdl;
    let tf = PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Team Fortress 2");
    let qc = std::env::var("GS_SCOUT_QC").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(r"target\release\goldenstunstick_files\sessions\test\decompiled\models\player\hwm\scout\scout.qc"));
    if !qc.is_file() || !tf.join("bin/studiomdl.exe").is_file() {
        println!("skipped: {} or TF2's studiomdl not found", qc.display());
        return;
    }
    let qc = std::path::absolute(&qc).unwrap();
    let Some(fs) = mount() else { return };
    let (Some(src), Some(tgt)) = (load(&fs, &["models/humans/group01/male_07.mdl"]), load(&fs, &["models/player/scout.mdl"])) else { return };
    let (ss, ts) = (Skeleton::from_mdl(src.main()), Skeleton::from_mdl(tgt.main()));
    let (sr, tr) = (retarget::roles(&ss), retarget::roles(&ts));
    let map = retarget::auto_map(&ss, &sr, &ts, &tr);
    let mut rt = Retarget::new(&ss, &sr, &ts, &tr, map.clone(), RestMatch::Limbs, None);
    // a hand-made correction goes into the export too
    let pelvis = ts.index("bip_pelvis").unwrap();
    rt.corrections[pelvis] = retarget::Correction { turn: Vec3::new(8.0, 0.0, 0.0), ..Default::default() };
    let seq = pick_idle(&src);
    let base: Vec<f32> = src.pose_params.iter().map(|p| if p.start <= 0.0 && p.end >= 0.0 { 0.0 } else { (p.start + p.end) * 0.5 }).collect();
    let n = src.seqs[seq].frames.max(1);
    let frames: Vec<_> = (0..n).map(|f| rt.frame(&ts, &ss.world(&src.sequence_pose(seq, f as f32, &base)))).collect();
    let dir = qc.parent().unwrap().to_path_buf();
    std::fs::write(dir.join("gs_retarget.smd"), retarget::to_smd(tgt.main(), &frames).write()).unwrap();
    std::fs::write(dir.join("gs_retarget.dmx"), retarget::to_dmx(tgt.main(), "scout", "gs_retarget", 30.0, &frames)).unwrap();
    let rig = Rig::load(&qc).expect("scout rig");
    let body = rig.meshes.first().map(|m| m.file.file_name().unwrap().to_string_lossy().to_string()).unwrap();
    for ext in ["smd", "dmx"] {
        let test_qc = dir.join(format!("gs_retarget_test_{ext}.qc"));
        std::fs::write(&test_qc, format!("$modelname \"gstest/retarget_{ext}.mdl\"\n$body body \"{body}\"\n$cdmaterials \"models/player/scout/\"\n$sequence \"idle\" \"gs_retarget.{ext}\" fps 30 loop\n")).unwrap();
        let game = std::env::temp_dir().join("gs_retarget_game");
        compile::make_temp_game(&game, None).unwrap();
        let job = CompileJob { studiomdl: tf.join("bin/studiomdl.exe"), game_dir: game.clone(), qc: test_qc.clone(), extra_args: vec![] };
        let (tx, rx) = std::sync::mpsc::channel();
        compile::run(&job, &tx);
        drop(tx);
        let mut ok = false;
        let mut lines = vec![];
        for m in rx {
            match m {
                CompileMsg::Line(l) => lines.push(l),
                CompileMsg::Finished { success, .. } => ok = success,
            }
        }
        if !ok {
            for l in lines.iter().rev().take(15) {
                println!("{l}");
            }
        }
        assert!(ok, "{ext}: the retargeted animation did not compile");
        let mdl = Mdl::parse(std::fs::read(game.join(format!("models/gstest/retarget_{ext}.mdl"))).unwrap()).unwrap();
        assert_eq!(mdl.anims[0].numframes, n, "{ext}: frame count");
        let csk = Skeleton::from_mdl(&mdl);
        let mut worst = 0.0f32;
        for f in (0..n).step_by(7) {
            let cw = csk.world(&mdl.decode_frame(0, f, None));
            let ow = ts.world(&frames[f as usize]);
            for t in (0..ts.len()).filter(|&t| map[t].is_some()) {
                let Some(c) = csk.index(&ts.names[t]) else { continue };
                worst = worst.max(retarget_angle(&ow[t], &cw[c]));
            }
        }
        println!("{ext}: {n} frames compiled, worst bone rotation difference {worst:.3} deg");
        assert!(worst < 0.5, "{ext}: the compiled animation differs by {worst:.3} deg");
        let _ = std::fs::remove_file(&test_qc);
    }
    for f in ["gs_retarget.smd", "gs_retarget.dmx"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
}

fn retarget_angle(a: &Affine3A, b: &Affine3A) -> f32 {
    quat_angle(a.to_scale_rotation_translation().1, b.to_scale_rotation_translation().1)
}

/// Degrees between two rotations, accurate near zero (acos of a dot product is not: f32
/// rounding alone reads as 0.05 deg).
fn quat_angle(a: glam::Quat, b: glam::Quat) -> f32 {
    let d = a.inverse() * b;
    2.0 * Vec3::new(d.x, d.y, d.z).length().min(1.0).asin().to_degrees()
}
