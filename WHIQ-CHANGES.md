# WHIQ changes: CADCraft as the platform's DWG/DXF engine

Branch `whiq` of the CADCraft fork. CADCraft becomes the White Hat IQ platform's reader, Preview
renderer, exporter and editor for DWG and DXF: `cadcraft-cli mcp` runs a headless MCP server over
stdio in the shape the platform's craft engines share (the forks' `CONTRACT-PARITY.md`: document
handles, jobs, `busy`, `cancel`, `server_status`, recovered files, `--automation-*-root`
confinement, OLD_ copies, `_meta["whiq/files"]`). `--connect HOST:PORT` still bridges to a running
app with the upstream tools.

The owner was away when this was built; every choice below was made by a score table and is
recorded here for review.

## What changed

| Where | What |
|---|---|
| `crates/mcp/src/whiq/` | The engine: `runtime.rs` (stdio loop, worker thread, jobs, busy, cancel, server_status, eviction, checkpoints, recovered files, signals, progress notifications), `contract.rs` (error codes, forgiving names and arguments, trimming with `continue_from`; the forks' shared shape), `files.rs` (roots, atomic writes, OLD_ copies), `docs.rs` (document handles), `read.rs` (read and search), `preview.rs` (Preview renderer), `tools.rs` (tool definitions and the domain tools) |
| `apps/cadcraft-cli` | `mcp` takes the contract flags (below); headless `mcp` serves the engine |
| `crates/io` | `read_limited`: a read with the DWG bridge's limits chosen by the caller (the engine sizes them from its memory budget) |
| `crates/engine` | `ReadFile::from_drawing`: hand a drawing the host read itself to `finish_open` |
| `crates/dxf` | Binary DXF of R12 and earlier (1-byte group codes) reads; it failed with "no sections found" |
| `crates/dxf`, `crates/io`, `crates/doc`, `crates/dwg` | C2 and C3 of the engines corpus (below): MTEXT contents cut only between caret pairs, MTEXT contents the DWG bridge's DXF cannot carry put back by handle; the reader borrows sections and records and hands entities over without copying them |
| `.github/workflows/whiq-release.yml` | Builds `cadcraft-cli` for Linux x86_64 (musl, static) and Windows x86_64 (static CRT) with craft-fonts at the shared pin, runs the contract tests and the smoke against the built binary, publishes `cadcraft-cli-<tag>-linux-x86_64.tar.gz`, `cadcraft-cli-<tag>-windows-x86_64.zip`, `SHA256SUMS`, `engines.lock` |
| `apps/cadcraft-cli/tests/mcp_contract.rs`, `whiq_smoke.py` | The contract suite (every tool, on drawings it builds; `CADCRAFT_CLI=path` runs it against another binary) and the platform's build smoke |

## Flags of `cadcraft-cli mcp` (the forks' names)

| Flag | Default |
|---|---|
| `--automation-read-root DIR`, `--automation-write-root DIR` | none (unconfined) |
| `--automation-no-old-copies` | off (OLD_ copies kept) |
| `--author NAME` | none (stamped as `$LASTSAVEDBY` on saves; a call's `caller` overrides) |
| `--busy-after-ms N` | 300 |
| `--job-after-ms N` | 15000 |
| `--open-job-mb N` | 20 |
| `--idle-evict-secs N`, `--max-memory-mb N` | off |
| `--max-result-bytes N` | 262144 |
| `--checkpoint-edits N`, `--checkpoint-secs N` | 20, 60 (0 turns either off) |

## Tools

Every tool also takes `caller`, `async` (a job at once), `continue_from` and `max_bytes`. Errors are
`isError: true` with `structuredContent.error = {code, reason, next_step, …}`, codes from the
forks' 18. Answers over `--max-result-bytes` are trimmed (`truncated`, `continue_from`, `total`).

| Tool | Arguments | Answer |
|---|---|---|
| `open_drawing` | `path` (read root) | `{document, name, path, format: dwg\|dxf, version, release, entities, layouts, layers, blocks, warnings}` |
| `new_drawing` | `metric?` | `{document, …}` |
| `read_drawing` | `document?` \| `path?`; `section`: summary \| takeoff \| text \| dimensions \| title_block \| entities \| layers \| blocks \| layouts \| xrefs; `space?` (all \| model \| paper \| layout \| list), `layer?`, `window?` [[x0,y0],[x1,y1]], `contains?`, `match?`, `type?`, `expand_blocks?` (true), `geometry?`, `anonymous?`, `limit?` (500), `continue_from?`, `format?` json \| markdown | summary: `{file {format, version, release, bytes}, units {insunits(_name), measurement, lunits(_name), luprec, aunits, dimscale, ltscale}, entities, counts {space: {type: n}}, texts, dimensions, layouts [{name, entities, extents, paper, viewports, active}], layers {count, off, frozen, names}, blocks, xrefs, title_blocks, styles, read_notes, skipped_records}`; lists: `{total, returned, offset, <section>: […], continue_from?}` — text `{handle, type, text, layer, space, at, height, rotation, style, tag?, block?, insert?}`; dimensions `{handle, kind, text, measurement, unit, overridden, layer, space, at, style, points}`; title_block `{candidates [{handle, block, space, layer, at, scale, rotation, score, likely, attributes {TAG: value}, block_texts}], sheet_texts}`; entities `{handle, type, dxf, layer, space, color, bounds, block?, in_block?, geometry?}`; layers `{name, on, frozen, locked, plot, color, linetype, lineweight, transparency, description, entities}`; blocks `{name, entities, base, references, attributes [{tag, prompt, default}], xref_path}`; layouts `{name, extents, entities, tab_order, page, viewports [{handle, center, width, height, view_center, view_height, scale, frozen_layers}], active}` |
| `search_drawing` | `query`, `match?`, `kinds?` (text, attribute, tag, dimension, block_reference, block, layer, layout), `space?`, `layer?`, `window?`, `limit?` | `{total, hits [{match, kind, text, tag?, handle, layer, space, at, block?, insert?}]}` |
| `render_preview` | `document?` \| `path?`; `space?` (model) \| `viewport?` (handle); `window?`; `tiles?` {cols, rows}; `tile?` [col, row]; `layers_off?`, `layers_on?`, `only_layers?`; `format?` svg \| png; `width?`, `height?`; `background?` light \| dark; `output?` (write files) | `{space, format, window, extents, total_tiles, returned, tiles [{tile, window, bytes, primitives \| width/height, svg? \| saved?}], primitives, layers [{name, on}], continue_from?}`; PNG tiles come as image blocks |
| `export` | `path` (its extension or `format`: dxf \| dwg \| pdf \| svg \| png), `document?` \| `source?`, `version?` (2000–2018), `binary?`, `space?` (model \| layout \| list \| all), `window?`, layer switches, `paper?`, `landscape?`, `scale?`, `fit?`, `lineweights?`, `width?`, `overwrite?` | `{document, format, saved [{path, bytes, format, space?, previous_renamed_to?}]}` |
| `edit` | `document?`, `space?`, `atomic?` (true), `ops` [ `{op: command, command, params}` \| `{op: cmdline, text}` \| `add {type, …}` \| `delete {handles}` \| `set_text {handle, text}` \| `set_attributes {handle \| block, values}` \| `set_properties {handles, …}` \| `layer {action: new\|set\|delete\|current\|rename, …}` \| `block {action: define\|insert\|delete\|rename, …}` \| `space {name}` \| `undo` ] | `{document, applied, failed, results [{index, op, ok, result \| error}], entities, dirty}`; atomic failure: error with `failed_at`, `rolled_back`, `results`; with `atomic: false` a failed op that had changed something is undone (`rolled_back` on its result) |
| `save_drawing` | `document?`, `path?` (default: its name in the write root), `version?`, `binary?`, `overwrite?` | `{document, …, saved [{path, bytes, format, previous_renamed_to?}], version}` |
| `close_drawing` | `document?`, `discard?` | `{closed, open_documents}`; unsaved changes refused (`invalid_request`) without `discard` |
| `list_commands` | `filter?`, `limit?` | `{commands [{id, label, aliases, params}]}` |
| `roundtrip_check` | `document?` \| `path?`, `format?` dxf \| dwg, `version?` | `{lossless, problems [{what, space?, type?, before, after}], bytes}` |
| `server_status`, `job_status`, `list_jobs`, `cancel`, `evict` | the forks' shapes | the forks' shapes; `server_status` adds `formats` |

## Decisions (score tables; owner to review)

Scores are 1–5, higher is better; weights in brackets.

1. **Where the engine lives.** (a) a `whiq` module in `cadcraft-mcp`, headless `mcp` serves it;
   (b) a new crate; (c) extend the upstream tools in place.
   Contract fit [3]: a 5, b 5, c 2 · upstream merge friction [2]: a 4, b 5, c 2 · effort [1]: a 5, b 3, c 3 → **a 28**, b 28, c 13. Tie broken by fewer moving parts: (a). `--connect` keeps the upstream server.
2. **DWG → DXF route.** (a) through CADCraft's model (the route Save As takes; edits included);
   (b) the DWG bridge's own DXF bytes when unedited. One route, always consistent with what read
   and preview show [3]: a 5, b 2 · fidelity of unmodelled objects [2]: a 4 (kept raw), b 5 ·
   no second path [2]: a 5, b 1 → **a 33**, b 18.
3. **Recovered files.** Always DXF (`<name>.recovered-<stamp>.dxf`), CADCraft's lossless native
   format, whatever the source. Writing DWG in a signal handler goes through the third-party
   writer [reliability 3]: dxf 5, dwg 3 · same extension as the source [1]: dxf 2, dwg 5 → **dxf 17**, dwg 14.
4. **Preview output.** (a) SVG tiles in the answer, paged with `continue_from`, never cut inside
   a tile; `output` writes files on request; (b) always files in the write root (the supervisor
   would mirror every preview into the chat's outputs). No clutter in outputs [3]: a 5, b 1 ·
   big drawings [2]: a 4, b 5 · no caps [2]: a 5, b 5 → **a 33**, b 23.
5. **Size limits.** No cap on the file; the DXF rendition of a DWG is bounded by the largest of
   the old 1 GB, 16× the file and half of `--max-memory-mb` (the bridge allocates from sizes a
   damaged file declares; a runaway conversion must stop). The old fixed 512 MB DWG cap is gone in
   the engine (the app keeps it).
6. **Edit shape.** One `edit` tool with a list of operations (any command, plus shorthands), all
   or nothing by default, against one tool per operation [calls per change 3]: list 5, per-op 1 ·
   schema clarity [2]: list 3, per-op 5 · coverage of every command [2]: list 5, per-op 2 → **list 31**, per-op 17.
7. **Texts inside blocks.** Read by default (`expand_blocks: true`), with the block path and the
   reference's transform: construction drawings keep tags, notes and title blocks in blocks.
8. **Release workflow.** A separate `whiq-release.yml` (as the other forks), not
   `craft-common-actions`: the upstream rule (CI only through shared workflows) is for upstream;
   the fork's release must not change upstream CI. Upstream `release.yml` is untouched.

## Coverage (2026-10-30)

Corpus (scratch only, never committed): ACadSharp `samples/` (MIT: R12–2018 DWG and DXF, ASCII and
binary, dynamic blocks, AEC objects), ezdxf `examples_dxf/` and `integration_tests/data/` (MIT),
and 13 Autodesk AutoCAD sample drawings (architectural, civil, blocks and tables, plot styles,
visualization; downloaded for testing, not redistributed): **144 files**, plus a generated
1,500,000-entity floor plate (94 MB DXF, 30.6 MB DWG) for memory and liveness. Every file went
through every tool (`open_drawing`, `read_drawing` × 9 sections, `search_drawing`,
`render_preview` model, layouts and 4×4 tiles, PNG, `export` PDF/SVG/DXF/DWG, `roundtrip_check`).

### Versions

| Version | DWG read | DXF read (ASCII / binary) | Corpus files (all steps passed) | Write |
|---|---|---|---|---|
| R12 and earlier (AC1009, AC1006, AC1003) | no (pre-R13 DWG is another format; not supported by the bridge) | yes / yes (binary R12 fixed in this branch) | 9 DXF + 2 binary (all) | — |
| R13 (AC1012) | claimed by the bridge, **untested** (no sample) | yes / yes | 2 + 1 (all) | — |
| R14 (AC1014) | yes | yes / yes | 1 DWG, 1 + 1 DXF (all) | — |
| 2000 (AC1015) | yes | yes / yes | 1 DWG, 5 + 2 DXF (all) | DWG, DXF |
| 2004 (AC1018) | yes | yes / yes | 1 DWG, 2 + 1 DXF (2 DXF fail DWG *export* only: the bridge's writer has no DATATABLE cell type 6) | DWG, DXF |
| 2007 (AC1021) | yes | yes / yes | 8 DWG, 7 + 1 DXF (all) | DWG, DXF |
| 2010 (AC1024) | yes | yes / yes | 7 DWG, 2 + 1 DXF (all) | DWG, DXF |
| 2013 (AC1027) | yes | yes / yes | 1 DWG, 36 + 1 DXF (all) | DWG, DXF |
| 2018 (AC1032) | yes | yes / yes | 16 DWG, 34 + 1 DXF (all) | DWG, DXF |

### Entities and drawing structure

| What | Read (text/values/attributes) | Preview / PDF / SVG | Edit | Corpus count |
|---|---|---|---|---|
| Lines, polylines (2D/3D), arcs, circles, ellipses, splines, points, rays, xlines | yes (type, layer, bounds, geometry) | yes | create, change, delete | 5,317 lines, 922 polylines, 2,329 circles… |
| TEXT, MTEXT (formatting removed), multileader text, table cells | yes: text, layer, space, position, height, rotation, style | yes (TrueType and CADCraft's stroke font; Arabic shaped right to left) | create, set_text, properties | 2,457 TEXT, 476 MTEXT, 338 MLEADER, 47 TABLE |
| Dimensions (linear, aligned, angular, radius, diameter, ordinate, arc length) | yes: shown text (overrides, dual units), measured value, kind, points | yes | create (dimlinear …), override text | 325 |
| Hatches, solids, wipeouts, 3D faces, images, MLINE, tolerances | listed with layer/bounds | yes (images as frames when the file is not staged) | via commands | 221 hatches, 36,142 solids… |
| Blocks and block references, attributes, attribute definitions | yes: every attribute (tag, value), texts inside blocks with the block path and the reference's transform | yes | define, insert (with attribute values), set_attributes (one reference or every reference of a block), rename, delete (references too) | 931 references |
| Title blocks | ranked candidates with all attributes and fixed texts, plus texts drawn on each sheet | yes | set_attributes | found on 29 files (e.g. `title`, 13 attributes, on "SECTIONS AND DETAILS") |
| Layers | yes: on/frozen/locked/plot, colour, linetype, lineweight, entity count | layers_on / layers_off / only_layers; `<g data-layer>` in the SVG | new, set, delete, current, rename | up to 49 per file |
| Layouts / paper space, viewports | yes: paper, viewports with scale and frozen layers | each layout; a viewport's model view | layout commands (new, rename, delete, set) | 237 viewports |
| Xrefs | yes: name, path, overlay, load status; texts read through them | yes when loaded | xattach (paths confined to the roots) | none in the corpus; contract test |
| 3D solids, surfaces, AEC objects (proxies) | counted as Proxy, kept and written back raw | **not drawn** | no | 270 proxies |

### Capability → tool → test

Tests: `apps/cadcraft-cli/tests/mcp_contract.rs` (C:) and the corpus run (K: every file).

| Capability | Tool | Test |
|---|---|---|
| Open DWG / DXF (all versions above) | `open_drawing` | K; C: `save_as_dwg_and_dxf_versions_and_open_them_back` |
| Summary: units, version, extents, layouts, layers, blocks, counts, title blocks | `read_drawing` summary | C: `read_summary_text_dimensions_title_block_and_sections`; K |
| All texts with layer / space / position (inside blocks too) | `read_drawing` text | C: same; K (4,702 texts) |
| Dimension values | `read_drawing` dimensions | C: same; K (325) |
| Title-block attributes | `read_drawing` title_block | C: same; K |
| Entities, layers, blocks, layouts, xrefs | `read_drawing` sections | C: same, `xrefs_attach_list_and_read_through`; K |
| Windowed output (limit / continue_from; markdown) | every list | C: `read_summary…` (paging covers every text once) |
| Search text, attribute values and tags, dimensions, block / layer / layout names | `search_drawing` | C: `search_finds_texts_attributes_dimensions_layers_and_blocks`; K |
| Picture for a visual check | `render_preview` format png | C: `preview_and_export`; K |
| Preview SVG: model, layout, viewport, window, tiles, layers on/off | `render_preview` | C: `preview_and_export`; K (model, 3 layouts, 4×4 tiles each file) |
| Create entities, layers, blocks (batched) | `edit` | C: `edit_and_delete_in_batches_all_or_nothing` (200 ops in one call), `read_summary…` (builds the sheet) |
| Change texts, attributes, properties | `edit` set_text / set_attributes / set_properties | C: `edit_and_delete…` |
| Delete entities, layers, blocks | `edit` delete / layer delete / block delete | C: `edit_and_delete…` |
| All or nothing; cancel rolls back | `edit` atomic, `cancel` | C: `edit_and_delete…`, `jobs_busy_cancel_and_evict` |
| Save DWG 2000–2018, DXF 2000–2018 | `save_drawing` | C: `save_as_dwg_and_dxf_versions…` (2018, 2013, 2000 DWG; 2018, 2007 DXF) |
| Export DWG→DXF, →PDF (all layouts), →SVG, PNG | `export` | C: `preview_and_export`; K (PDF, SVG, DXF all 144; DWG 142/144) |
| What a save loses | `roundtrip_check` | C: `save_as…` (lossless); K (137 lossless; 7 report R2000/2004 multileaders becoming leader + mtext, which those versions require) |
| Roots, OLD_ copies, errors with next_step | all | C: `roots_errors_old_copies_and_handles`, `no_old_copies_flag_replaces_files` |
| Jobs, busy, progress, cancel, evict, recovered files | contract tools | C: `jobs_busy_cancel_and_evict`, `hang_up_with_unsaved_work_leaves_a_recovered_file` |
| Build smoke (Arabic line → DWG, DXF, PDF; read back) | all | `apps/cadcraft-cli/tests/whiq_smoke.py` (release workflow) |

### Size and memory (release musl binary, Linux; generated floor plate; a loaded shared box)

| Step | 94 MB DXF, 1.5 M entities | 30.6 MB DWG, same drawing |
|---|---|---|
| open | 13 s; 1.33 GB resident after, 3.6 GB peak | 39 s; 1.39 GB after, **5.35 GB peak** (inside the DWG bridge) |
| summary / text page / search | 0.7–1.1 s / 1.0 s / 0.3–0.5 s | 1.1 s / — / 0.5 s |
| preview of a window or one tile | 2.2 s (only the objects in it are built) | 2.2 s |
| PNG of the whole extents (dev build) | 29 s, 2.5 GB peak | — |
| export / save DWG | 34 s, 2.9 GB peak | save 48 s, 2.9 GB peak |
| export PDF (dev build) | 35 s, 4.3 GB peak | — |
| close | memory back to the OS (185 MB) | |

Everyday drawings are small by comparison: the largest real sample (36,437 entities, 1.7 MB DWG)
peaks at 228 MB through every tool (release binary; the corpus run gave the same results as the
dev build, file for file).

## Known gaps

- Pre-R13 DWG (R12 and earlier) does not open; R13 DWG is untested.
- 3D solids, surfaces and AEC objects are kept and written back but not drawn or measured.
- Arabic (and other shaped right-to-left text) is drawn into PDFs as filled outlines: it prints, but
  no font is embedded for it and it is not selectable. Latin text in a TrueType style is real PDF
  text. The platform's craft smoke (Arabic face embedded in the PDF) does not apply as is;
  `whiq_smoke.py` checks the face is used for the glyphs instead.
- DWG export of a file holding DATATABLE objects with cell type 6 fails in the DWG writer (2 of 144).
- Xrefs and raster images load from the drawing's folder: the platform stages only the files a
  call names, so an xref the user did not upload shows as not found.
- In the SVG, `data-layer` is the layer of the top-level object (a block reference's layer for its
  contents); server-side `layers_off` / `only_layers` are exact for nested objects.
- A PDF holds at most 256 sheets (CADCraft's plotter limit).
- Memory: about 1 KB per entity resident and 2.5–3.5 KB per entity at the peak of opening a DWG
  (the third-party DWG decoder holds its own model while CADCraft's is built).

## Wiring it into the platform (for the owner; the platform repository was not touched)

- `engines.lock`: an entry like the craft forks', `kind: "craft"`, `repo: "AshrafMMahdy/cadcraft-whiq"`,
  `bin` `cadcraft-cli` / `cadcraft-cli.exe`, assets `cadcraft-cli-{tag}-linux-x86_64.tar.gz` and
  `cadcraft-cli-{tag}-windows-x86_64.zip` (pin with `scripts/engines-pin.mjs cadcraft@whiq-v0.1.0`
  once `cadcraft` is in its `DEFAULTS` and in `ENGINE_NAMES`).
- The supervisor's flags work as for the forks: `mcp --automation-read-root … --automation-write-root …
  --author … --busy-after-ms 300 [--automation-no-old-copies]`; `server_status.limits.old_copies`
  says which; tools carry `_meta["whiq/files"]` (`open_drawing.path`, `read_drawing.path`,
  `search_drawing.path`, `render_preview.path`, `roundtrip_check.path`, `export.source`).
- Build smoke (`engines-fetch.mjs renderPlan`, extension `dwg`): `new_drawing {}` → `edit {ops:
  [{op: "command", command: "style", params: {name: "ARABIC", font: <fonts.arabic>}}, {op: "command",
  command: "style.current", params: {name: "ARABIC"}}, {op: "add", type: "text", at: [0, 0], text:
  SMOKE_ARABIC, height: 5}]}` → `save_drawing {path: "smoke.dwg"}` → `export {path: "smoke.pdf"}`.
  The document starts `AC10` (not `PK`). The PDF check must not require the Arabic face embedded
  (see Known gaps); `whiq_smoke.py` shows the check that holds (filled glyph paths in
  `render_preview`, the text read back from the DWG).
- The Preview tab: `render_preview` answers SVG tiles (`tiles[].svg`, `window`, y running down);
  `max_bytes` sets how many fit in one answer; each primitive group is `<g data-layer="…">`.

## whiq-v0.1.1: take-off, scale hints, markdown in the structured result

So the platform's `read_dxf` (and its LibreDWG converter) can be retired, `read_drawing` now answers
everything `read_dxf` did, for DWG and DXF (ASCII and binary):

- **`section: "takeoff"`** — per layer (`by_layer`, paged with `limit` / `continue_from`) and in
  `totals`, in drawing units, never converted:
  `{lengths {LINE, ARC, LWPOLYLINE, POLYLINE, SPLINE, ELLIPSE…, total}, perimeters {…, HATCH, total},
  areas {…, HATCH, total}, counts {blocks {NAME: n}, CIRCLE, text, dimensions, closed_shapes,
  open_shapes}}`, plus `unit`, `area_unit`, `units {insunits, source}`, `space`, `expand_blocks`,
  `references_read`, `crossing`, `block_names`, `scale_hint`, `note`. Arguments: `space` (default
  model: paper space holds title blocks and viewports), `layer`, `window` (objects inside it, or
  crossing it with `crossing: true`), `block_names`, `expand_blocks` (default true: the geometry
  inside each reference is measured with its scale, MINSERT rows × columns; false counts references
  only, as `read_dxf` did), `unit_override` (relabels only), `format: markdown`.
  Closed = closed flag, or first vertex == last vertex; polyline bulges exact; HATCH areas by island
  nesting and hatch style, listed but out of each `total`; straight lengths 3D, areas XY.
- **Summary** adds `scale_hint {dimscale, ltscale, cannoscale, text_matches [{match, text, layer,
  space}] (first 20 "1:100" / `1/4"=1'-0"` texts, every space, inside blocks too), note}` and
  `text_samples` (first 30).
- **Entities** carry `summary` (one line: `LWPOLYLINE closed, perimeter 14, area 12`, `CIRCLE r=1
  area 3.142`, `INSERT DOOR rot 0° scale 2×2`, `HATCH ANSI31, 2 path(s), area 37.699`…) and
  `length` / `perimeter` / `area` / `closed`; **layers** carry `by_type` (top-level counts by DXF
  type, every space).
- **`format: "markdown"`** (read_drawing, search_drawing) also puts the markdown in the structured
  result as `markdown` (the platform hands callers the structured result only).
- Reader fixes found by the comparison: hatch boundary **ellipse edges** store angles, not ellipse
  parameters (CADCraft drew and measured them wrong: `hatches_2.dxf` 11.8 units too long); an
  **ELLIPSE with ratio > 1** is the same curve with the axes swapped (it was clamped into a circle).
  A read whose only match escapes the roots through a link now answers `outside_root`.

### Comparison with `read_dxf` (97 DXFs it can read; it refuses binary DXF and fails one R10 file)

CADCraft with `expand_blocks: false` (read_dxf's semantics), model space:

| Result | Files | Detail |
|---|---:|---|
| Identical totals and per-layer figures, block counts, circle/text/dimension/shape counts | **85** | |
| Spline lengths differ by ≤ 0.005 | 7 | read_dxf samples 48 points a span with weights ignored; CADCraft matches an exact evaluation (15.186 vs exact 15.1859; 37.123 vs 37.1226) |
| HATCH area differs | 2 | `hatch_issues.dxf`: read_dxf misses islands bounded by bulged two-vertex loops (gives 16π + 4π; correct, CADCraft: 16π − 4π). `hatches_2.dxf`: read_dxf reads ellipse-edge angles as parameters (perimeter 179.44; exact 179.91, CADCraft 179.91 for that hatch) |
| read_dxf wrong | 3 | `circle_radius_le_0.dxf`: negative perimeter (−6.283) for a negative radius; `ASCII_R12.dxf`: layer name left as `\U+` escapes; `recover01.dxf`: read_dxf reads no entities (CADCraft: 1,441 open shapes, 29,569.559 long) |

Aggregate over the 97: areas identical (32,174,588.838); block references 176 = 176; circles,
texts, dimensions, closed shapes identical. Scale hints: `$DIMSCALE`, `$LTSCALE` and the text
matches agree on all 97; read_dxf's `cannoscale` is always null (2018 files store `$CANNOSCALE` as a
handle), CADCraft names the scale (`1:1`; files without one show that default).

## Engines corpus gate: C2 (MTEXT through DWG) and C3 (round-trip memory)

The platform's engines corpus run (2026-10-31, `docs/engines-corpus/README.md` in White Hat IQ)
found three cadcraft defects; these two are fixed here (C1, multileaders written as LEADER + MTEXT
for R14–2004, is left for later).

- **C2: an MTEXT changed on a DWG round trip** (`truetype.dwg`, an AutoCAD sample: the corpus row
  read "12 → 12", the count of MTEXTs; one of the 12, the font table, changed, the other 11 were
  already exact). CADCraft's DXF writer cut MTEXT contents into 250-character groups anywhere, here
  between the `^` and the `I` of an encoded tab; the DWG bridge decodes each group on its own and
  stored the two characters `^I`. The contents are now cut only between whole caret pairs
  (`dxf_read/mtext_dxf.rs` `content_chunks`, used for MTEXT and multiline attributes). Two more
  changes the bridge's own DXF writer makes on the way back (a caret followed by a space read back
  as a caret alone, a line feed written as `\P`) are put back from the DWG by handle
  (`cadcraft-dwg` `dwg_to_dxf_read` → `Converted.mtext`, applied in `cadcraft-io` `read_limited`).
  `roundtrip_check` now also compares each multiline text of the spaces and named blocks as
  written (contents with formatting codes, width, attachment, rotation), problem `what: "mtext"`
  with up to 5 examples, not only the plain text. Tests:
  `crates/io/tests/it/dwg_roundtrip_losses.rs` `dwg_keeps_mtext_contents_formatting_width_attachment_and_rotation`
  (52 MTEXTs with a tab or caret at every position around the first two group boundaries, DWG
  the default version, 2007 and 2018), `mtext_dxf` unit test `content_groups_never_split_a_caret_pair`, contract test
  `roundtrip_keeps_multiline_texts_as_written`. All three failed before the fix (the contract test
  also against the whiq-v0.1.1 binary).
- **C3: `roundtrip_check` of a 90 MB, 1.5-million-entity DXF went past 6.9 GB and was killed.**
  Intermediate copies dropped, no caps added: the DXF reader's sections and entity records now
  borrow the one parsed copy of the file's groups (`cadcraft_dxf::section_refs`, `record_refs`;
  they were copied twice over); entities waiting for their space are held as the `Arc` the space
  keeps (`EntityStore::push_shared`; a 672-byte entity was held inline and then copied); strings
  without `\U+` / `\M+` escapes are not copied a second time while parsing. `roundtrip_check`
  takes what it compares from each drawing in turn and drops the written file and the copy read
  back before comparing, texts as strings rather than JSON objects, and finds lost texts by a merge
  of sorted lists (it was quadratic: a large drawing with a lost text would not have finished).
  Test: contract test `roundtrip_check_memory_stays_in_proportion_to_the_file` (Linux: the
  server's `VmHWM` over its resident size with the drawing open, for a generated 135,000-entity
  floor plate; at most 48 times the file: 34.5× now, 68.2× with whiq-v0.1.1).

Peak resident memory, release musl binary, `floorplate_500.dxf` (94.5 MB, 1,500,000 entities),
over MCP stdio, the box shared with other builds:

| Call | whiq-v0.1.1 | this change |
|---|---|---|
| `open_drawing` | 3,641 MB (1,331 MB after) | 1,991 MB (1,327 MB after); 16.3 s → 7.8 s |
| `roundtrip_check {format: dxf}` | 6,593 MB (+5,262 MB over the open drawing) | 3,931 MB (+2,604 MB); 48 s → 38 s; lossless |
| `roundtrip_check {format: dwg}` | 6,662 MB | 3,990 MB; lossless |

Corpus regression (`roundtrip_check` of the 144 other CAD corpus files, DWG for .dwg, DXF for
.dxf, whiq-v0.1.1 against this change): the same verdict on 143; `truetype.dwg` lossy → lossless.
The 7 C1 files stay lossy and now also list their MTEXT count change.

## Undo the call (owner's decision 2026-11-05)

When one call fails half way, the drawing goes back to exactly how it was before that call and the
error says nothing of it was applied. `edit`'s batch rule is unchanged (all or nothing by default,
`atomic: false` keeps the operations that worked).

| Before | Now |
|---|---|
| `Session::execute`: a command that returned an error after changing something kept the change and recorded an undo step (only a panic was put back) | An error puts the drawing and selection back (the layout shown follows if the command had made or renamed it) and records no undo step |
| `edit` panicking outside its per-command catch: the runtime published and auto-saved the half-done drawing ("the work so far was auto-saved") | The runtime undoes the interrupted `edit` first: the live drawing and the recovered file are the pre-call state; `rolled_back` says so |
| `edit` rollback kept the undo stack's first N steps and cleared redo and the selection: a batch with an `undo` op lost a step, a full stack lost its oldest | The document's session is restored as it was (undo, redo, selection, space, views, Block Editor) |
| `atomic: false`: an operation that made several changes and failed part way (`set_attributes` by block, `block delete`, a multi-line `cmdline` script) kept the part that ran | That operation is undone whole (`rolled_back: true`, "nothing of this operation was applied"); the others stay |
| `export` of several layouts (SVG/PNG) or `render_preview` with `output` and tiles failing part way: an error without the files already on disk | The error carries `files_written` (as `saved` lists them) and says how many were written |

Not changed: an operation typed into a command an earlier operation left waiting is that command's
input, so it is not undone on its own (the command keeps its own undo and is ended at the end of
the call). A command that runs other commands (SCRIPT) and fails still leaves their undo steps in
the engine's history (the drawing is put back; undoing such a step changes nothing); through
`edit` the whole history is restored. No limit, cap or fallback was added.

Tests: engine `failed_command_changes_nothing`; `cadcraft-mcp` unit tests in `whiq/tools.rs`
(history after a failed atomic call, an operation failing part way, a shorthand failing on its
second command, an interrupted edit, files written by a failed export and preview); contract test
`a_call_that_fails_part_way_keeps_nothing_of_itself`.

## Release

`whiq-v0.1.0` (commit 2d7bf3a, workflow dispatch; tag pushes are refused from agent sessions):
`cadcraft-cli-whiq-v0.1.0-linux-x86_64.tar.gz` (sha256 33e6d418…38bb4), `cadcraft-cli-whiq-v0.1.0-windows-x86_64.zip`
(sha256 c494134d…bff1), `SHA256SUMS`, `engines.lock`. Both builds ran the contract suite and the
Linux build the smoke against the built binary.

`whiq-v0.1.1` (commit fc2bf39, workflow dispatch): take-off, scale hints, entity one-liners, layer
types, markdown in the structured result, the hatch-ellipse and ellipse-ratio reader fixes. Same
assets and checks as `whiq-v0.1.0`.

## Item 26: no limit of ours the caller is not told about (2026-11-28)

The platform's ledger item 26 (the owner's nine rules for the limits inside the engines we own, 2026-11-28), as GridCraft's, WordCraft's
and DeckCraft's (their WHIQ-CHANGES, "Item 26"). Every row of the inventory (`docs/item26-inventory/cadcraft.md` in the platform) is
refused in words, said in the answer, marked `AGREED LIMIT (owner, 2026-11-28)` with its reason, or removed. This replaces the
`--max-result-bytes` row and the trimming paragraph of the tables above: there is no `--max-result-bytes` / `max_bytes` any more.

- **One answer rule** (rule 2) — `crates/mcp/src/whiq/answer_cap.rs` (the platform's rule): over 131,072 characters every answer —
  a tool's, a control tool's, an error's — is cut by structure and saved whole in the write root (`result_truncated`). A reading
  tool pages by size with `continue_from` (read_drawing, search_drawing, list_commands and render_preview's tiles); a page that names
  its own offset continues right after the items kept and keeps its total (it skipped the rest of the page and called the page's
  length the total). `continue_from` is in the schema of reading tools only. A Markdown answer is written from the page kept (it was
  written from the whole page before the cut). The argument warnings and the recovered-files note are inside the answer the rule
  measures; a PNG tile counts as sent (base64).
- **Lists** (rule 3) — a tool that changes the drawing shows 25 of each list with `<list>_total` / `<list>_note` naming the file; the
  recovered-files note shows 25 with the total (server_status lists all).
- **Wrong input refused in words** (rule 1) — arguments are checked against the schema (type, enum, minimum / maximum, required):
  "yes", "3", "A,B", a number for a flag, a negative or zero limit, a tiles count that is not a whole number of 1 or more, a width
  outside 16–8,192 (the renderer's bounds), `binary` with DWG, an unknown roundtrip version, `type: dimension` (no one kind), a
  continue_from below 0 — each said, nothing done. 3.0 for an integer is 3 (it was read as no number and the default used). The CLI's
  flags refuse values outside what works (`--job-after-ms 0`, `--open-job-mb 0`, `--max-memory-mb 0`); `--busy-after-ms` takes any
  wait (the 600,000 cap was a limit nobody agreed). An `edit` op's fields are checked too (`action: 7`, `references: "no"` were read as
  the default and a block's references deleted); `type: "dim"` is refused as `dimension`. A system variable outside its range
  (MAXARRAY, GRIDMAJOR, PICKBOX, APERTURE, GRIPSIZE, CURSORSIZE) is refused, not held to it; so are a plot preview width outside
  16–4,096, a `maxPairs` over 100 M, TABLE `cells` past 2,000 rows or 200 columns, and a PDF / PNG plot's zero or negative `scale`,
  malformed `window` / `margins` / paper size, `resolution` outside 50–2,400 dpi or plot style name over 260 characters (each was
  dropped and the sheet fitted or framed by default).
- **Bounds said when hit** (rule 5) — `cadcraft_geom::limits`: the code that stops at a bound records it, and the server puts it
  in that call's `warnings` (one line a bound, with how many times). Blocks nested past 16 (read, take-off, picture, extents), the
  reader's hatch, MLINE, multileader, region, image, table, MTEXT, object, xdata and extension-data bounds, a spline degree over 10,
  the renderer's viewports, clips, dimension breaks and fills, hatch islands, duplicates, pattern families, dash runs and work,
  linetype texts, plot-style patterns, table outlines, glyphs, transparency and lineweight maxima, the PDF writer's sheet size,
  layers, links, URLs, coordinates and fonts, a PNG plot drawn at a lower resolution, the DWG bridge's table merges, the commands'
  PDFBOOK, annotative-scale, DIMBREAK, DATAEXTRACTION, hatch-associativity, QSELECT, HATCHEDIT, name-list, attribute and MTEXT-editor
  bounds, fit-point splines and shaped lines. A layout or bound-xref name is searched without a count (past 10,000 it ended on a
  name that could clash). A tool name read as another (`plot` as export) is said; an error keeps the argument warnings.
- **Said** (rules 4, 7) — export says the version it wrote (and that it was the drawing's own), a model-space PDF's paper and
  orientation (and that they were the default), an SVG's / PNG's default width; `edit`'s description says the op defaults; the
  roundtrip's 20 lost-text and 5 MTEXT examples say their totals and when a content was cut. The summary's 30 text samples (each to 200 characters, a cut one ends with "…") and 100 layer names, the
  scale hints' first 20 texts, an entity's 300 / 80 characters, a title block's "likely" score and its rule, the take-off's rounding
  to 0.001 drawing units, header variables not in the file (`units.not_in_file`), and a block array read short (read_notes).
- **Faults fixed** — US survey units (codes 21–24) were "unitless" in the take-off; a fence of too many points was told it needs two
  or more; a recovered file name stopped at 999; a coordinate that is not a number was answered as 0 (now null).
- **Timers, memory, necessary and desktop limits marked** (rules 5, 6, 8): the runtime's timers and counts, the DWG bridge's DXF
  bound, and every reader, renderer, PDF, font, geometry and command bound of the inventory (one mark each, its row's number at
  the end).

- **From the blind review** — the recovered-files note and a cut answer of an error or a control tool are held to the rule and saved
  in the write root; a page with one item larger than a page keeps that item and continues right after it (450 items were skipped);
  title_block pages its own list; a non-atomic edit names its failed ops (`failed_ops`), and an atomic one's error lists 25 of its
  results with the total; a DWG's read notes keep the DXF reader's (the block-array note was lost).

Tests: `apps/cadcraft-cli/tests/mcp_contract.rs` `item26_the_answer_rule_and_wrong_input_refused` (3,000 texts read page by page,
each answer within the rule and every text once; a Markdown page and an error within it; wrong input refused; no changing tool takes
continue_from or max_bytes) and `item26_review_paging_refusals_bounds_and_defaults` (an MTEXT larger than a page among 600 texts,
op fields refused, failed ops named, warnings on an error, a tool alias said, MAXARRAY and PDF options refused, export defaults said,
blocks nested 19 deep said by read_drawing and render_preview and not carried to the next call), `crates/mcp/src/whiq/contract.rs`
`arguments_are_forgiven_in_spelling_and_refused_in_type`, `crates/geom/src/limits.rs`.

## Item 29.9: the vocabulary the craft engines share (owner, 2026-12-01)

The owner's tests, as item 29.8 applied them to GridCraft, WordCraft and DeckCraft (S1–S10, D1 A, D2 A). 16 tools → 12 (9 an
agent is given, 3 control) and `evict`, the platform's. No old name answers (owner, 2026-11-14): a call by one is an unknown tool.

| Now | Was |
|---|---|
| `list_commands`, `execute`, `batch` | list_commands, edit — `execute` runs one command `{command, params}` or one command line `{text}`; `batch` runs `commands: [...]` of those, all or nothing unless `keepGoing` (edit's `atomic: false`). The shorthands are gone (S8): add → the type's command, delete → `erase`, set_text → `textedit`, set_properties → `properties.set`, layer → `layer.new` / `layer.set` / `layer.delete` / `layer.current` / `rename`, block → `block` / `insert` / `rename`, space (and edit's `space` argument) → `layout.set`, undo → `undo`. The two that did more are commands now: set_attributes by block → `attedit {block}` (and `attedit {handles}`: one value on several references, as AutoCAD's Properties palette), block delete with its references → `blocks.delete {name}` (every space, one undo step; refused with nothing done while a reference is on a locked layer or the block is named inside another block, by a dimension or a dimension style) |
| `new`, `open`, `save`, `close` | new_drawing, open_drawing (+ roundtrip_check: `open` says what a save in the file's own format and version would drop, `would_drop`, or `save_check` when the check could not be made; D2 A), save_drawing + export (S5: dwg, dxf, dwt save the drawing there, as AutoCAD's Save As; pdf, svg, png write a copy and the drawing stays on its file; `source` opens a drawing first, as export's did; what only the other kind reads is refused), close_drawing |
| `inspect` | read_drawing; search_drawing is section `find` (`query`, `kinds`, `match`) |
| `render` | render_preview |
| `server_status`, `job_status`, `cancel` | list_jobs removed (S1: job_status without job_id lists the jobs) |
| `evict` | `_meta["whiq/audience"] = "platform"` (S2): a supervisor keeps it off an agent's list |

- **`documents_touched`** (S9): every answer, an error's too, says which drawings the call opened (with its file), closed, saved
  (to a drawing file: it is on that file now) and changed, and `active` when the drawing a call without `document` acts on moved.
  Worked out from the drawings before and after the call (the drawing itself, the Block Editor's unsaved one, the save count): a
  view change, a picture or a PDF copy, a read and a refused call touch nothing.
- **Said once** (S4): the 2,000,000-block-piece picture limit was 4,000 characters in each of render_preview and export; it is in
  the instructions now (`PICTURE_LIMIT`), and `render` and `save` point to it. The instructions carry the shared facts: handles,
  roots, OLD_ copies, jobs, the command door and its common commands, the answer rule.
- **Fixed on the way:** PURGE (and so `blocks.delete`) purged a block still named inside another block's definition when the outer
  block was unreferenced, leaving that reference pointing at no block; it now leaves it, as AutoCAD does, and purges the outer
  block first when both are purged. `save` says the version it defaulted to (`version_default_used`), as export did. An unknown
  version is refused before any file is renamed or the drawing stamped. The check of what a save would drop writes a DWG at the
  version a save writes (2004 at least).
- Tests: `crates/mcp` unit tests (the vocabulary, execute and batch shapes, attedit by block, blocks.delete and the nested purge,
  save routing, documents_touched, open's check, inspect find), the contract suite and the smoke updated to the new tools.
- **The command line stays inside the roots** (review of item 29.9): a command line, a script and AutoLISP name files the tools
  never see (`wblock {"path": …}` typed, `(open "…" "w")`, `findfile`, an xref or a data link stored in a drawing, `script`,
  `appload`). Every file the engine opens on a path it was given now goes through `cadcraft_engine::file_guard`: the MCP server puts
  its roots in force around each call (`Engine::call`), so such a path is resolved in the roots (a relative one where the tools
  resolve it) or refused with the server's reason; the desktop app and the other subcommands set no rule and are unchanged. An xref
  whose places are all outside the roots is `Unresolved` ("outside the folders this program may read"); a name beside the drawing
  inside them is still found.
- **The tools' own commands at the command line** (same review): `Session::command_gate`, set by the MCP server while a caller's
  commands run, refuses open, new, save, saveas, close… however they are reached (typed, a script, AutoLISP's `command`), as
  `{command}` already did; the server's own save still runs SAVEAS.
- **A drawing a command opens** (COMPAREEXPORT) becomes a document of its own, active as AutoCAD makes it current; it stayed inside
  the first document, which then showed, saved and rendered it in its place.
- **A stopped open** closes the drawing it opened (the stop came during the check of what a save would drop); that check reports its
  four steps.
- **The files commands read**: `execute` and `batch` carry `_meta["whiq/files"].commands`, the commands that read a file their params
  name (xattach, insert, import, compare, script, appload, hatch patterns, linetypes, data links…; from each command's parameter
  docs, ids and aliases), so the platform stages that file. DATAEXTRACTION / EATTEXT write their `file` (it was resolved as a read),
  and STYLESMANAGER's `save` writes its `path`.
- Tests: `the_command_line_stays_inside_the_roots`, `a_stopped_open_closes_the_drawing_it_opened`,
  `the_commands_that_read_a_file_are_named`, `file_guard`'s own; the tests that save a drawing install the file hooks themselves.

## Item 30: upstream fixes taken, and faults of ours fixed (2026-12-04)

- Upstream picks and ports: layers frozen in one viewport (DXF group 331, 341 in an R2000 DXF; #2575) are no longer drawn in it;
  a viewport looks at its view target plus its centre (#2492/#2508) and turns with its view twist (212f6cc9, f7494840, 4c61c3c8,
  ported: `Viewport.twist`, read, drawn, saved as group 51, used by snapping, selection and Preview's viewport window); a DWG
  hatch's elliptic boundary edge angles read as degrees (#3332), the shared start vertex of elliptic edges kept once, and HATCH
  edge paths chained by their ends (02ea1d1c, 3da5c2c3, 36488186), so a take-off perimeter of a boundary stored out of order is
  right; MTEXT columns (#2247/#2416, #2248): legacy column groups stay out of the entity, the R2018 embedded column object is read
  and written with its height, and the column count and width come from the column groups; DXF reader hardening (#1025: trailing
  spaces, CR-only line ends, a byte-order mark, section names); Arabic harakat no longer block the Lam-Alef ligature and paragraph
  direction skips bidi isolates (#1033); single-line TEXT and attributes run left to right as AutoCAD lays them out (#2500/#2618,
  hand-ported: this fork has no Thai shaping, so the bidi path is taken for right-to-left text as before); a DIMENSION moved by an
  old AutoCAD draws its block at its insertion point (#2634/#2636); a block reference draws its constant attribute values (#3413)
  and they count in its extents, per reference; drawings with many groups read in linear time (#862/#2645).
- Ours: on Windows a `\\server\share` path outside every root is refused before anything resolves it (resolving it makes Windows
  connect and offer the user's credentials); `inspect text`, `find`, the title block and the summary's text count read a block's
  constant attribute values for each reference, an attribute of the same tag on the reference taking their place.
- Not ported: editing inside a twisted viewport (MSPACE, upstream's DVIEW twist command); the drawing, snapping and selection
  through it are, and so are VPCLIP and VPLAYER through it, the twist in `viewport.list` and `inspect layouts`, arc snaps
  turned with it (457fc231), the next snap when the best is off a twisted viewport (0314c8bf, in this fork's snap structure),
  twists kept within one turn (162cc479), and a named view's centre in display coordinates (the VIEW half of 4c61c3c8, with
  upstream's fixed-value test less the VPORT tiles, which have no twist here).
- Blind review, judged and fixed: (1) a network path in another case of UNC (`\\?\unc\…`) or a device or object-manager
  form (`\\?\GLOBALROOT\Device\Mup\…`, `\??\UNC\…`, `\\.\pipe\…`) was resolved before the folder check: what a path names
  is now told by `craft_docpath`, as for the documents' own paths, and a device path is refused; (2) `inspect text` and `find`
  listed a block's constant value in a reference that carries an attribute of the same tag (drawn instead), and listed no
  constants with blocks not expanded: both as drawn now; (3) a constant value matching the layout orientation is measured
  upright, as drawn (the rest of upstream b9821b2b, with its test); (4)+(5) the twist sites above; (6) a dimension's block
  snaps where it is drawn, moved by its insertion point, inside blocks too (upstream 8c2852fd); (7) records between sections
  were counted with padded SECTION/ENDSEC markers not taken as markers.
- Upstream's numbers in the hatch edge chaining come as upstream wrote them: 1e-9 (points this close are one vertex), 1e-6 (the
  share of a loop's extent within which two edge ends meet) and 32 (ends looked at per end of the loop; a crafted loop that needs
  more is read in file order, as before the chaining).
- Upstream tests that call `dwg_worker::allow_in_process()` run without it: this fork has no DWG worker.
- Release: the fonts come from this fork's `craft-fonts` branch (storytold/craft-fonts 4391305, tree 93881ff, checked at build).

## Item 53: what the platform's tests on the owner's PC found (2026-12-05)

- A saved xref, image or data-link path that lies in the server's folders is the path from the saved drawing to it
  (`..\refs\site.dwg`), as AutoCAD writes a relative path; the open drawing keeps the full one, so its references stay loaded; a
  path outside the folders is kept as it is (whiq-v0.1.11). The round-trip check of open leaves out what a loaded xref brought.
- No answer of `execute` or `batch` names the server's folders: a path inside them reads as the path in them, as open and save
  already showed it. The engine resolves the paths it is given (on Windows `\\?\C:\…`, in the disk's own letter case), a form a
  caller cannot match against the folder it staged the file in (owner, 2026-12-05).
- `viewport.set` takes `twist`: the view turned on the sheet about its centre, counterclockwise in degrees, as AutoCAD's DVIEW
  TWist sets it (owner, 2026-12-05). Kept as 0 to 360; refused on a locked viewport; saved and read back in DXF and DWG.
- (H3, the Windows retest on the platform) The path a saved drawing keeps is the path between the CALLER's names for the two
  files: `--automation-write-as <name>` says what the caller calls the write root among the files it reads (the platform:
  `outputs`, where it stages a written file it reads again). A host saved to out/plans with a reference staged at
  in/outputs/refs holds `..\refs\site.dxf` (it held `..\outputs\refs\site.dxf`, not found when opened again). A save that
  wrote the drawing leaves it saved (it answered dirty: true, and close refused). `-xref path` reads a relative path from the
  drawing's own folder, as AutoCAD does. `documents_touched` names files by their paths in the folders (no `\\?\` left).
  viewport.set answers the twist in the fewest decimals that are the same angle (30, not 29.999999999999996).

## Item 64 (2026-12-10): a param or argument the call does not take is refused in words; names as listed

- **64.1, a command param its doc does not name is refused** (it was dropped without a word), naming the params the command takes
  (`cmd::check_params`, run by `execute` and `batch` before the command): `param_keys` reads a doc's keys — its `{…}` groups and their
  alternatives, groups inside a remark's parentheses, keys after the group, `base | baseHandle+index`; a doc that is not of that form
  (prose, "as PROPERTIES.SET") or that is open (`{mode, ...}`, `<DimStyle fields or DIM* variables: values>`) is not checked by name.
  `handle` counts as one of `handles` (the selection helper reads both). `blocks_as_boxes` given to a command that does not draw it is
  refused with the way to the `save` tool, as the picture commands refused it. Docs that left out params their commands read now name
  them (found by reading the code and by logging, through the engine, MCP and contract suites, every param a doc did not name): `dim`
  (as dimlinear), `pline` (`points`), `select` (`aperture`, `fence`), `gradient` (`associative`, `separate`, `style`), `layout`
  (`viewport`), `xattach` (`type`), `plot` / `exportpdf` (`device`, `width`, `height`, `margins`, `layouts`, `pages`, `layers`,
  `offLayers`, `links`, `hyperlinks`, `title`, `text`, `plotStyleTable`, `compress`, `blocks_as_boxes`).
- **Rule A (owner, 2026-11-28), names as listed**: a tool or an argument by its exact name. Tool aliases (`status`, `load`, `preview`,
  `run`…), names in another case or spelling, argument synonyms (`file` for `path`, `cmd`, `offset` for `continue_from`…) and an
  unknown argument (dropped with a warning) are refused with the closest names, nothing done; the control tools' arguments are checked
  the same way. Command names stay AutoCAD's (LINE = line, L = line at the command line).
- Tests: `cmd::whiq_param_tests` (the doc reader, the refusal, every doc read without a key twice); `contract::tests::names_are_taken_exactly`,
  `arguments_are_taken_by_their_names_and_refused_in_type`; `mcp_contract` (a misspelt argument and an alias refused); the picture
  tests plot PNG with `device` (an `output` given to plot was replaced by the device's own without a word: refused now).
- **Found by item 64's before / after test**: `setvar` without a value was refused with "`value` is required" and nothing more; an
  agent reading INSUNITS had no way named. AutoCAD's SETVAR without a new value shows the current one; here reading is `getvar`'s,
  and the refusal names it. Test: `setvar_without_a_value_names_getvar`.
- **Item 64's blind review, fixed.**
  - The params-doc reader (`param_keys`) reads every input form (it stopped at the first `→`, so mlstyle's, cal's and others' second
    forms were refused), the answer after each `→` left out; a value's alternatives are no keys (`option: new|copy|delete` had
    `copy` and `delete` taken in silence); an alternative key is (`file?: path | text?: …`, `area + length|breadth`); `(+ base?)` is
    read; a `<layout>` value no longer leaves count, countlist, counttable, qselect and pagesetup unchecked; a group in a remark's
    parentheses is read. Docs made plain where they were ambiguous (copy's from / to, volume.measure's handle, hatch's handles,
    answers' alternatives written "or").
  - viewport.set names `handles` (the selection helper reads it); laydel's `name` (another name for `names`) went; -vports names
    `layout`.
  - `overwrite` is an argument of save and render (render's output files: now in its schema), refused on any other tool (it was a
    global argument every tool took and most ignored).
  - Tests: `a_params_doc_names_its_keys`, `a_param_the_doc_does_not_name_is_refused_in_words`, `overwrite_only_where_a_tool_writes`.
- **Item 64.3 (owner, 2026-12-10).** list_commands takes `query` (it was `filter`) and `offset` besides `limit` and `continue_from`,
  and answers {items, total, offset} (it was `commands`), as the five engines now do. Test:
  `list_commands_is_searched_and_paged_as_in_every_engine`; the CLI's headless test uses the tool `new` (new_drawing went in 29.9).

## Item 68 (2026-12-12): only CadCraft's own recovered files are listed

Another engine's recovered file in the same folder (the P6 clone's `.xer`, GridCraft's `.xlsx`) was listed as this server's unsaved
work, "open one to continue it", though CadCraft cannot open it. Only its own `.dxf` are. A kept `OLD_` copy of a recovered file is not
listed either (as the other engines skip it).
