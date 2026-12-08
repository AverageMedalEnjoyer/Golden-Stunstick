# Compilers & Decompilers: MDL Compiler and MDL Decompiler

The **Compilers & Decompilers** tab has three pages: **MDL Compiler** and **MDL Decompiler**
(this page) and the [Map Decompiler](MapDecompiler.md).

## MDL Compiler

Runs the session's `studiomdl.exe` with `-game <folder> -nop4` on the input, which is a QC file or
every QC in a folder (optionally including sub-folders); **Browse…** picks either. studiomdl's
output appears in the log as it happens.

**Output** – where the compiled `.mdl`, `.vvd`, `.vtx`, `.phy` and `.ani` files go:

| Choice | Files end up in |
|---|---|
| Game's models folder (default) | `<game>\models\<$modelname>`, as studiomdl normally does |
| Folder next to each QC | `<QC folder>\<sub-folder>` (default `compiled`) |
| Custom folder | the folder you choose |

studiomdl can only write into a game's `models` folder. For the last two choices it compiles
into a private staging game in `%TEMP%`, which searches the session's game content, and the
finished files are then moved to your folder, so the real game folder is not touched. The
staging folder is deleted when the run ends. *Keep the $modelname sub-folders* recreates
`player\john\…` under the output folder. **Open output folder** opens where the last model went.
*Also copy output to* still makes an extra copy (with sub-folders) wherever the files went.

Options: *Check QC before compiling*, `-verbose`, `-nox360`, `-fastbuild`, `-definebones`,
`-printbones`, `-dumpmaterials`, and free-form extra arguments.

### QC pre-check

Before studiomdl starts, the QC and every `$include` are checked for:

- missing closing quotes and unclosed `/*` comments (with the line)
- unbalanced `{` `}` (the line of the unmatched brace)
- missing `$modelname`, `$modelname` without `.mdl`, missing `$cdmaterials`
- mesh / animation / collision files that do not exist (relative to the QC or the including QCI)
- duplicate `$sequence` names
- unknown `$commands`, commands without required values, `$bodygroup` without a `{ }` block

If the pre-check finds errors, studiomdl is not started (untick the option to compile anyway).

### Errors

studiomdl's output is turned into short issues (file, line, what went wrong) shown on the right.
Known messages are recognised (too many bones/verts/materials, unknown bone, unknown command,
missing files, missing braces, duplicate names, bad weights, frame out of range, include models,
collision models, `-game` problems…). **Suggested Fixes** (right-hand button) opens every issue
with the offending source line and a concrete fix.

When a compile fails, an error report is appended to

```
goldenstunstick_files\sessions\<session>\logs\compileerror_MMDDYYYY.txt
```

using the computer's current date (e.g. `compileerror_11222026.txt` for 22 Nov 2026). Each report
has a header with the time, QC, studiomdl and game paths, the short summary with fixes, and the
full studiomdl output. Several failures on the same day are appended to the same file.

## MDL Decompiler

Sources: an MDL file, a folder of MDLs (each model goes into its own sub-folder), or a model
picked from the mounted game. Output (per model):

| File | Contents |
|---|---|
| `<model>.qc` | the QC (optionally split into `_model`, `_textures`, `_bones`, `_animations`, `_collision` QCIs) |
| `<body>.smd` | reference mesh of every body / bodygroup choice |
| `<body>_lodN.smd` | LOD meshes (`$lod` / `$shadowlod` with switch points) |
| `<model>_physics.smd` | collision model (`$collisionmodel` or `$collisionjoints`) |
| `anims/<anim>.smd` | every animation |
| `<body>.vta` | flex shapes |
| `<model>.vrd` | quaternion-interpolation procedural bones |

The QC reproduces: `$modelname`, `$includemodel`, `$body` / `$model` / `$bodygroup`, eyeballs,
flex files, `flexcontroller` and flex rules, `$lod` / `$shadowlod`, `$surfaceprop`, `$contents`,
model flags (`$staticprop`, `$opaque`, `$mostlyopaque`, `$ambientboost`, `$donotcastshadows`,
`$noforcedfade`, `$constantdirectionallight`, …), `$eyeposition`, `$illumposition`,
`$maxeyedeflection`, `$illumpositionattachment`, `$cdmaterials`, `$texturegroup`, `$keyvalues`,
`$definebone` (when needed), `$controller`, `$attachment`, `$bbox`, `$cbox`, `$bonemerge`,
`$hboxset` / `$hbox`, `$ikchain`, `$proceduralbones`, `$jigglebone`, `$poseparameter`,
`$sectionframes`, `$animblocksize`, `$weightlist`, `$animation` (fps, loop, snap, post, delta
via `subtract`, root motion via `walkframe`, `ikrule`, `noautoik`), `$sequence` (blends with
`blendwidth`/`blend`, activities and modifiers, fades, flags, cycle pose, nodes and transitions,
events, `addlayer`/`blendlayer`, weightlists, IK locks, keyvalues), `$declaresequence`, and the
collision block (`$mass`, `$rootbone`, `$concave`, `$inertia`/`$damping`/`$rotdamping` and per-joint
overrides, `$jointmassbias`, `$jointconstrain`, `$jointmerge`, `$noselfcollisions`,
`$jointcollide`, `$jointsurfaceprop`, `$collisiontext`).

### Why the output is accurate

Crowbar-style decompilers commonly get root bones, animation orientation, collision placement and
sequence options subtly wrong. Golden Stunstick's conventions were **measured** against TF2's
studiomdl with probe models (`tests/probe.rs`) instead of assumed:

| Data | What studiomdl does | What the decompiler writes |
|---|---|---|
| Reference skeleton and mesh | stored as in the SMD | unchanged |
| Animation root bones | rotated +90° about Z | rotated −90° |
| `$eyeposition`, `$illumposition` | rotated +90° about Z | rotated −90° |
| `$staticprop` mesh and collision | rotated +90° about Z | rotated −90° |
| `$collisionmodel` | bone space, posed by frame 0 of the first sequence | posed back to the bind pose |
| Root motion (`LX`, `LY`…) | removed from the root bone | added back; `walkframe` pins each piece |
| Root motion of a delta (additive) animation | extracted before `subtract` (options run in QC order) | added back on top of the bind pose; `walkframe` written before `subtract` |
| `loop` on an `$animation` | overwrites the last frame with the first | put on the sequence when the frames differ |
| `$ikchain` present | invents IK rules | the exact rules + `noautoik` |
| `$weightlist` | ignores bones it hasn't loaded yet; sequences take weights from animations | declared after `$definebone`, attached to the animations |
| Bones used only by attachments/hitboxes | removed | kept with `$definebone` |
| Per-bone ragdoll masses edited after compiling | n/a | `$jointmassbias` solved to reproduce every mass exactly |
| Mesh triangle winding | — | chosen so face normals agree with vertex normals |

### Accuracy report

Every decompile runs two checks and shows them under **Accuracy report**:

1. **Self-check** – every SMD written is read back and compared with the data decoded straight
   from the MDL (every frame of every animation, all triangles, vertex weights).
2. **Recompile comparison** (needs studiomdl; on by default) – the QC is compiled into a
   throw-away game folder whose gameinfo.txt mounts the same content, and the new model is
   compared with the original: skeleton (names, parents, bind pose), attachments, hitboxes,
   bodygroups, triangles (positions and UVs), materials and skins, every sequence (activity,
   flags, blends, fades, events, layers, weightlists), animation data frame by frame (worst
   position and rotation error with the animation, frame and bone), root motion, model properties
   (eye/illum positions, boxes, surface prop, contents, flags, pose parameters, IK chains,
   includes, flexes, mass) and physics (solids, convex pieces, bounds, per-bone masses).

### Fixing differences

Under **Accuracy**, two more options build on the recompile comparison (so they need *Verify by
recompiling*; turning an option off turns off the ones below it):

- **Automatically fix differences** – when the comparison finds a difference Golden Stunstick
  knows how to repair, the decompiled files are fixed, recompiled and compared again (a few
  rounds, in case one fix uncovers another) before the final report is shown. The report then has
  a *Fixes applied* line, and the log lists every fix.
- **Ask before making fixes** (only with the option above) – the fixes are not applied right away.
  They are listed under **Suggested fixes**, next to *Accuracy report*, with a green count of the
  fixes still waiting. **Approve** applies a fix (then recompiles and compares again, applying
  follow-ups of the same kind too); **Deny** drops it, and that kind of fix is not suggested again
  for the model. *Suggested fixes* is hidden when nothing is waiting.

| Difference found | Fix |
|---|---|
| Animated bone positions come back one half-float step closer to zero (e.g. a bone parked 400 units away, off by 0.25 units per axis): studiomdl stores them as half floats, recalculates them a hair below the value and truncates | the values are moved a quarter step away from zero in the animation SMDs, so studiomdl stores exactly the original value (the self-check allows that quarter step and says how many values were moved) |
| studiomdl wrote a newer MDL version (49+) or the frame-anim encoding, which version-48 games cannot load | every other `studiomdl.exe` in your Steam libraries is tried (Source SDK Base 2013 first) until one writes the original version; it is used for the verification and set as the session's studiomdl.exe |
| studiomdl removed bones (or stopped on an unknown bone) | the model is decompiled again with `$definebone` for every bone |
| *Skip auto-generated hitboxes* was on, but studiomdl generates different hitboxes | the model is decompiled again with the hitboxes written |

Fixes that decompile again repeat the file edits approved earlier, so nothing is lost.

Results from the test suite on TF2 (all checks pass):

| Model | Notes |
|---|---|
| `props_2fort/oildrum.mdl` | static prop, 6 skins, LOD, collision |
| `weapons/w_models/w_shotgun.mdl` | original compiler did not weld vertices (reported as a note) |
| `weapons/c_models/c_shotgun/c_shotgun.mdl` | 10 attachments, bone kept by `$definebone` |
| `player/heavy.mdl` | 79 bones, 259 sequences, 46 flexes, eyeballs, 16-solid ragdoll, 8 skins, LODs |
| `player/heavy_animations.mdl` | 819 animations, 317 sequences, IK rules, blends, weightlists; 14 350 frames compared, worst error 0.06 units / 0.08° (studiomdl re-compression) |
| `player/scout_animations.mdl` | 1012 animations, delta double-jump layers with 510 units of root motion; with the half-float fix (`tests/roundtrip.rs`, `autofix_scout_animations`) 20 527 frames compared, worst error 0.06 units / 0.1° |

Differences that studiomdl itself introduces are reported as notes, not hidden: vertex welding,
unused materials in the original, header mass vs. edited ragdoll masses, and looping animations
whose last frame differs from the first. A looping sequence's `loop` also flags its *first*
animation, and studiomdl then overwrites that animation's last frame; a bone that loses its
motion that way is stored as a half float, so it can move by up to one half-float step on every
frame. No QC option avoids this, and the report names those bones in a note.

### Command line

`--session <name> --decompile <models/...mdl> [--decompile-out <folder>] [--autofix]
[--ask-fixes] [--approve-fixes] [--screenshot <png>]` decompiles a model of the mounted game
(into the session's `decompiled` folder unless `--decompile-out` is given), optionally approves
every suggested fix, and with `--screenshot` saves the whole window once everything is done,
then closes.

### Known limitations

- Stereo flex `flexpair` split widths are approximated (the MDL keeps only per-vertex side weights).
- Eyelid (DME) flex rules have no QC syntax; studiomdl regenerates them from eyelid data and they
  are written as comments.
- CS:GO frame-encoded animations (`STUDIO_FRAMEANIM`) and procedural bone types other than
  quaternion-interpolation and jiggle bones are not exported.
- IK rules stored in external `.ani` animation blocks are not read (noted in the QC).
