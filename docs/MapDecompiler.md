# Map Decompiler

A page of the **Compilers & Decompilers** tab, next to the MDL Compiler and MDL Decompiler.
It turns a compiled Source engine map (`.bsp`) back into a Hammer map (`.vmf`), then proves how
close the VMF is: it checks the VMF against the BSP, compiles it again with `vbsp.exe` and
compares the new BSP with the original. What it finds that it knows how to repair is fixed
automatically, or listed for you to approve, the same way as in the
[MDL Decompiler](CompilerDecompiler.md#mdl-decompiler).

## Using it

| Field | What it does |
|---|---|
| **Source** | a BSP file, every BSP in a folder, or a map of the mounted game (`maps/*.bsp`, with a filter) |
| **Reference VMF** | optional: a VMF of the same map (see [What a BSP cannot hold](#what-a-bsp-cannot-hold)). *Otherwise look for `<map>.vmf`…* finds one next to the BSP, in `..\mapsrc`, `<game>\mapsrc` or `sdk_content\mapsrc`, packed into the BSP itself, and then in the **VMF search folders** |
| **VMF search folders** | the folders where you keep your maps' VMFs (**Add VMF search folder…**). Each one is searched with every folder under it (except hidden ones like `.git`) for a file named exactly `<map>.vmf`, so `maps\<category>\<map>.vmf` layouts work and a batch of BSPs gets each map's own VMF. When several have that name, the newest is used and the log lists them all. Saved in the session as soon as you add or remove one |
| **Output folder** | where `<map>_d.vmf` is written (`_d` so it never overwrites the map's own VMF). A map of the mounted game goes to the session's `decompiled_maps` folder by default |
| **Write** | static props (`prop_static`), overlays (`info_overlay`), cubemaps (`env_cubemap`), displacements, and *Embedded files*: the BSP's pakfile written next to the VMF |
| **func_detail** | how detail brushes are grouped into entities when no reference VMF has them: *Best guess (side ids, touching brushes)*, *One per brush*, *All in one entity* |
| **VMF options** | *Visgroups by category*, *Restore cubemap-patched materials*, *Keep Hammer ids*, *Whole-unit plane points when exact* |
| **Accuracy** | *Verify by compiling the VMF with vbsp…*, *Automatically fix differences*, *Ask before making fixes* |
| **vbsp.exe** | *Automatic* picks the best build on this computer for each map's BSP version (Source SDK Base 2013 for v20, the game's own for L4D2 / Portal 2 / CS:GO v21…); or pick one, or **Browse…**. The choice is saved in the session |

The options are saved per session (`map_decompiler.txt` in the session folder) when you press
**Decompile**. The log (left) shows each step; the **Accuracy report** (right) has one line per
check, green when it matches and red when it differs, with the reason.

## How the VMF is rebuilt

| BSP data | Becomes |
|---|---|
| Brushes (planes) | solids. Each side's three plane points are chosen so that vbsp, with its own single-precision arithmetic and plane snapping, gets **the very same plane** back; that is checked for every side before the file is written. Bevel planes vbsp added for collision are left out |
| World brushes vbsp merged in | split back into `func_detail`, `func_ladder`, `func_areaportal`, occluders and visclusters by their contents. A ladder brush is a `func_ladder` only where vbsp left an `info_ladder` (it writes one for every `func_ladder`); other ladder brushes got it from their material's `%compileLadder` (fences…) and stay world brushes |
| Occluder brushes (kept outside every model) | back into their `func_occluder` by the polygons on their sides, also when another occluder's brush cut a polygon smaller |
| Brush entities with an origin | brushes moved back by the origin (in vbsp's own single precision) |
| Faces' texture info | material, texture axes, shift, scale and lightmap scale of each side (axes of any length, as Hammer saved them) |
| Cubemap-patched materials (`maps/<map>/…_x_y_z`, `_wvt_patch`) | the material the mapper used, read from the patch files in the BSP |
| Displacements | a brush per displaced face with every vertex, offset, alpha, triangle tag and flag |
| Static props, overlays, cubemaps | `prop_static`, `info_overlay` (on the sides they were placed on), `env_cubemap` (with the sides vbsp gave them) |
| Entity lump | every entity with its keys and outputs; `info_ladder` back to `func_ladder`, light styles vbsp gave named lights removed |
| Hammer ids | the `hammerid` of every entity and the side ids faces keep (overlays and cubemaps point at sides by id) |

## What a BSP cannot hold

vbsp throws away everything that only Hammer uses. This was checked against the source of vbsp
and against maps whose VMF is known:

| Lost when compiling | Without a VMF | With a reference VMF |
|---|---|---|
| Visgroups, Hammer groups, cameras, cordons, hidden state, editor colours | visgroups made up by category (world, detail, displacements, tools, props, lights…) | taken from the VMF for every brush and entity it still has; new or changed objects go in a visgroup *Not in the reference VMF* |
| Which brushes were one `func_detail` entity (vbsp merges them all into the world) | **best guess**: Hammer numbers a brush's sides one after another and copies brush after brush, so detail brushes whose side ids run on, or that touch, are grouped. On maps with a known VMF this makes about half the mistakes of grouping by contact alone | exactly as in the VMF |
| Material of a side that makes no face (inside another brush, nodraw…): vbsp keeps only its surface type | a material with the same surface type | the VMF's material and alignment |
| The rest of a brush under a displacement | a box behind the displaced face | the whole brush from the VMF |
| Side ids above 65535 (stored in 16 bits) | the 16-bit id | the full id |

Nothing in a BSP records any of these, so without a VMF of the map no decompiler can restore
them exactly. With one, everything that comes from the BSP (planes, visible materials, entity
keys, props…) stays as the BSP has it; only what the BSP lost is taken from the VMF. A VMF
saved before the last compile still helps: anything it no longer matches keeps the decompiler's
own result, and the report says how many.

Where a VMF of the map can come from:

- the mapper's own: add the folder you keep them in as a **VMF search folder**;
- Hammer's `.vmx` file next to the VMF (the previous save: copy it to a `.vmf` name) or
  Hammer's autosaves;
- the BSP itself, if the VMF was packed into it, for example with
  `bspzip -addfile <map>.bsp maps/<map>.vmf <full path to the map's VMF> <new map>.bsp`
  (anyone with the BSP then has the VMF too).

Valve's maps ship without theirs (Left 4 Dead 2's `sdk_content\mapsrc` holds only instances and
style guides; Team Fortress 2 and Source SDK Base 2013 have none), so for those the best guess
is all there is.

## Accuracy report

1. **Self-check** (always): the VMF is read back and compared with the BSP: every side's plane
   as vbsp will compute it, brush and side counts, func_detail, areaportals, occluders and
   visclusters, every entity, static props, overlays, displacements, cubemaps, Hammer ids
   (unique, and the ones the map was saved with), and whether every material and prop model is
   in the map's pakfile or the mounted game.
2. **Compile comparison** (*Verify by compiling*; needs a mounted game and a vbsp.exe): the VMF
   is compiled with `vbsp` (no vvis / vrad) in a throw-away folder whose gameinfo.txt mounts the
   map's embedded files and everything the game mounts, then compared with the original: BSP
   version, every brush's planes and contents, every side's material, axes, shift, scale,
   lightmap scale and surface flags, brush models, entities (key by key), static props,
   overlays, displacements, cubemaps, materials, areaportals and faces.

Differences that come from the computer, not from the VMF, are explained in the report line
instead of failing it: the game's copies of materials changed since the map was compiled (other
surface flags, a window that is now translucent, a fence that no longer has `%compileLadder`),
a prop model that changed and now falls outside the map (vbsp drops it and says so), a static
prop lump older than version 10 (it has no lightmap flag or size; today's vbsp builds write
version 10 and fill them in), and triangle tags, face splits and shared texture info of
invisible sides that each vbsp build works out itself. When vbsp says the sky's textures "weren't
compiled with the same size texture and/or same flags", the log explains it: vbsp could not
build the map's default cubemap from the game's copies of the sky, which the VMF has nothing to
do with.

## Fixing differences

| Found | Fix |
|---|---|
| Static props, overlays, cubemaps or displacements were left out (option off) | decompile again writing them |
| Sides still use cubemap-patched materials | decompile again with *Restore cubemap-patched materials* |
| Hammer ids were not kept | decompile again with *Keep Hammer ids* |
| Plane points could not be written exactly | decompile again without rounding plane points |
| A VMF of the map is found and was not used | decompile again with it as the reference |
| The reference VMF could not be used | decompile again without it |
| func_detail grouped one per brush / all in one, no VMF of the map | decompile again with the best-guess grouping |
| vbsp wrote another BSP version, or could not compile the VMF | every other vbsp.exe on this computer is tried until one compiles the VMF to the original's version; it is used for the verification (and saved in the session when you had picked one) |

*Automatically fix differences* applies them, compiles and compares again (a few rounds) before
the final report. With *Ask before making fixes* they wait under **Suggested fixes** (with a
green count): **Approve** decompiles again with the fix and verifies again, **Deny** drops it
for that map.

## Results

| Map | Game / vbsp | Result |
|---|---|---|
| `c1m1_hotel` | Left 4 Dead 2 (BSP v21), L4D2's vbsp | every check passes |
| `ctf_2fort` | Team Fortress 2, TF2's x64 vbsp | every check passes |
| `arena_lumberyard` | Team Fortress 2 (2009 compile, version 6 static props), TF2's x64 vbsp or Source SDK Base 2013's | every check passes. With Source SDK Base 2013 mounted, its (Half-Life 2) copy of `metal/metalfence004a` has no `%compileLadder`, so 5 fence brushes compile without ladder contents there (reported) |
| `koth_ravenholm` | Source SDK Base 2013 | every check passes; with its VMF as the reference: 763 of 763 solids and 177 `func_detail` entities exactly as in the VMF |
| `dm_steamlab` | Source SDK Base 2013 | with its VMF as the reference: 2400 of 2403 solids, 265 `func_detail` entities, 315 groups and 5 visgroups back; every compile check passes. Two brick materials the map uses are in none of the mounted games (reported) |
| `tutorial_standards_fc`, `fc_hl2_04_hazard_01` | Source SDK Base 2013 | every check passes |

What cannot be made identical, and why:

- **Brush entities placed by a `func_instance`**: vbsp moved their planes in double precision
  when it collapsed the instance, which a plain entity's origin never gets. Their sides are
  written exactly for that case and come within 0.0003 units otherwise (the report counts them).
- **The game changed after the map was compiled**, or another game is mounted: other surface
  flags or contents from a material, a prop model that grew outside the map. The VMF is right;
  vbsp reads the mounted game's copies.
- **Content that is not installed**: a material or model in neither the map's pakfile nor the
  mounted game is reported by name.

## Command line

`--session <name> --decompile-map <file.bsp | maps/<name>.bsp> [--map-out <folder>]
[--map-ref <file.vmf>] [--map-vmf-dir <folder>]... [--autofix] [--ask-fixes] [--approve-fixes]
[--screenshot <png>]` decompiles a BSP on disk or a map of the mounted game, optionally approves
every suggested fix, and with `--screenshot` saves the window once everything is done, then
closes. `--map-vmf-dir` can be given more than once; its folders are searched on top of the
session's saved VMF search folders, for that run only.
`--tab mapdecompiler` (with `--screenshot`) just opens the page.

## Tests

```powershell
cargo test --release --test map_decompile -- --ignored --nocapture
```

`round_trip` needs `GS_BSP` (a .bsp), `GS_VBSP` (vbsp.exe) and `GS_GAMEINFO`, and takes
`GS_REF` (a reference VMF) and `GS_OUT` (output folder; the recompiled BSP and vbsp's log stay in
its `_gs_mapverify` folder). `detail_truth` (`GS_BSP` + the map's `GS_VMF`) measures the
func_detail grouping against the real entities. For digging into a difference: `entity_list`,
`model_brush_list` (`GS_MODELS=12,13`: the brushes around those models, and every occluder
polygon), `prop_list` (static prop lump version and flags), `pak_list` (`GS_PAK_FILTER`),
`game_file` (`GS_GAMEINFO` + `GS_FILE`: a file of the mounted game, e.g. a VMT), `brush_near`,
`point_probe` and `model_bounds`.
