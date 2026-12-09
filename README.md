> [!WARNING]
> This program was and is being assisted with AI, but is created specifically for me.
> You are free to use this and to modify its code without asking for permission.

# Golden Stunstick

<img src="assets/Stunstick_Icon.png" width="96" align="right" alt="Golden Stunstick icon">

A Source engine modding workbench in a single Windows EXE:

- **Animator** – one tab with two pages:
  - **Animation Editor** – frame-by-frame / pose-by-pose animation of any QC's skeleton, with
    Move/Rotate gizmos, a free-fly camera, an automatic "easy rig" (IK for arms and legs),
    keyframe easing, smoothing and crossfades, SMD animation import, saved to your session and
    exported as **SMD** or **DMX** (both verified to compile with studiomdl).
  - **Animation Retargeter** – plays an animation of one model on another (a Half-Life 2
    citizen's idle on TF2's scout), straight from the mounted game, before and after side by
    side, with an automatic bone map you can change bone by bone and pose corrections (tilt,
    lean, turn or move any bone); exported as **SMD** / **DMX** (verified to compile with
    studiomdl) or sent to the Animation Editor.
- **Model Viewer** – an HLMV-style viewer for every model in the game your session mounts,
  with filters by name / folder / VPK, sequences, blends and pose parameters, animation event
  sounds (footsteps etc.), bodygroups, skins, LODs, TF2 paints,
  flexes, bones, attachments, hitboxes, physics, bonemerge and a material/VPK report.
- **Compilers & Decompilers** – one tab with three pages:
  - **MDL Compiler** – a Crowbar-style front end for `studiomdl.exe` with QC pre-checks,
    short error summaries, suggested fixes and `compileerror_<date>.txt` logs.
  - **MDL Decompiler** – a model decompiler that **verifies its own output** by recompiling it
    and comparing the result with the original model.
  - **Map Decompiler** – BSP → Hammer VMF, in the spirit of BSPSource, with every brush side
    written so vbsp gets the exact plane back, and the same **Accuracy Report** and automatic /
    approved fixes: the VMF is compiled again with vbsp and compared with the original BSP. Given
    a VMF of the map, it also brings back what a BSP cannot hold: func_detail entities, visgroups
    and groups.

Everything the program needs is built into `GoldenStunstick.exe` (icon, fonts, shaders, the C runtime).
The only thing created at runtime is the `goldenstunstick_files` folder next to the EXE.

---

## Building the EXE

### Requirements

- Windows 10/11 x64
- Rust **1.100.0** or newer (`rustc 1.100.0 (0ef1bc386 2026-11-09)` was used)
  - Install with [rustup](https://rustup.rs/) and the MSVC toolchain (`stable-x86_64-pc-windows-msvc`).
  - The MSVC toolchain needs the *Visual Studio Build Tools* ("Desktop development with C++" workload).
- An internet connection the first time (Cargo downloads the dependencies).

### Build

```powershell
rustup toolchain install 1.100.0
```

```powershell
cargo build --release
```

The finished program is:

```
target\release\GoldenStunstick.exe
```

Copy that one file anywhere you like and run it. On first start it creates
`goldenstunstick_files\` next to itself.

What makes it a single self-contained EXE:

| Piece | How |
|---|---|
| Window / taskbar icon | `assets/Stunstick_Icon.png` is compiled in with `include_bytes!` |
| File icon in Explorer | `build.rs` turns the PNG into a multi-size `.ico` and embeds it with `winresource` |
| C runtime | `.cargo/config.toml` links it statically (`+crt-static`), no VC++ redistributable needed |
| Console window | hidden in release builds (`windows_subsystem = "windows"`) |
| Fonts, shaders | built into the binary (egui default fonts, GLSL strings in `src/render.rs`) |

### Tests

```powershell
cargo test
```

Unit tests cover the file formats, the animation document, easing, IK and exporters. Some
integration tests use a real Team Fortress 2 install (default Steam path, or set `GS_TF2_DIR`)
and are skipped automatically when it isn't there. The slow ones that run studiomdl are opt-in:

```powershell
cargo test --test roundtrip -- --ignored --nocapture
```

```powershell
cargo test --test animator_export -- --ignored --nocapture
```

`roundtrip` decompiles real TF2 models, recompiles them with TF2's studiomdl and compares
everything (see [docs/CompilerDecompiler.md](docs/CompilerDecompiler.md)). Pick models with
`$env:GS_RT_MODELS = "models/player/heavy_animations.mdl"`.

```powershell
cargo test --release --test map_decompile round_trip -- --ignored --nocapture
```

decompiles the map in `GS_BSP`, compiles it with `GS_VBSP` for the game in `GS_GAMEINFO` and
compares (see [docs/MapDecompiler.md](docs/MapDecompiler.md#tests)).

---

## Using it

1. **Files ▸ New Session** – give the session a name, pick the game's `gameinfo.txt` and,
   optionally, `studiomdl.exe`. The tabs stay hidden until a session is open.
2. **Files ▸ Open Session** – lists every folder in `goldenstunstick_files\sessions\`.
3. Pick a tab: **Animator** (pages **Animation Editor** and **Animation Retargeter**), **Model
   Viewer** or **Compilers & Decompilers** (pages **MDL Compiler**, **MDL Decompiler** and **Map
   Decompiler**).
4. **Settings ▸ Theme** – border / background / panel / text / accent colours, background image,
   background blur, opacity, rounding and UI scale.

**Is studiomdl.exe needed?** Only for compiling (and for the decompiler's optional
recompile-and-compare verification). Viewing, animating and decompiling work without it.
It usually lives in `<game>\bin\studiomdl.exe` or `<game>\bin\x64\studiomdl.exe`;
New Session fills it in automatically when it can find it.

### Command line (optional)

| Option | Effect |
|---|---|
| `--session <name>` | open a session from `goldenstunstick_files\sessions` |
| `--tab animator\|retargeter\|viewer\|compiler\|mdldecompiler\|mapdecompiler` | select a tab (the first two: pages of the Animator; the last three: pages of Compilers & Decompilers) |
| `--retarget-source <mdl> --retarget-target <mdl>` | retarget an animation, with `--retarget-seq`, `--retarget-match`, `--retarget-correct`, `--retarget-export`, `--retarget-send` (see [Animation Retargeter](docs/AnimationRetargeter.md#command-line)) |
| `--decompile <models/...mdl>` | decompile a model (see [MDL Decompiler](docs/CompilerDecompiler.md#command-line)) |
| `--decompile-map <file.bsp \| maps/name.bsp>` | decompile a map, with `--map-out`, `--map-ref`, `--map-vmf-dir`, `--autofix`, `--ask-fixes`, `--approve-fixes`, `--screenshot` (see [Map Decompiler](docs/MapDecompiler.md#command-line)) |
| `--model <models/...mdl>` | open a model from the mounted game in the Model Viewer |
| `--seq <name>` | sequence to play for `--model` |
| `--qc <file.qc>` | open a QC in the Animation Editor (`--easy-rig` also builds the IK rig) |
| `--bone <name>` / `--tool move\|rotate` | with `--qc`: select a bone / pick the posing tool |
| `--viewer-page <name>` | Model Viewer panel: `render`, `sequence`, `body`, `flexes`, `bones`, `attachments`, `hitboxes`, `physics`, `bonemerge`, `materials`, `info` |
| `--no-sound` | start the Model Viewer with event sounds off |
| `--open-session-list` | show the Open Session list on start |
| `--window-shot <png>` | save the whole window (any tab, e.g. the Animator with its key track) once the game is mounted and everything has loaded, then close |

---

## Files on disk

```
GoldenStunstick.exe
goldenstunstick_files\
├─ settings.txt                      theme settings
└─ sessions\
   └─ <session name>\
      ├─ session_settings.txt        gameinfo = ... / studiomdl = ... / vbsp = ...
      ├─ map_decompiler.txt          Map Decompiler options
      ├─ animations\                 Animation Editor saves (<qc>_animation_N.txt)
      ├─ retargeted\                 Animation Retargeter exports (<target>_<sequence>.smd)
      ├─ logs\                       compileerror_MMDDYYYY.txt
      ├─ decompiled\                 default output for "decompile from game"
      ├─ decompiled_maps\            default output for maps of the mounted game
      └─ screenshots\                Model Viewer screenshots
```

`goldenstunstick_files` is created once at startup and re-created automatically if it is deleted
while the program runs (it is checked every few seconds and before every write).

---

## Documentation

- [Sessions, settings & files](docs/Sessions.md)
- Animator: [Animation Editor](docs/Animator.md),
  [Animation Retargeter](docs/AnimationRetargeter.md)
- [Model Viewer](docs/ModelViewer.md)
- Compilers & Decompilers: [MDL Compiler & MDL Decompiler](docs/CompilerDecompiler.md),
  [Map Decompiler](docs/MapDecompiler.md)
- [File formats & internals](docs/Internals.md)

## Project layout

```
src/
  main.rs            window setup, embedded icon, command line
  app/               main window, sessions, theme, goldenstunstick_files
  tabs/              the Animator pages: animator.rs (Animation Editor), retargeter.rs;
                     model_viewer.rs; and the Compilers & Decompilers pages:
                     compiler.rs (MDL Compiler + MDL Decompiler), map_decompiler.rs
  formats/           vpk, keyvalues, vtf, mdl (+vvd/vtx + animation decoder), phy, smd, qc,
                     bsp (+pakfile zip), vmf
  gamefs.rs          gameinfo.txt search paths (first match wins)
  mapdecompile.rs    BSP -> VMF
  mapgeom.rs         plane points vbsp reads back exactly, windings
  mapref.rs          carrying a reference VMF's editor data over
  mapverify.rs       map self-check, vbsp recompile and comparison
  mapfixes.rs        map accuracy fixes
  scene.rs           loaded model: posing, blending, flexes, skinning, materials
  render.rs          OpenGL renderer + orbit camera
  decompile.rs       MDL -> QC/SMD/VTA/VRD
  verify.rs          decompile self-check and recompile comparison
  compile.rs         studiomdl runner, error analysis, error logs
  anim.rs            Animator rig, animation document, IK, TXT/SMD/DMX, SMD import
  retarget.rs        Animation Retargeter: bone roles, auto map, retargeting, SMD/DMX export
  sound.rs           soundscripts, WAV/MP3 decoding, animation event sounds, playback
build.rs             PNG -> ICO, embeds the EXE icon
tests/               integration tests against a real TF2 install
```

## License

CC0 1.0 Universal – see [LICENSE](LICENSE).
