# Animation Retargeter

The second page of the **Animator** tab, after the [Animation Editor](Animator.md). It plays an
animation made for one skeleton on another model. For example, a Half-Life 2 citizen's idle on
Team Fortress 2's scout. Both models come straight from the mounted game (or from `.mdl` files
on disk). The original plays on the left (**Before**) and the retargeted animation on the right
(**After**), in step, so you can compare them frame by frame.

## Using it

1. **Source (animation from)**: *Choose model…* picks a model of the mounted game (filter by
   name or folder); *Browse…* opens an `.mdl` on disk. Then pick its **Animation**: every
   sequence of the model and its `$includemodel`s (`[delta]` marks additive ones; the filter box
   narrows the list). A plain idle is picked to start with.
2. **Target (animation onto)**: the model that gets the animation.
3. Check the **After** view. If a bone follows the wrong source bone, fix it in the **Bone map**
   (left). If it follows the right one but sits wrong (hips leaning back, a head looking down),
   turn or move it with **Pose correction**.
4. **Export SMD…** / **Export DMX…**, or **Send to Animation Editor**.

The camera is shared by both views: left drag orbits, right drag or the wheel zooms, middle
drag (or Shift + left drag) pans. **Frame models** re-centres them. The bar at the bottom has
Play / Pause, the frame slider and the playback speed. *Mesh* and *Bones* toggle what is drawn.

| Option | What it does |
|---|---|
| **Match rest poses** (*Arms and legs*) | bends the target's reference pose so mapped bones point the way their source bones do before the motion is copied (an A-pose target and a T-pose source, say). **Arms and legs**: clavicles, arms, hands, fingers, legs and feet; the pelvis, spine, neck and head keep the target's own posture and only take the source's motion. **Every bone**: the torso too. That copies the source's spine shape exactly, but a straight Half-Life 2 spine tilts a TF2 pelvis back (18° on the scout, 31° on the soldier) and hunches the class over. **Off**: the rotations are copied onto the target's own reference pose |
| **Root motion** (off) | adds the sequence's movement, so walks and runs move forward. Off: the animation plays in place |
| **Hip height scale** (Auto) | how far the pelvis moves compared with the source. Auto is the target's hip height over the source's (1.21 for a citizen onto the scout); untick Auto to set it yourself |

## The bone map

Every bone of the target is listed with the source bone it follows. Bones are matched
automatically:

1. bones with **the same name** (TF2 onto TF2, Half-Life 2 onto Half-Life 2);
2. bones with **the same role**, read from their names: pelvis, spine (spread evenly when
   the two spines have a different number of bones), neck, head, clavicle, upper arm, forearm,
   hand, every finger segment, thigh, calf, foot and toe, each with its side. This reads Valve
   biped (`ValveBiped.Bip01_L_Forearm`), TF2 (`bip_lowerArm_L`), Mixamo
   (`mixamorig:LeftForeArm`) and most hand-made rigs. Helper, twist, jiggle, weapon, prop and
   face bones get no role.

For a citizen onto the scout this maps all 53 body bones (fingers included). The scout's
weapon, dogtag and backpack bones keep its own reference pose.

To change a pair, open the bone's drop-down and pick another source bone, or *(none: keep the
reference pose)*. The list shows each source bone's role. You can also select a bone, by
clicking its name or its joint in the **After** view, and **Ctrl+click** a joint in the
**Before** view to map it there. The selected bone is drawn in yellow in both views, and bones
that follow nothing are drawn grey. **Auto-map** redoes the automatic map, **Same names only**
maps only identically named bones, and **Clear all** unmaps everything.

## Pose correction

Above the bone list, **Pose correction** turns or moves the selected bone by hand. The change
applies to every frame and goes into the exports. Corrected bones are listed, and drawn in the
**After** view, in light blue.

| Control | What it does |
|---|---|
| **Tilt** | forward (+) / back (−), in degrees |
| **Lean** | to the model's left (+) / right (−) |
| **Turn** | to the left (+) / right (−) |
| **Move** | forward, left and up, in units |
| **Bones below follow** | on: everything below the bone turns with it (turning a spine bone bends the whole upper body). Off: only this bone turns; the bones below keep the source's motion, and the skeleton stays connected |
| **Reset bone** / **Reset all** | removes the correction(s) |
| **Mirror to …** | copies a left / right bone's correction to the same bone on the other side, mirrored |

The directions are the body's in the target's reference pose: forward, left and up as the model
stands. They then move with the bone, so a pelvis tilted forward stays tilted forward when the
animation turns around. Move uses the parent bone's directions; for the root bone, the
animation's own. For frame-by-frame fixes, **Send to Animation Editor** and key them there.

## How it works

- Both reference poses are first stood up in animation space (up +Z, facing +X), using the
  pelvis-to-head direction and the left / right limbs. A reference pose can lie down (TF2's are
  authored Y-up), but animations always stand. With no animation picked yet, the **After** view
  shows the target's reference pose stood up this way.
- Each frame, every mapped bone gets the world-space rotation its source bone made away from the
  source's reference pose, on top of the target's (matched) reference pose. Each rig's bones can
  have their own local axes, so copying local rotations would twist them. With *Arms and legs*,
  the pelvis, spine, neck and head of a TF2 class therefore keep their own posture and turn
  exactly as much as the citizen's.
- The pelvis follows the source's position, scaled by the hip height. Every other bone keeps the
  target's own bone lengths. When the animation also moves a bone away from its parent (TF2
  animations stretch the spine and move dogtags, backpacks and weapon bones), the target bone
  moves by the same amount, scaled by the bone length ratio.
- Unmapped bones keep the target's reference pose relative to their parent.
- Pose corrections are applied last, bone by bone from the root down.

## Exporting

- **Export SMD…** writes a standard animation SMD for the target's skeleton. Its root bones are
  turned the way studiomdl expects, like the MDL Decompiler's animation SMDs, so it drops into
  the target's decompiled QC:

  ```
  $sequence "scout_idle_subtle" "scout_idle_subtle.smd" fps 30 loop
  ```

  The notice after exporting shows that line with the right name, fps and `loop`.
- **Export DMX…** writes the same animation as KeyValues2 DMX (`format model 1`, as the Animation
  Editor's DMX export).
- **Send to Animation Editor** saves the SMD in the session's `retargeted` folder and opens it in
  the Animation Editor as a new, unsaved animation (with key reduction, like *Import SMD…*). The
  editor needs the target's QC open: decompile the target with the MDL Decompiler, open its
  `.qc` in the Animation Editor, then press Send.

Both dialogs start in the session's `retargeted` folder, with `<target>_<sequence>` as the name.

## Command line

`--session <name> --retarget-source <models/...mdl | file.mdl> --retarget-target <...>
[--retarget-seq <sequence>] [--retarget-match limbs|all|off]
[--retarget-correct <bone>=<tilt>,<lean>,<turn>[,<forward>,<left>,<up>][,carry]]...
[--retarget-export <file.smd | file.dmx>] [--retarget-send]` loads both models once the game
is mounted and picks the sequence. It sets *Match rest poses* and any pose corrections; repeat
`--retarget-correct` for each bone, e.g. `--retarget-correct bip_pelvis=10,0,0`. It then
optionally writes the export, or sends the result to the Animation Editor (open its QC with
`--qc`).
`--window-shot <png>` saves the whole window once everything has loaded.
`--tab retargeter` just opens the page.

## Tests

- `src/retarget.rs` unit tests: roles for Valve biped, TF2 and Mixamo names. A T-pose rig is
  retargeted onto a lying-down, A-pose, 20 % bigger rig with other local bone axes, and every
  limb points within 0.05° of its source with the target's own bone lengths. A rig onto itself
  reproduces the animation exactly with every *Match rest poses* setting. A target with a
  leaning spine keeps it with *Arms and legs* (and loses it with *Every bone*). Corrections turn
  about the body's axes as they move with the animation; without *Bones below follow* the bones
  below keep their rotation and stay attached, and with it they turn along. Moves and the rest
  pose are checked too.
- `tests/retarget_models.rs` (FC SDK mount, skipped without it): the citizen's 53 body bones
  map to the scout's, and on an idle every forearm, hand, calf and foot points within 0.03° of
  its source. On the scout and the soldier, the pelvis, spine, neck and head keep the class's
  own posture and turn exactly as the citizen's do. The heavy's taunt01 on the scout (a
  stretching spine, a deep crouch) stays within 0.03° on every arm and leg bone, and within
  0.08° of the heavy's turn on every torso bone. The scout onto itself is unchanged (0.0001°, 0
  units). With `--ignored`, the export (with an 8° pelvis correction) is compiled with TF2's
  studiomdl against a decompiled scout as SMD and as DMX. The compiled frames match the
  retargeted ones within 0.006°.

## Limits of this basic version

- Hands and feet copy rotations; nothing keeps feet planted or hands on a prop when the
  proportions differ a lot (no IK pass yet).
- Pose corrections are the same on every frame. They are not saved: they last until another
  target model is loaded.
- Blended sequences are taken at their resting pose parameters. Delta (additive) sequences are
  shown on top of the source's reference pose, which is rarely useful.
- Facial animation (flexes) is not carried over.
