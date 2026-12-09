# Animator: Animation Editor

The **Animator** tab has two pages: the **Animation Editor** (this page) and the
[Animation Retargeter](AnimationRetargeter.md), which moves an animation from one model onto
another.

The Animation Editor animates the skeleton of a model described by a `.qc` file – typically a
model you decompiled with the MDL Decompiler (Compilers & Decompilers tab), or your own source
files. Animations made with the retargeter open here with **Send to Animation Editor**.

## Opening a QC

**Open QC…** reads the QC (and every `$include`d QCI) and loads:

- **Meshes** – the first choice of every `$body`, `$model` and `$bodygroup`, from SMD or DMX
  (binary encodings 1–5 and KeyValues2 text; skeleton, skinning weights, UVs and face-set
  materials are read, flex shapes are not).
- **Skeleton** – the union of the mesh SMDs' skeletons; its bind pose is frame 0 of the first
  mesh. QCs without meshes (animation-only) take the skeleton from their first
  `$sequence`/`$animation` SMD.
- **Textures** – SMD material names are looked up through the QC's `$cdmaterials` in the
  session's mounted game (first search path wins), via VMT `$basetexture` (including `patch`
  materials) to the VTF.
- **Eyes** – a QC `eyeball` whose material uses the `EyeRefract` or `Eyes` shader gets its iris
  (`$iris`) projected onto the eyeball the way the engine does it, sized by the eyeball's iris
  size and the shader's `$dilation`. The eyes look straight ahead across the body's up direction,
  so Y-up rigs such as TF2's characters show their pupils too.

*Stand the model up* (on by default) is a display-only rotation for rigs authored lying down
(TF2 characters, for example: their reference skeletons are Y-up). It is applied while the
animation still lies like the reference pose – a new animation, say – and worked out again when
an animation is opened, created or imported. Animations that are upright already, such as an SMD
from a decompiled `_animations` model, are shown as they are. It never changes saved or exported
data.

## Camera (free fly)

The Animator camera flies freely, so you can get right up to a hand or a face while posing.

| Input | Action |
|---|---|
| **W A S D** (or arrow keys) | fly forward / left / back / right (while the pointer is over the viewport) |
| **Q / E** | fly down / up |
| Shift / Alt | 3× faster / 4× slower |
| **Right drag** | look around (mouse look); scrolling while looking or flying changes the flying speed |
| Wheel | smooth dolly toward the focus point (and on through it) |
| Left drag on empty space | orbit around the focus point |
| Middle drag / Shift + left drag | pan |
| **F** | fly smoothly to the selected bone (or frame the whole model when nothing is selected) |

Movement accelerates and slows down smoothly. The flying speed is set from the model's size when
a QC is opened.

## Posing: the Move and Rotate tools

Click a joint to select it (joints are grabbed within 14 pixels). The selected bone shows a
gizmo for the current tool. **Right-click a bone** to select it and switch between **Move** and
**Rotate** (the *Posing tool* buttons in the left panel do the same).

| Tool | Handle | Drag to… |
|---|---|---|
| Move | red arrow | move the bone sideways (horizontally, across the view) |
| Move | green arrow | move it straight up / down |
| Move / Rotate | yellow centre | move it freely in the view plane |
| Rotate | red ring | turn the bone left / right (around the vertical axis) |
| Rotate | green ring | tilt it up / down (around the view's horizontal axis) |
| Rotate | outer ring | twist it around the view direction |

A left drag that starts on a joint (not on a handle) selects it and moves it freely. Ctrl + left
drag anywhere moves the already-selected bone (handy when joints overlap). Dragging pauses
playback.

What "moving" a bone does:

- an **IK hand/foot** (green, easy rig on) goes where you drag it and the whole limb follows;
- the **root bone** and, with the easy rig on, the **pelvis** are translated;
- any **other bone swings around its parent's joint**, so the skeleton keeps its bone lengths
  (drag an elbow and the upper arm turns at the shoulder). Turn on *Moving a bone stretches it*
  to translate the bone itself instead, like Source Filmmaker's move tool.

Rotating always turns the bone itself around its own joint; for an IK hand/foot that changes only
the hand/foot, not the limb.

The selected bone also has numeric **Position** / **Rotation °** fields in the left panel
(local to its parent, rotation in Source's X/Y/Z Euler order), plus *Reset bone* and
*Reset whole pose*.

## Easy rig

**Create easy rig** finds limbs from bone names:

- arms: `hand`/`wrist` → forearm → upper arm → clavicle/collar/shoulder
- legs: `foot`/`ankle` → calf/knee → thigh/hip

Valve biped `Wrist` helper bones are skipped when a real `Hand` bone shares the forearm.
Each chain can be toggled or removed, and *Add IK chain ending at '<bone>'* makes a custom chain
from the selected bone and its two parents.

Dragging an effector works like Source Filmmaker's easy rig: an exact two-bone solve on the
upper arm/forearm (thigh/calf), with the clavicle and pelvis left alone.

- The hand/foot goes exactly where you drag it, in any direction (straight up included), and
  keeps its own rotation. Past the limb's reach it stretches toward the cursor.
- The elbow/knee always bends the natural way. Its direction comes from the model's reference
  pose and is kept relative to the body: knees forward, elbows back. If the reference limb is
  perfectly straight, knees follow the toes and elbows point the opposite way.
- The upper and lower bones get a fixed, twist-free orientation, so dragging back and forth
  never corkscrews the arm. Dragging back to a spot gives exactly the same pose.

### Hands and feet stay put

With *Hands and feet stay put* on (the default), the easy rig behaves like Source Filmmaker's,
where hands and feet have IK handles of their own: moving or turning the **pelvis**, the
**spine**, a **clavicle** or any other bone above a limb leaves its hand/foot exactly where it
was, rotation included, and the elbow/knee keeps pointing the same way (towards a point in
front of where it was). Lower the pelvis and the knees bend; turn the chest and the hands stay
on whatever they were holding.

- This applies to the Move and Rotate tools and to the bone's Position / Rotation fields.
- During one drag the hands and feet keep their spot even when the limb can't reach it for a
  moment: lift the pelvis past the legs' length and they lift off and stretch towards the spot,
  bring it back down and they land where they were.
- The "pelvis" is the bone the whole body hangs from: the deepest bone above every limb and the
  bone named `pelvis`/`hips`. That is the pelvis itself on most rigs (TF2's `bip_pelvis`, HL2's
  `ValveBiped.Bip01_Pelvis`), and Biped's centre-of-mass bone `ValveBiped.Bip01` on rigs whose
  spine hangs from it. Bones *above* it (a separate root bone) still carry the whole model,
  hands and feet included, like SFM's `rig_root`.
- Bones inside a limb (upper arm, forearm, thigh, calf, hand, foot, fingers) are still posed
  directly. Rotating the upper arm swings the arm.
- Turn the option off to have the hands and feet move with the body again, for example to
  move a whole TF2 character by its pelvis (there the pelvis is the root).

## Keys, frames and transitions

- Editing a bone on a frame without a key **creates a key** from the current interpolated pose
  (auto-key). **Set key (K)** does the same without editing.
- **Delete key** (Del), **Copy pose** / **Paste pose**, **< key** / **key >** jump between keys.
- The key track: click or drag to pick a frame. **Mouse wheel** over it zooms in (up) and out
  (down) around the mouse, for imported SMDs with a key on every frame; **Shift + wheel** pans,
  the view follows the playhead during playback and **Fit** shows every frame again. **Hold
  the left button on a key** to move it left or right: it turns green while held and stays where
  you let go (it never lands on another key; drag past it to go beyond). One undo step per move.
- **Frames** and **FPS** set the animation length; **Loop** makes the last key blend back into the
  first over the remaining frames.
- Each key has a **transition** to the next key:

| Transition | Curve |
|---|---|
| Linear | constant speed |
| Smooth | ease in + ease out (smoothstep) |
| Ease in / Ease out | slow start / slow end |
| Spline | Catmull-Rom through the neighbouring keys (no stops at keys) |
| Hold | step: the pose holds until the next key |

- **Smoothing** (0–1) blends *every* transition toward the spline through the keys, to round off
  a pose-to-pose animation.
- **Fade frame A into frame B** replaces the keys between A and B with a single transition from
  A's pose to B's pose using the chosen curve – an easy way to make two frames fade into each
  other.
- Undo / redo: **Ctrl+Z** / **Ctrl+Y**. Play / pause: **Space**.

## Saving

Animations are saved as text in the session:

```
goldenstunstick_files\sessions\<session>\animations\<name>.txt
```

- **Save** (Ctrl+S) – uses the animation's name; an animation that has never been named gets
  `<qc name>_animation_N` with the next free number (e.g. `tfheavymodel_animation_12`).
- **Save as…** – choose the name.
- **New animation** – a fresh animation for the current QC (bind pose at frame 0); it is not
  written to disk until you save it.
- Switching QC / opening another animation with unsaved changes asks to save, discard or cancel.

## Opening a saved animation

**Open animation…** lists the session's `animations` folder (or *Browse…*). Then:

1. The QC stored in the file is loaded. If it no longer exists you are told so and asked where
   the QC is now.
2. The animation's bones (names and parents) are compared with the QC's skeleton. If they differ,
   a popup lists every difference and lets you **Continue** (bones are matched by name; bones the
   animation does not have use the model's bind pose) or **Cancel**.

## Importing an SMD animation

**Import SMD…** opens any animation SMD (`nodes` + `skeleton` frames, e.g. from a decompiled
model) on the current QC's skeleton. It becomes a normal animation document with one linear key
per SMD frame, in exactly the same layout as a saved animation `.txt`. It is **not saved** until
you press Save (then it goes into the session's `animations` folder like any other animation).
FPS and Loop are taken from the QC's `$sequence` / `$animation` that uses the SMD, if there is
one (otherwise 30 fps).

If the SMD's bones are not the same as the QC's, a popup lists the differences first and lets you
**Continue** or **Cancel**. To keep the motion as close to the original as possible:

| Difference | What the import does |
|---|---|
| Same bones, any order | matched by name; local transforms copied exactly |
| Model bone missing from the SMD | keeps the model's reference pose |
| Extra bone in the SMD | ignored |
| Bone with a different parent | converted through world space, so it stays where the SMD puts it |
| Differently proportioned skeleton (many bone lengths differ, e.g. a female animation on a male model) | the SMD's rotations are used with the model's own bone lengths, and root motion is scaled by the size ratio, so the mesh doesn't stretch |

From the command line, `--qc <file> --import-smd <file>` imports an SMD (accepting skeleton
differences) right after the QC opens.

`tests/animator_smd_import.rs` checks a round trip on the same skeleton (positions within
0.0001 units, rotations within 0.06°, the limit of SMD's Euler angles), reparented, missing and
extra bones, and alyx's SMD on the Male_07 skeleton (bone lengths kept exactly).

## Exporting

**Export SMD…** / **Export DMX…** open a save dialog in the QC's folder with the animation's
name pre-filled (rename freely). Every frame is sampled, so easing and smoothing are baked in.

- **SMD** – standard `nodes` / `skeleton` animation SMD.
- **DMX** – KeyValues2 DMX, `format model 1` (the version Source SDK 2013 / TF2 studiomdl reads
  natively; newer format versions need `dmxconvert`), with integer time ticks.

Both formats are covered by `tests/animator_export.rs`, which exports an IK-posed animation,
compiles it with TF2's studiomdl and checks the edited rotation survives (0.600 rad in, 0.600 rad
out). Use the exported file in a QC like any other animation:

```
$sequence "my_taunt" "my_taunt.smd" fps 30 loop
```

## The animation .txt format

```
// Golden Stunstick animation
version 1
name heavy_animation_1
qc C:\models\heavy\heavy.qc
fps 30
frames 60
loop 0
smoothing 0
bones 79
bone "bip_pelvis" ""
bone "bip_spine_0" "bip_pelvis"
...
key 0 smooth
  0 px py pz qx qy qz qw     <- bone index, local position, local rotation quaternion
  ...
endkey
key 30 linear
  ...
endkey
```
