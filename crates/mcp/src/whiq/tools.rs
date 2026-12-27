//! WHIQ: the domain tools of `cadcraft-cli mcp` (the drawing engine the White Hat IQ platform
//! drives): new, open (with the check of what a save would drop), save (a drawing file, or a copy
//! as a picture or PDF), close; inspect; render; the command door (list_commands, execute, batch).
//! The contract's own tools (server_status, job_status, cancel, evict) are the runtime's
//! (`runtime.rs`).

use std::collections::BTreeMap;
use std::path::Path;

use cadcraft_engine::Session;
use cadcraft_engine::doc::{Drawing, EntityKind, EntityStore, Space};
use serde_json::{Map, Value, json};

use super::contract::{ToolError, code};
use super::docs::{Ctx, Doc, DocMark, Docs, engine_error};
use super::files::{Access, WritePolicy, io_error, old_name, saved_entry, write_file, write_file_with};
use super::{preview, read};

/// What a tool answers: the structured result, extra content blocks (pictures), the text block
/// (markdown) when it is not the JSON itself, and whether the runtime may trim it (a tool that
/// pages itself says no).
pub struct Reply {
    pub value: Value,
    pub extra: Vec<Value>,
    pub text: Option<String>,
    pub trim: bool,
    /// The read section (or "search") whose Markdown the text block is: written by the runtime from the answer as it is kept
    /// (WHIQ item 26: it was written from the whole page before the page was cut to fit).
    pub markdown: Option<String>,
}

impl Reply {
    pub fn json(value: Value) -> Reply {
        Reply { value, extra: Vec::new(), text: None, trim: true, markdown: None }
    }
}

fn s<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty())
}
fn flag(a: &Value, k: &str) -> Option<bool> {
    a.get(k).and_then(Value::as_bool)
}
fn need<'a>(a: &'a Value, k: &str, example: &str) -> Result<&'a str, ToolError> {
    s(a, k).ok_or_else(|| ToolError::new(code::INVALID_ARGUMENT, format!("`{k}` is required"), format!("pass `{k}`, e.g. {example}")))
}
fn usize_arg(a: &Value, k: &str, default: usize) -> usize {
    a.get(k).and_then(Value::as_u64).map_or(default, |n| usize::try_from(n).unwrap_or(usize::MAX))
}

/// The tool definitions (`tools/list`): schema, annotations and `_meta["whiq/files"]`.
/// WHIQ item 29.9 (owner, 2026-12-01): the vocabulary GridCraft, WordCraft and DeckCraft share — new, open, save, close, inspect,
/// render, list_commands, execute, batch (and the control tools). Every change is a command (`execute`, or many in a `batch`); the
/// edit shorthands are gone (the two that did more than one command are the commands `attedit {block}` and `blocks.delete`); export
/// is `save` to a picture or PDF format, search is `inspect` section `find`, a round-trip check is part of `open` (`would_drop`). No
/// old name is kept (owner, 2026-11-14).
pub fn definitions() -> Vec<Value> {
    let doc = json!({"type": ["string", "integer"], "description": "The drawing's handle (doc-N) from open / new; default: the active drawing"});
    let window = json!({"type": "array", "description": "[[x0, y0], [x1, y1]] in drawing units of the space"});
    let space = json!({"type": ["string", "array"], "description": "\"all\" (default for reads), \"model\", \"paper\" (every layout), a layout name, or a list"});
    let ro = json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false});
    let rw = json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false});
    let writes = json!({"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false});
    let boxes = json!({"type": ["string", "array"], "description": "A LIST of block names whose references are drawn as one outline box of their extents each instead of their contents (pictures and PDF; the picture limit in the instructions)"});
    vec![
        json!({"name": "list_commands", "description": "The CADCraft commands execute and batch run, as {items, total, offset}: id, label, aliases and parameter docs; `query` is a substring of the id, label or an alias. 300 a page (limit sets another; offset, or the continue_from an answer gave, for the next). With a query, the ids of the matches a page leaves out are in `not_shown`.",
            "inputSchema": {"type": "object", "properties": {"query": {"type": "string", "description": "A substring of the id, label or an alias"}, "offset": {"type": "integer", "minimum": 0, "description": "Skip this many commands"}, "limit": {"type": "integer", "minimum": 1, "description": "Commands a page (default 300)"}}}, "annotations": ro}),
        json!({"name": "execute", "description": "Run one CADCraft command by id with its params — every menu and command-line action of AutoCAD the engine has is a command (list_commands names them and says their params). E.g. {command: \"line\", params: {points: [[0,0],[10,0]]}}, circle {center, radius}, pline {points, closed}, text {at, text, height}, mtext, hatch, dimlinear, insert {name, at, attribs}, move / copy / rotate / scale / mirror {handles, …}, erase {handles}, textedit {handle, text}, properties.set {handles, layer, color, …}, layer.new / layer.set / layer.delete / layer.current {name, …}, rename {table: layer|block|…, from, to}, block {name, base, handles}, attedit {handle | handles | block, values: {TAG: value}}, blocks.delete {name} (its references too), purge, layout.set {name} (the space the next commands draw in), undo. Or {text}: one line typed at the command line (a command's prompts answered in turn; several lines run as a script). A command that fails leaves nothing of itself. Opening, creating, saving and closing a drawing are the tools open, new, save and close.",
            "inputSchema": {"type": "object", "properties": {"document": doc, "command": {"type": "string", "description": "The command's id (list_commands)"}, "params": {"type": "object", "description": "The command's parameters"},
                "text": {"type": "string", "description": "A command line instead of command and params"}}},
            "annotations": rw, "_meta": {"whiq/files": {"read": [], "opens": false, "commands": file_reading_commands()}, "whiq/reads_when": {"command": READ_COMMANDS, "text": [null]}}}),
        json!({"name": "batch", "description": "Run many commands in one call, in order: commands = [{command, params} or {text}, …], each as execute takes it. All or nothing: when one fails, nothing of the call is kept and the answer names it (failed_at); keepGoing: true keeps the ones that worked and reports each failure (a failed one is never kept in part). A stop (cancel) undoes the whole call. Returns each result.",
            "inputSchema": {"type": "object", "properties": {"document": doc, "commands": {"type": "array", "items": {"type": "object"}, "description": "The commands, in order: {command, params} or {text}"},
                "keepGoing": {"type": "boolean", "description": "Keep the commands that worked when one fails (default false: all or nothing)"}}, "required": ["commands"]},
            "annotations": rw, "_meta": {"whiq/files": {"read": [], "opens": false, "commands": file_reading_commands()}, "whiq/reads_when": {"commands[].command": READ_COMMANDS, "commands[].text": [null]}}}),
        json!({"name": "new", "description": "Start a new empty drawing (imperial, or metric: true) and make it active. Answers its `document` handle.",
            "inputSchema": {"type": "object", "properties": {"metric": {"type": "boolean"}}}, "annotations": rw, "_meta": {"whiq/files": {"read": [], "opens": true}}}),
        json!({"name": "open", "description": "Open a DWG (R13 to 2018+, i.e. AC1012–AC1032) or DXF (R12 to 2018, ASCII or binary) drawing and make it active. Answers its `document` handle and a short summary; inspect gives the details. A big file opens as a job (job_status). The drawing is also checked for what a save in its own format would drop (`would_drop`: said only when something would; `save_check` when the check could not be made).",
            "inputSchema": {"type": "object", "properties": {"path": {"type": "string", "description": "The file (inside the read root; relative names are looked up there)"}}, "required": ["path"]},
            // WHIQ (point 144): opening a drawing to read it changes no file — a reader, as every engine's open
            "annotations": ro, "_meta": {"whiq/files": {"read": ["path"], "opens": true}}}),
        json!({"name": "save", "description": "Write the drawing to a file; the format follows the extension (or `format`). dwg, dxf (version 2000–2018; binary: true for binary DXF) and dwt save the drawing, as AutoCAD's Save As: it is on that file after (without `path`: its own name in the write root). pdf (model, a layout, a list or all layouts — one page each; paper, landscape, scale, fit, window, lineweights), svg (one file per space; written in slices as it is made, so a big layout is not held whole in memory) and png write a copy and the drawing stays on its file; layers_off / layers_on / only_layers and blocks_as_boxes apply to them, and the picture limit in the instructions: a PDF is one file, a sheet is one picture of the whole space (its window only places it on the page), and if any sheet is over the limit no PDF is written and the answer names those sheets with their page numbers (sheet_numbers_over_limit, sheets_over_limit with each sheet's own figures); with several spaces (svg / png of space: all) a space over the limit says so in its own entry and the others are written. source opens a drawing first. A file already there is kept as OLD_<name> unless overwrite: true.",
            "inputSchema": {"type": "object", "properties": {"document": doc, "source": {"type": "string", "description": "Open this drawing first"}, "path": {"type": "string", "description": "The file to write (its extension picks the format)"},
                "format": {"type": "string", "enum": ["dwg", "dxf", "dwt", "pdf", "svg", "png"]}, "version": {"type": ["string", "integer"], "description": "dwg / dxf: 2000, 2004, 2007, 2010, 2013 or 2018"}, "binary": {"type": "boolean", "description": "dxf: binary DXF"},
                "space": {"type": ["string", "array"], "description": "pdf / svg / png: model (default), a layout, a list, or all"}, "window": window,
                "layers_off": {"type": ["string", "array"]}, "layers_on": {"type": ["string", "array"]}, "only_layers": {"type": ["string", "array"]}, "blocks_as_boxes": boxes,
                "paper": {"type": "string"}, "landscape": {"type": "boolean"}, "scale": {"type": "number"}, "fit": {"type": "boolean"}, "lineweights": {"type": "boolean"},
                "width": {"type": "integer", "minimum": 16, "maximum": 8192, "description": "svg / png pixels (default 1600 for svg, 2400 for png)"}, "height": {"type": "integer", "minimum": 16, "maximum": 8192}, "overwrite": {"type": "boolean"}}},
            "annotations": writes, "_meta": {"whiq/files": {"read": ["source"], "opens": true}}}),
        json!({"name": "close", "description": "Close a drawing (by `document`, default the active one) to free its memory. Unsaved changes are refused unless discard: true.",
            "inputSchema": {"type": "object", "properties": {"document": doc, "discard": {"type": "boolean"}}}, "annotations": writes,
            // (point 162) a close without `discard` loses nothing (a drawing with unsaved changes is refused), as closing one in
            // AutoCAD that was only read; `discard: true` drops the unsaved changes
            "_meta": {"whiq/writes_when": ["discard"]}}),
        json!({"name": "inspect", "description": "Read a drawing for an agent. section: summary (default: units, version, extents, layouts, layer/block counts, entity counts, title blocks, scale hints, text samples), takeoff (quantities in drawing units, per layer and totals: open lengths, closed perimeters and areas by type — HATCH listed but out of each total —, block reference counts by name, circle/text/dimension counts; model space by default; blocks read into by default; window: inside only unless crossing: true), text (every TEXT/MTEXT/attribute/multileader/table cell with layer, space, position, height; texts inside blocks too), dimensions (shown text and measured value, kind, layer, position), title_block (attributed block references ranked as title blocks, with every attribute and the block's fixed texts; plus texts on each layout sheet), entities (handles, types, layers, bounds; geometry: true adds the full geometry), layers, blocks, layouts (paper, viewports with scale), xrefs, find (text found as a CAD viewer's Find: `query` in TEXT/MTEXT/multileader/table text, attribute values and tags, dimension texts, block reference names, block, layer and layout names — `kinds` narrows them, match: exact; each hit names the entity handle, kind, layer, space and position, and the block it is inside). Lists are windowed: limit (default 500) and continue_from; filters: space, layer, window, contains, type. format: json (default) or markdown (a table in the text block; the structured result stays JSON). Pass path instead of document to open and read in one call.",
            "inputSchema": {"type": "object", "properties": {
                "document": doc, "path": {"type": "string", "description": "Open this file first (if not open already)"},
                "section": {"type": "string", "enum": ["summary", "takeoff", "text", "dimensions", "title_block", "entities", "layers", "blocks", "layouts", "xrefs", "find"]},
                "query": {"type": "string", "description": "find: the text to find"},
                "kinds": {"type": ["string", "array"], "description": "find: any of text, attribute, tag, dimension, block_reference, block, layer, layout (default all)"},
                "crossing": {"type": "boolean", "description": "takeoff: with a window, count objects that cross it too (default false: only those inside)"},
                "block_names": {"type": ["string", "array"], "description": "takeoff: only references of these blocks are counted and read into"},
                "unit_override": {"type": "string", "description": "takeoff: the unit label when $INSUNITS is missing or wrong (relabels only; nothing is converted)"},
                "space": space, "layer": {"type": ["string", "array"]}, "window": window, "contains": {"type": "string"},
                "match": {"type": "string", "enum": ["contains", "exact"]}, "type": {"type": ["string", "array"], "description": "Entity or text types (Line, Polyline, Text, MText, Attribute, Block Reference, Dimension…)"},
                "expand_blocks": {"type": "boolean", "description": "Read inside block references (default true; section entities reads inside them only when `type` is given too)"}, "geometry": {"type": "boolean"},
                "anonymous": {"type": "boolean", "description": "blocks: list anonymous (*U, *D) blocks too"},
                "limit": {"type": "integer", "minimum": 1}, "format": {"type": "string", "enum": ["json", "markdown"]}}},
            "annotations": ro, "_meta": {"whiq/files": {"read": ["path"], "opens": true}}}),
        json!({"name": "render", "description": "Draw a drawing: vector SVG of model space, a layout (space: name) or a layout viewport's model view (viewport: handle) — the extents or a window, split into tiles for big drawings (tiles: {cols, rows}; tile: [col, row] for one), layers switched with layers_off / layers_on / only_layers, blocks drawn as boxes with blocks_as_boxes. Each primitive's layer is in <g data-layer> so a viewer can hide layers too. format: png gives a picture (an image block) for a visual check. Answers tiles while they fit the answer (continue_from for the rest); a tile larger than one answer is cut by structure, the whole tile in the file result_truncated names (smaller tiles or a window give whole ones); output writes them to files instead; path opens a drawing first. The picture limit in the instructions holds: with tiles each tile is its own picture — the tiles that fit are drawn (and written with output) and a tile over the limit has picture_made: false and its own refusal in refused; with only one picture asked for, the refusal is the call's error. A layout is built whole, so draw the model space its viewports show (viewport: handle) in tiles instead. The drawing itself is never changed.",
            "inputSchema": {"type": "object", "properties": {"document": doc, "path": {"type": "string", "description": "Open this drawing first"},
                "space": {"type": "string"}, "viewport": {"type": ["string", "integer"]}, "window": window,
                "tiles": {"type": ["object", "array", "integer"]}, "tile": {"type": "array"},
                "layers_off": {"type": ["string", "array"]}, "layers_on": {"type": ["string", "array"]}, "only_layers": {"type": ["string", "array"]},
                "blocks_as_boxes": boxes,
                "format": {"type": "string", "enum": ["svg", "png"]}, "width": {"type": "integer", "minimum": 16, "maximum": 8192, "description": "Pixels (default 1600)"}, "height": {"type": "integer", "minimum": 16, "maximum": 8192},
                "background": {"type": "string", "enum": ["light", "dark"]}, "lineweights": {"type": "boolean"},
                "output": {"type": "string", "description": "Write the SVG/PNG file(s) here (tiles get -c<col>r<row>) instead of answering them"},
                "overwrite": {"type": "boolean", "description": "With output: replace an existing file (else it is kept, renamed OLD_)"}}},
            "annotations": ro, "_meta": {"whiq/files": {"read": ["path"], "opens": true}}}),
    ]
}

/// The limit every picture is held to (render; save as pdf, svg or png), said once in the instructions (item 29.9, S4).
pub const PICTURE_LIMIT: &str = "The picture limit: one picture draws at most 2,000,000 block pieces (every copy of a block and every \
object in it, nested blocks counted). A picture (render; save as pdf, svg or png) that would need more is NOT made: no picture comes \
back and no file is written (a file already at the path is left as it is, not renamed). The answer is a refusal (code too_large) \
saying how many block pieces it needs (blocks_expanded_total), the limit (blocks_expanded_limit) and the ways to a complete picture \
that leave the drawing as it is, each with what it leaves and whether that fits one picture: layers_that_reduce (the layer the block \
references are on switched off, with layers_off / only_layers; reference_layers lists them), heaviest_blocks (the heaviest blocks by \
name, the biggest saving first, each with what is left if that block is drawn as outline boxes, listed down to the point where \
drawing all of them as boxes fits, and heaviest_blocks_all_boxed; when even every block as boxes does not fit, all of them are listed \
and it says so), windows or tiles where they help, and largest_object when one object alone needs more than the limit (windows \
cannot split it: only layers or boxes reduce it, and boxes do not apply to a dimension). Every figure is worked out before anything \
is drawn. Each entry of layers_that_reduce and heaviest_blocks has saves (what the count falls by; the words \"more than can be \
counted\" when it overflows) and, when the count is a number, blocks_expanded_total_if_off / blocks_expanded_total_if_boxed and \
fits_one_picture; a saturated total still lists the blocks that save (the ones that overflow first) so the way out is visible; \
left_cannot_be_counted: true marks an entry whose remainder is past what can be worked out, and a way that leaves 0 is an empty \
picture, never said to fit. The whole refusal is kept within the answer rule as far as the fixed text and one entry of each list \
allow: the lists are shown as many as fit, the heaviest first: layers_that_reduce_more / heaviest_blocks_more say how many more there \
are; draw the listed blocks as boxes and call again to list the next ones. A picture under the limit is drawn whole and says \
blocks_expanded_total. blocks_as_boxes (a LIST of block names; a string is refused; names as inspect section \"blocks\" lists them, any \
case; a name that is not a block of the drawing is refused) draws every reference to a named block, at any nesting depth, as ONE \
outline of its extents (under the reference's transform: a rotated reference gives a rotated rectangle; an array of references, a \
MINSERT, is one outline of the whole array) on the reference's own layer and colour instead of everything the reference draws (its \
contents AND its attribute texts), and counts one block piece; the answer names blocks_drawn_as_boxes (each block and outlines_drawn: a \
block with nothing visible in it draws none) with a note on what the outline covers (layers off or frozen in the drawing are left \
out; layers frozen only in one layout viewport, or marked do-not-plot in a PDF, are not subtracted, so there the outline can be \
larger than what the block would draw, never smaller). Field types: blocks_expanded_total, largest_object.blocks_expanded_total, \
layers_that_reduce[].blocks_expanded_total_if_off and heaviest_blocks[].blocks_expanded_total_if_boxed (and \
heaviest_blocks_all_boxed.blocks_expanded_total) are each a JSON number up to 2^53, a decimal string above 2^53, or the words \"more \
than can be counted (nested references multiply past 1.8e19)\" when the count overflows (then no number of windows is given); \
blocks_expanded_limit is a number. A window or a tile is a picture of its own that expands only the objects reaching it, so a drawing \
with more block content than that comes whole as tiles, windows, layer passes or with its heaviest blocks drawn as boxes; one object \
that alone needs more than the limit is expanded whole in every window touching it. Reading, finding, measuring and extents never make \
a picture and are not limited. A block array (MINSERT) is drawn with at most 10,000 columns and 10,000 rows: an answer says \
arrays_clamped when one was drawn short.";

/// $INSUNITS as short unit names (the take-off's `unit`).
// (item 26, fault I3: codes 21–24, the US survey units, were labelled "unitless" / "not set" while the summary named them)
const UNIT_SHORT: &[&str] = &[
    "unitless",
    "in",
    "ft",
    "mi",
    "mm",
    "cm",
    "m",
    "km",
    "µin",
    "mil",
    "yd",
    "Å",
    "nm",
    "µm",
    "dm",
    "dam",
    "hm",
    "Gm",
    "AU",
    "ly",
    "pc",
    "US survey ft",
    "US survey in",
    "US survey yd",
    "US survey mi",
];

/// The worker's side: the drawings and the tools that use them.
#[derive(Default)]
pub struct Engine {
    pub docs: Docs,
    /// The `execute` or `batch` call under way and its document as it was before the call: a call that stops
    /// part way (an error, a cancel, a panic) is undone whole ([`Engine::undo_interrupted_call`]).
    call: Option<Before>,
}

fn dwg_version(bytes: &[u8]) -> Option<String> {
    let v = bytes.get(0..6)?;
    (v.starts_with(b"AC10") && v.get(4..6).is_some_and(|d| d.iter().all(u8::is_ascii_digit))).then(|| String::from_utf8_lossy(v).into_owned())
}

/// The DWG bridge's limits for a file: no cap on the file itself, the DXF rendition bounded by a
/// share of the memory budget (at least the fixed default, and 16× the file).
// AGREED LIMIT (owner, 2026-11-28): the DXF rendition of a DWG may be the largest of 1 GiB, 16 × the file and half the memory budget, refused
// in words past it — why: item 26 rule 5, "Timers, memory, and safety - agreed" — necessary because a damaged DWG can claim any size.
fn limits_for(len: usize, budget: Option<u64>) -> cadcraft_io::DwgLimits {
    let floor = cadcraft_io::DwgLimits::DEFAULT.max_dxf_bytes;
    let by_budget = budget.map_or(0, |b| usize::try_from(b / 2).unwrap_or(usize::MAX));
    cadcraft_io::DwgLimits { max_dwg_bytes: usize::MAX, max_dxf_bytes: floor.max(len.saturating_mul(16)).max(by_budget) }
}

impl Engine {
    /// Open `path` (resolved inside the roots) as a new document.
    pub fn open_path(&mut self, path: &str, ctx: &Ctx) -> Result<usize, ToolError> {
        let p = ctx.resolve(path, Access::Read)?;
        let meta = std::fs::metadata(&p).map_err(|e| io_error(&p, &e))?;
        if !meta.is_file() {
            return Err(ToolError::new(code::INVALID_ARGUMENT, format!("{} is not a file", ctx.roots().show(&p)), "give a .dwg or .dxf file"));
        }
        ctx.stage("reading the file", meta.len());
        let bytes = std::fs::read(&p).map_err(|e| io_error(&p, &e))?;
        ctx.step(meta.len());
        ctx.check()?;
        let version = dwg_version(&bytes);
        let format = if version.is_some() { "dwg" } else { "dxf" };
        let binary = bytes.starts_with(b"AutoCAD Binary DXF");
        ctx.stage(if format == "dwg" { "decoding the DWG" } else { "reading the DXF" }, 0);
        let limits = limits_for(bytes.len(), ctx.settings.max_memory_bytes);
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cadcraft_io::read_limited(&bytes, &p, limits))).map_err(|_| {
            ToolError::new(
                code::FAILED,
                format!("{}: the reader failed on this file", ctx.roots().show(&p)),
                "the file may be damaged; try a DXF export of it",
            )
        })?;
        let drawing = read.map_err(|e| {
            let text = e.to_string();
            let c = if text.contains("unsupported") { code::UNSUPPORTED } else { code::FAILED };
            ToolError::new(
                c,
                format!("{}: {text}", ctx.roots().show(&p)),
                "check that it is a DWG (R13 or later) or DXF file; a damaged file may open in its program and be saved again",
            )
        })?;
        drop(bytes);
        ctx.check()?;
        let version = version.or_else(|| drawing.header.get("ACADVER").and_then(cadcraft_engine::doc::HVal::as_str).map(str::to_string));
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Drawing.dxf".into());
        let text_path = p.to_str().map(str::to_string);
        let mut session = Session::empty();
        session.finish_open(cadcraft_engine::cmd::file::ReadFile::from_drawing(drawing, binary, &name, text_path)).map_err(engine_error)?;
        let _ = name;
        self.docs.add(session, Some(p), format, version, meta.len());
        Ok(self.docs.list.len() - 1)
    }

    /// The document a call works on: `document`, else the file named by `key` (opened if it is
    /// not open), else the active one.
    fn target(&mut self, a: &Value, key: &str, ctx: &Ctx) -> Result<usize, ToolError> {
        if a.get("document").is_none_or(Value::is_null)
            && let Some(p) = s(a, key)
        {
            let resolved = ctx.resolve(p, Access::Read)?;
            if let Some(i) = self.docs.find_source(&resolved) {
                self.docs.active = Some(self.docs.list[i].handle.clone());
                return Ok(i);
            }
            return self.open_path(p, ctx);
        }
        let i = self.docs.index(a)?;
        self.docs.active = Some(self.docs.list[i].handle.clone());
        Ok(i)
    }

    pub fn call(&mut self, name: &str, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        // Every file the engine opens on a path it was given (a command line, a script, AutoLISP, an xref or a data link stored in a
        // drawing) is inside the roots, as the tools' own paths are (WHIQ item 29.9).
        let roots = ctx.roots().clone();
        let _files = cadcraft_engine::file_guard::scope(std::rc::Rc::new(move |p: &Path, access: cadcraft_engine::file_guard::Access| {
            let access = if access == cadcraft_engine::file_guard::Access::Write { Access::Write } else { Access::Read };
            roots.resolve(&p.to_string_lossy(), access).map_err(|e| e.reason)
        }));
        match name {
            "open" => {
                let path = need(a, "path", "{path: \"plan.dwg\"}")?;
                let (count, active) = (self.docs.list.len(), self.docs.active.clone());
                let i = self.open_path(path, ctx)?;
                let d = &self.docs.list[i];
                let dr = d.drawing()?;
                let mut v = d.info(ctx.roots());
                v["entities"] = json!(dr.entity_count());
                v["layouts"] = json!(read::spaces(dr).into_iter().map(|(n, _)| n).collect::<Vec<_>>());
                v["layers"] = json!(dr.layers.len());
                v["blocks"] = json!(dr.blocks.values().filter(|b| !b.anonymous).count());
                v["release"] = json!(d.version.as_deref().map(read::version_name));
                v["warnings"] = json!(dr.read_notes);
                v["next_step"] = json!("inspect {section: \"summary\"} for units, layouts and title blocks; render to look at it");
                // (item 29.9, owner D2 A as for the Office engines) what a save in the file's own format would drop, said at once
                match save_check(d, ctx) {
                    Ok(None) => {}
                    Ok(Some(problems)) => {
                        v["would_drop"] = problems;
                        v["next_step"] = json!("a save would drop what would_drop lists: tell the user before editing, or keep the original file");
                    }
                    Err(e) if e.code == code::CANCELLED => {
                        // a stopped open keeps nothing it started: the drawing it opened is closed again (item 29.9, blind review)
                        if self.docs.list.len() > count {
                            self.docs.remove(i);
                            self.docs.active = active;
                        }
                        return Err(e);
                    }
                    Err(e) => v["save_check"] = json!(format!("what a save would drop could not be checked: {}", e.reason)),
                }
                Ok(Reply::json(v))
            }
            "new" => {
                let mut session = Session::empty();
                session.new_drawing(flag(a, "metric").unwrap_or(false));
                let d = self.docs.add(session, None, "new", None, 0);
                Ok(Reply::json(d.info(ctx.roots())))
            }
            "close" => {
                let i = self.docs.index(a)?;
                let d = &self.docs.list[i];
                if d.dirty() && !flag(a, "discard").unwrap_or(false) {
                    return Err(ToolError::new(
                        code::INVALID_REQUEST,
                        format!("{} has unsaved changes", d.handle),
                        "save first, or close with discard: true to drop them",
                    )
                    .with("document", json!(d.handle)));
                }
                let d = self.docs.remove(i);
                Ok(Reply::json(
                    json!({"closed": d.handle, "name": d.name(), "open_documents": self.docs.list.iter().map(|x| x.handle.clone()).collect::<Vec<_>>()}),
                ))
            }
            "inspect" if s(a, "section").is_some_and(|x| x.eq_ignore_ascii_case("find")) => self.search(a, ctx),
            "inspect" => self.read(a, ctx),
            "render" => self.render(a, ctx),
            "save" => self.save_any(a, ctx),
            "execute" => self.execute(a, ctx),
            "batch" => self.batch(a, ctx),
            "list_commands" => {
                // (item 64.3, owner 2026-12-10: one way in the five engines — query, offset, limit, continue_from — and one answer,
                // {items, total, offset})
                let f = s(a, "query").map(str::to_ascii_lowercase);
                let session = Session::new();
                let all: Vec<Value> = cadcraft_engine::command_specs()
                    .iter()
                    .map(|c| serde_json::to_value(c.info(&session)).unwrap_or_default())
                    .filter(|c| {
                        f.as_ref().is_none_or(|f| {
                            let has = |k: &str| c[k].as_str().is_some_and(|x| x.to_ascii_lowercase().contains(f.as_str()));
                            has("id")
                                || has("label")
                                || c["aliases"]
                                    .as_array()
                                    .is_some_and(|al| al.iter().filter_map(Value::as_str).any(|x| x.to_ascii_lowercase().contains(f.as_str())))
                        })
                    })
                    .map(|c| json!({"id": c["id"], "label": c["label"], "aliases": c["aliases"], "params": c["params"]}))
                    .collect();
                let from = usize_arg(a, "offset", usize_arg(a, "continue_from", 0));
                // AGREED LIMIT (owner, 2026-11-28): 300 commands a page when no limit is given (the description says it; 0 is refused, it
                // answered none and the same continue_from for ever) — why: item 26 rule 4, "Defaults - agreed" — arbitrary by agreement.
                let limit = usize_arg(a, "limit", 300);
                // WHIQ (ledger point 122, owner 2026-12-23): a query's matches the page leaves out are named by id, so no command
                // sits behind a page
                let not_shown: Vec<Value> = if f.as_deref().is_some_and(|f| !f.is_empty()) {
                    all.iter().enumerate().filter(|(i, _)| *i < from || *i - from >= limit).map(|(_, c)| c["id"].clone()).collect()
                } else {
                    Vec::new()
                };
                let mut out = read::page("items", all, from, limit);
                if !not_shown.is_empty() {
                    out.insert("not_shown".into(), Value::Array(not_shown));
                }
                Ok(Reply::json(Value::Object(out)))
            }
            other => Err(ToolError::new(code::NOT_FOUND, format!("unknown tool `{other}`"), "call tools/list")),
        }
    }

    /// The handles open now, each with its file, how often it was saved to a drawing file and its drawing as it is (WHIQ item 29.9:
    /// an answer says what the call did to the open drawings, `documents_touched`, from these taken before and after it).
    pub fn marks(&self) -> Vec<DocMark> {
        self.docs
            .list
            .iter()
            .map(|d| {
                let st = d.session.state().ok();
                DocMark {
                    handle: d.handle.clone(),
                    path: d.source.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    saves: d.saves,
                    drawing: st.map(|st| st.drawing().clone()),
                    // the Block Editor's drawing while it is open with changes not yet put in its block (they are the drawing's changes too)
                    editing: st.filter(|st| st.block_unsaved()).map(|st| st.doc.clone()),
                }
            })
            .collect()
    }

    /// The drawing a call without `document` acts on.
    pub fn active_handle(&self) -> Option<String> {
        self.docs.index(&json!({})).ok().map(|i| self.docs.list[i].handle.clone())
    }

    fn read(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let i = self.target(a, "path", ctx)?;
        let doc = &self.docs.list[i];
        let section = s(a, "section").unwrap_or("summary").to_ascii_lowercase();
        let markdown = s(a, "format").is_some_and(|f| f.eq_ignore_ascii_case("markdown") || f.eq_ignore_ascii_case("md"));
        let from = usize_arg(a, "continue_from", 0);
        // AGREED LIMIT (owner, 2026-11-28): 500 items a page when no limit is given (the description says it; the schema refuses 0) — why:
        // item 26 rule 4, "Defaults - agreed" — arbitrary by agreement.
        let limit = usize_arg(a, "limit", 500);
        ctx.stage(&format!("reading {section}"), 0);
        let d = doc.drawing()?;
        let sp = read::spaces_named(d, a.get("space"))?;
        let flt = read::Filter::from_args(a)?;
        let mut v = match section.as_str() {
            "summary" => {
                let mut v = read::summary(doc, ctx)?;
                v["scale_hint"] = super::takeoff::scale_hint(d, ctx)?;
                let all = read::texts(
                    d,
                    &read::spaces(d),
                    &read::Filter { layers: None, window: None, contains: None, exact: false, types: None, expand_blocks: false },
                    ctx,
                )?;
                // AGREED LIMIT (owner, 2026-11-28): the summary samples the first 30 texts, each to 200 characters (a longer one ends with
                // "…"), and says so — why: item 26 rule 7, "agreed as long as it is visible" — a sample by design; section "text" reads all.
                let cut = |x: &str| if x.chars().count() > 200 { format!("{}…", x.chars().take(200).collect::<String>()) } else { x.to_string() };
                let samples: Vec<Value> = all
                    .iter()
                    .take(30)
                    .map(|t| json!({"text": t["text"].as_str().map(cut), "type": t["type"], "layer": t["layer"], "at": t["at"], "space": t["space"]}))
                    .collect();
                v["text_samples"] = json!(samples);
                v["text_samples_note"] = json!(format!(
                    "the first {} of {} texts outside blocks, each to 200 characters; inspect section \"text\" reads every text",
                    samples.len(),
                    all.len()
                ));
                v
            }
            "takeoff" | "quantities" | "take_off" => {
                // Model space unless asked: paper space holds title blocks and viewports, not quantities.
                let sp = if a.get("space").is_none_or(Value::is_null) { read::spaces_named(d, Some(&json!("model")))? } else { sp.clone() };
                let blocks = match a.get("block_names") {
                    Some(Value::String(x)) => Some(x.split(',').map(|b| b.trim().to_string()).filter(|b| !b.is_empty()).collect()),
                    Some(Value::Array(x)) => Some(x.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>()),
                    _ => None,
                };
                let crossing = flag(a, "crossing").unwrap_or(false);
                let t = super::takeoff::takeoff(d, &sp, &flt, crossing, blocks.clone(), ctx)?;
                let code = usize::try_from(d.header.i64("INSUNITS", 0)).unwrap_or(0);
                let short = UNIT_SHORT.get(code).copied().filter(|_| code > 0);
                let unit = s(a, "unit_override").map(str::to_string).or(short.map(str::to_string)).unwrap_or_else(|| "unitless".into());
                let paper_skipped: usize =
                    if a.get("space").is_none_or(Value::is_null) { d.layouts.iter().map(|l| l.entities.len()).sum() } else { 0 };
                let mut notes = vec![
                    format!("All values in drawing units ({unit}; areas in {unit}²) — nothing is converted."),
                    "lengths = open LINE/ARC/LWPOLYLINE/POLYLINE/SPLINE/partial ELLIPSE; closed shapes (closed flag, or first vertex == last vertex) go to perimeters + areas; polyline bulge arcs are exact.".to_string(),
                    "HATCH area/perimeter is listed under HATCH but EXCLUDED from each `total` (a hatch usually fills an outline already counted); islands are subtracted by nesting and the hatch style.".to_string(),
                    if flt.expand_blocks {
                        "Blocks are counted (references by block name, MINSERT rows×columns) AND read into: the geometry inside each reference is measured with its scale (expand_blocks: false counts references only).".to_string()
                    } else {
                        "Blocks are counted (references by block name, MINSERT rows×columns), not read into: geometry inside block definitions is not in the lengths/areas.".to_string()
                    },
                    "Straight-segment lengths are 3D; areas are the XY projection.".to_string(),
                    // AGREED LIMIT (owner, 2026-11-28): take-off figures rounded to 0.001 drawing units, said here — why: item 26 rule 7,
                    // "agreed as long as it is visible" — arbitrary by agreement.
                    format!("Every figure is rounded to 0.001 {unit} (a drawing in metres: to the millimetre)."),
                ];
                if paper_skipped > 0 {
                    notes.push(format!(
                        "{paper_skipped} paper-space objects left out (title blocks and viewports; space: \"all\" or a layout name takes them in)."
                    ));
                }
                if t.unparsed_hatches > 0 {
                    notes.push(format!("{} HATCH objects have no boundary and are not counted.", t.unparsed_hatches));
                }
                notes.extend(t.notes.iter().cloned());
                let mut o = read::page("by_layer", t.layer_values(), from, limit);
                o.insert("totals".into(), t.totals_value());
                o.insert("unit".into(), json!(unit));
                o.insert("area_unit".into(), json!(format!("{unit}²")));
                o.insert("units".into(), json!({"insunits": code, "source": if s(a, "unit_override").is_some() { "unit_override" } else if short.is_some() { "$INSUNITS" } else { "not set" }}));
                o.insert("space".into(), json!(sp.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>()));
                o.insert("expand_blocks".into(), json!(flt.expand_blocks));
                o.insert("references_read".into(), json!(t.references_read));
                o.insert("crossing".into(), json!(crossing));
                if let Some(b) = blocks {
                    o.insert("block_names".into(), json!(b));
                }
                o.insert("scale_hint".into(), super::takeoff::scale_hint(d, ctx)?);
                o.insert("note".into(), json!(notes.join(" ")));
                Value::Object(o)
            }
            "text" | "texts" => Value::Object(read::page("texts", read::texts(d, &sp, &flt, ctx)?, from, limit)),
            "dimensions" | "dims" | "dimension" => Value::Object(read::page("dimensions", read::dimensions(d, &sp, &flt, ctx)?, from, limit)),
            "title_block" | "titleblock" | "title_blocks" | "title" => {
                let tb = read::title_blocks(d, &sp, ctx)?;
                let mut o = read::page("candidates", tb["candidates"].as_array().cloned().unwrap_or_default(), from, limit);
                o.insert("sheet_texts".into(), tb["sheet_texts"].clone());
                Value::Object(o)
            }
            "entities" | "entity" | "objects" => {
                Value::Object(read::page("entities", read::entities(d, &sp, &flt, flag(a, "geometry").unwrap_or(false), ctx)?, from, limit))
            }
            "layers" => {
                let mut ls = read::layers(d);
                if let Some(c) = &flt.contains {
                    ls.retain(|l| l["name"].as_str().is_some_and(|n| n.to_lowercase().contains(c.as_str())));
                }
                Value::Object(read::page("layers", ls, from, limit))
            }
            "blocks" => {
                let mut bs = read::blocks(d, flag(a, "anonymous").unwrap_or(false));
                if let Some(c) = &flt.contains {
                    bs.retain(|b| b["name"].as_str().is_some_and(|n| n.to_lowercase().contains(c.as_str())));
                }
                Value::Object(read::page("blocks", bs, from, limit))
            }
            "layouts" | "spaces" | "sheets" => Value::Object(read::page("layouts", read::layouts(d), from, limit)),
            "xrefs" | "xref" => {
                let x: Vec<Value> = d.blocks.values().filter(|b| b.xref_path.is_some()).map(|b| json!({"name": b.name, "path": b.xref_path, "overlay": b.xref_overlay, "status": b.xref_status, "entities": b.entities.len()})).collect();
                Value::Object(read::page("xrefs", x, from, limit))
            }
            other => {
                return Err(ToolError::new(
                    code::INVALID_ARGUMENT,
                    format!("unknown section `{other}`"),
                    "use summary, takeoff, text, dimensions, title_block, entities, layers, blocks, layouts, xrefs or find",
                )
                .with(
                    "closest",
                    json!(super::contract::closest(
                        other,
                        ["summary", "takeoff", "text", "dimensions", "title_block", "entities", "layers", "blocks", "layouts", "xrefs", "find"],
                        super::contract::CLOSEST
                    )),
                ));
            }
        };
        if section != "summary" {
            v["document"] = json!(doc.handle);
            v["section"] = json!(section);
        }
        Ok(Reply { value: v, extra: Vec::new(), text: None, trim: true, markdown: markdown.then(|| section.clone()) })
    }

    fn search(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let query = need(a, "query", "{section: \"find\", query: \"FIRE\"}")?.to_string();
        let i = self.target(a, "path", ctx)?;
        let doc = &self.docs.list[i];
        let d = doc.drawing()?;
        let sp = read::spaces_named(d, a.get("space"))?;
        let mut flt = read::Filter::from_args(a)?;
        flt.contains = None;
        let kinds: Option<Vec<String>> = match a.get("kinds") {
            Some(Value::String(k)) => Some(k.split(',').map(|x| x.trim().to_ascii_lowercase()).collect()),
            Some(Value::Array(k)) => Some(k.iter().filter_map(Value::as_str).map(str::to_ascii_lowercase).collect()),
            _ => None,
        };
        let exact = s(a, "match").is_some_and(|m| m.eq_ignore_ascii_case("exact"));
        ctx.stage("searching", 0);
        let hits = read::search(d, &sp, &query, exact, kinds.as_deref(), &flt, ctx)?;
        // AGREED LIMIT (owner, 2026-11-28): 500 hits a page when no limit is given (the description says it) — why: item 26 rule 4, "Defaults -
        // agreed" — arbitrary by agreement.
        let mut o = read::page("hits", hits, usize_arg(a, "continue_from", 0), usize_arg(a, "limit", 500));
        o.insert("document".into(), json!(doc.handle));
        o.insert("query".into(), json!(query));
        o.insert("section".into(), json!("find"));
        let v = Value::Object(o);
        let markdown = s(a, "format").is_some_and(|f| f.eq_ignore_ascii_case("markdown")).then(|| "search".to_string());
        Ok(Reply { value: v, extra: Vec::new(), text: None, trim: true, markdown })
    }

    fn render(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let i = self.target(a, "path", ctx)?;
        let doc = &self.docs.list[i];
        let d = doc.drawing()?;
        let prep = preview::prepare(d, a, ctx)?;
        let tiles = preview::tiles(&prep.window, a)?;
        let png = s(a, "format").is_some_and(|f| f.eq_ignore_ascii_case("png"));
        let dark = s(a, "background").is_some_and(|b| b.eq_ignore_ascii_case("dark"));
        // AGREED LIMIT (owner, 2026-11-28): a preview is 1,600 px wide when no width is given (the schema says it; 16 to 8,192, the
        // renderer's own bounds, are checked by the schema) — why: item 26 rule 4, "Defaults - agreed" — arbitrary by agreement.
        let width = a.get("width").and_then(Value::as_u64).map_or(1600, |w| u32::try_from(w).unwrap_or(8192));
        let height = a.get("height").and_then(Value::as_u64).and_then(|h| u32::try_from(h).ok());
        let output = s(a, "output");
        let from = usize_arg(a, "continue_from", 0);
        let total = tiles.len();
        let mut layers_state: Vec<Value> = prep.layer_states.iter().map(|(n, on)| json!({"name": n, "on": on})).collect();
        layers_state.sort_by(|x, y| x["name"].as_str().cmp(&y["name"].as_str()));
        let frame = |tiles: Vec<Value>, next: Option<usize>| {
            let mut v = json!({
                "document": doc.handle, "space": prep.target.name, "format": if png { "png" } else { "svg" },
                "window": preview::win_value(&prep.window), "extents": if prep.extents.is_empty() { Value::Null } else { preview::win_value(&prep.extents) },
                "total_tiles": total, "returned": tiles.len(), "offset": from, "tiles": tiles, "layers": layers_state,
                "y_axis": "SVG y runs down: x_svg = x - window.x0, y_svg = window.y1 - y",
            });
            if !prep.unknown_layers.is_empty() {
                v["warnings"] = json!([format!("no such layer: {}", prep.unknown_layers.join(", "))]);
            }
            if let Some(n) = next {
                v["truncated"] = json!(true);
                v["continue_from"] = json!(n);
                v["next_step"] = json!(format!("call again with continue_from: {n} for the next tiles (or pass output to write them to files)"));
            }
            v
        };
        // The answer is held to the rule whole (WHIQ item 26, rule 2): the fields around the tiles are measured first (the layer list
        // grows with the drawing; the paging fields at their longest), and each tile counts as it is sent, its whole entry with the
        // SVG's quotes escaped as JSON carries them (item 76: the raw SVG bytes were counted against the rule less a fixed 4,096, so a
        // page counted as fitting could pass the rule and have its SVGs cut).
        // (the agreed 4,096 stays free on top: the runtime adds `documents_touched` and the call's `warnings` after this — item 76 review)
        let around = frame(Vec::new(), Some(total)).to_string().len();
        let budget = preview::answer_budget(a, ctx).saturating_sub(around);
        ctx.stage("drawing tiles", u64::try_from(total).unwrap_or(0));
        let mut out = Vec::new();
        let mut extra = Vec::new();
        let mut used = 0usize;
        let mut next = None;
        // A layout is built whole for every tile: one that is over the limit is refused once for the call,
        // not once per tile.
        if !matches!(prep.target.space, Space::Model)
            && let Some(refused) = prep.refusal(&prep.census(&prep.window, None, ctx)?)
        {
            return Err(refused);
        }
        let mut each = || -> Result<(), ToolError> {
            for (k, (cr, win)) in tiles.iter().enumerate().skip(from) {
                ctx.check()?;
                let mut t = json!({"tile": cr, "window": preview::win_value(win)});
                // The objects the tile takes are picked once: the count and the build both use them.
                let picked = prep.pick(win, ctx)?;
                // Each tile is its own picture: counted before anything is drawn, and one that needs
                // more than a picture draws is refused (no picture, no file). With one picture asked
                // for that is the call's error; among several the tile's entry says so.
                let census = prep.census(win, Some(&picked), ctx)?;
                if let Some(refused) = prep.refusal(&census) {
                    if tiles.len() == 1 {
                        return Err(refused);
                    }
                    t["picture_made"] = json!(false);
                    t["refused"] = refused.to_value();
                    // Like any other entry it counts against the answer's size (when the tiles are
                    // answered, not written to files), with the comma between entries.
                    let size = t.to_string().len() + 1;
                    if output.is_none() {
                        if !out.is_empty() && used + size > budget {
                            next = Some(k);
                            break;
                        }
                        used += size;
                    }
                    out.push(t);
                    ctx.step(1);
                    continue;
                }
                let (bytes, mime, ext, info): (Vec<u8>, &str, &str, Value) = if png {
                    let (b, w, h, built) = preview::png_of(&prep, &picked, win, width, height, dark, ctx)?;
                    (b, "image/png", "png", merged(json!({"width": w, "height": h}), Some(prep.blocks_note(built, &census))))
                } else {
                    let list = prep.list_of(&picked, win, f64::from(width), ctx)?;
                    let (svg, n) = preview::svg_tile(&list, &prep.layers, win, f64::from(width), dark, ctx)?;
                    (svg.into_bytes(), "image/svg+xml", "svg", merged(json!({"primitives": n}), Some(prep.blocks_note(list.expanded, &census))))
                };
                if let Value::Object(o) = info {
                    for (kk, vv) in o {
                        t[kk] = vv;
                    }
                }
                t["bytes"] = json!(bytes.len());
                if let Some(o) = output {
                    let base = Path::new(o);
                    let name = if total == 1 {
                        base.with_extension(ext)
                    } else {
                        let stem = base.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| "preview".into());
                        base.with_file_name(format!("{stem}-c{}r{}.{ext}", cr[0], cr[1]))
                    };
                    // A stop during drawing ends the call: nothing is written.
                    ctx.check()?;
                    let p = ctx.resolve(&name.to_string_lossy(), Access::Write)?;
                    let kept = write_file(
                        &p,
                        &bytes,
                        WritePolicy { old_copies: ctx.settings.old_copies, overwrite: flag(a, "overwrite").unwrap_or(false) },
                    )?;
                    t["saved"] = saved_entry(ctx.roots(), &p, bytes.len(), ext, kept.as_ref());
                } else {
                    // Tiles go into the answer while they fit; the first always does (never cut inside one). A tile counts as it is
                    // sent: its entry as JSON (an SVG inside it, escaped) and a PNG in base64 beside it (item 26, C37: its raw bytes
                    // were counted, about 3/4 of what went).
                    if !png {
                        t["svg"] = json!(String::from_utf8_lossy(&bytes));
                    }
                    let sent = t.to_string().len() + 1 + if png { bytes.len().div_ceil(3) * 4 } else { 0 };
                    if !out.is_empty() && used + sent > budget {
                        next = Some(k);
                        break;
                    }
                    used += sent;
                    if png {
                        extra.push(json!({"type": "image", "mimeType": mime, "data": cadcraft_engine::cmd::file::base64_encode(&bytes)}));
                    }
                }
                out.push(t);
                ctx.step(1);
            }
            Ok(())
        };
        if let Err(e) = each() {
            let written: Vec<Value> = out.iter().filter_map(|t| t.get("saved").cloned()).collect();
            return Err(with_written(e, &written));
        }
        let mut v = frame(out, next);
        if output.is_none() && used > budget {
            // (one tile is what was sent: the grid suggested is at least 2 × 2)
            let k = ((used as f64 / budget.max(1) as f64).sqrt().ceil() as u64).max(2);
            v["hint"] = json!(format!(
                "a tile is {used} characters as sent, more than the {budget} the answer has room for: tiles: {{cols: {k}, rows: {k}}} (or a window) gives smaller ones"
            ));
        }
        Ok(Reply { value: v, extra, text: None, trim: false, markdown: None })
    }

    /// `save` as pdf, svg or png: a copy; the drawing stays on its file.
    fn export(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let path = need(a, "path", "{path: \"plan.pdf\"}")?.to_string();
        let i = self.target(a, "source", ctx)?;
        let doc = &self.docs.list[i];
        let d = doc.drawing()?;
        let fmt = s(a, "format")
            .map(str::to_ascii_lowercase)
            .or_else(|| Path::new(&path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()))
            .unwrap_or_default();
        let mut file = std::path::PathBuf::from(&path);
        if file.extension().is_none_or(|e| !e.to_string_lossy().eq_ignore_ascii_case(&fmt)) && !fmt.is_empty() {
            file.set_extension(&fmt);
        }
        let policy = WritePolicy { old_copies: ctx.settings.old_copies, overwrite: flag(a, "overwrite").unwrap_or(false) };
        let sw = preview::LayerSwitch::from_args(a);
        let switched;
        let d: &Drawing = if sw.is_empty() {
            d
        } else {
            switched = sw.apply(d).0;
            &switched
        };
        let mut saved = Vec::new();
        ctx.stage(&format!("writing {fmt}"), 0);
        match fmt.as_str() {
            "pdf" => {
                let mut o = Map::new();
                for k in ["paper", "landscape", "scale", "fit", "lineweights", "window", "center", "margins"] {
                    if let Some(v) = a.get(k).filter(|v| !v.is_null()) {
                        o.insert(k.into(), v.clone());
                    }
                }
                o.insert("title".into(), json!(doc.name()));
                let paper_given = o.contains_key("paper");
                let boxed = preview::boxed_blocks(d, a)?;
                if !boxed.is_empty() {
                    o.insert("blocks_as_boxes".into(), json!(boxed));
                }
                let mut space = Space::Model;
                match a.get("space") {
                    Some(Value::String(x)) if x.eq_ignore_ascii_case("all") || x.eq_ignore_ascii_case("paper") => {
                        if x.eq_ignore_ascii_case("all") {
                            o.insert("layouts".into(), json!("all"));
                        } else {
                            o.insert("layouts".into(), json!(d.layouts.iter().map(|l| l.name.clone()).collect::<Vec<_>>()));
                        }
                    }
                    Some(Value::String(x)) if !x.eq_ignore_ascii_case("model") => {
                        let t = preview::target(d, &json!({"space": x}))?;
                        space = t.space;
                    }
                    Some(Value::Array(list)) => {
                        o.insert("layouts".into(), Value::Array(list.clone()));
                    }
                    _ => {}
                }
                // (item 26 rule 4: the sheet a model-space PDF is made on is said, and whether it was the default; a layout prints on
                // its own page setup)
                let sheet_said = if o.contains_key("layouts") {
                    json!({"paper": "each layout's own page setup"})
                } else {
                    match cadcraft_io::pdf::page_for(d, &space, &cadcraft_io::PdfOptions::from_json(&Value::Object(o.clone()))) {
                        Ok(page) => {
                            let mut v = json!({"paper": page.paper, "landscape": page.landscape});
                            if !paper_given && matches!(space, Space::Model) {
                                v["paper_default_used"] =
                                    json!("model space without `paper`: Letter (ANSI A) landscape, or A4 landscape for a drawing in millimetres");
                            }
                            v
                        }
                        Err(_) => json!({}),
                    }
                };
                // Every sheet is counted before any is drawn; one over the limit and no file is made.
                let plotted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    cadcraft_io::plot_complete(d, &space, &Value::Object(o), preview::block_limit(), Some(ctx.cancel.clone()))
                }))
                .map_err(|_| ToolError::new(code::FAILED, "the PDF writer failed on this drawing", "try one layout, or a window"))?
                .map_err(|e| match ctx.check() {
                    // A stop ends the count (the plotter answers an error): say it was stopped.
                    Err(stopped) => stopped,
                    Ok(()) => ToolError::new(code::INVALID_ARGUMENT, e.to_string(), "check space, paper, scale, window and blocks_as_boxes"),
                })?;
                let plotted = match plotted {
                    cadcraft_io::Plot::Drawn(p) => p,
                    cadcraft_io::Plot::TooBig(sheets) => return Err(preview::pdf_refusal(&sheets, &boxed, preview::answer_budget(a, ctx))),
                };
                // A stop during drawing ends the call: nothing is written.
                ctx.check()?;
                let p = ctx.resolve(&file.to_string_lossy(), Access::Write)?;
                let kept = write_file(&p, &plotted.bytes, policy)?;
                let mut e =
                    merged(saved_entry(ctx.roots(), &p, plotted.bytes.len(), "pdf", kept.as_ref()), Some(preview::pdf_blocks_note(&plotted.blocks)));
                if let (Some(e), Some(s)) = (e.as_object_mut(), sheet_said.as_object()) {
                    e.extend(s.clone());
                }
                saved.push(e);
            }
            "svg" | "png" => {
                let sp = match a.get("space") {
                    None | Some(Value::Null) => vec![("Model".to_string(), Space::Model)],
                    other => read::spaces_named(d, other)?,
                };
                let many = sp.len() > 1;
                let mut each = || -> Result<(), ToolError> {
                    for (name, _) in &sp {
                        ctx.check()?;
                        let mut args = a.clone();
                        args["space"] = json!(name);
                        if let Some(o) = args.as_object_mut() {
                            for k in ["layers_off", "layers_on", "only_layers"] {
                                o.remove(k);
                            }
                        }
                        let prep = preview::prepare(d, &args, ctx)?;
                        // Counted before anything is drawn or any file is touched: a picture that needs
                        // more than one picture draws is refused (among several spaces, that space's
                        // entry says so and the others are still written).
                        let census = prep.census(&prep.window, None, ctx)?;
                        if let Some(refused) = prep.refusal(&census) {
                            if sp.len() == 1 {
                                return Err(refused);
                            }
                            let mut e = json!({"space": name, "picture_made": false, "refused": refused.to_value()});
                            e["written"] = json!(false);
                            saved.push(e);
                            continue;
                        }
                        let f = if many {
                            let stem = file.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| "drawing".into());
                            let safe: String = name.chars().map(|c| if c.is_alphanumeric() || "-_ ".contains(c) { c } else { '_' }).collect();
                            file.with_file_name(format!("{stem}-{safe}.{fmt}"))
                        } else {
                            file.clone()
                        };
                        let p = ctx.resolve(&f.to_string_lossy(), Access::Write)?;
                        let (kept, size, note) = if fmt == "svg" {
                            // Written as it is made (display list slice by slice) through the same
                            // atomic file write: a call that stops part way leaves nothing of it.
                            let wpx = f64::from(a.get("width").and_then(Value::as_u64).map_or(1600, |w| u32::try_from(w).unwrap_or(8192)));
                            let (kept, (size, built)) = write_file_with(&p, policy, |w| {
                                let r = prep.write_svg(w, &prep.window, wpx, ctx)?;
                                // A stop during drawing ends the call: nothing is written.
                                ctx.check()?;
                                Ok(r)
                            })?;
                            (kept, size, prep.blocks_note(built, &census))
                        } else {
                            // AGREED LIMIT (owner, 2026-11-28): an exported PNG is 2,400 px wide when no width is given (an SVG 1,600; the
                            // schema says both) — why: item 26 rule 4, "Defaults - agreed" — arbitrary by agreement.
                            let w = a.get("width").and_then(Value::as_u64).map_or(2400, |w| u32::try_from(w).unwrap_or(8192));
                            let (bytes, _, _, built) = preview::png(
                                &prep,
                                &prep.window,
                                w,
                                a.get("height").and_then(Value::as_u64).and_then(|h| u32::try_from(h).ok()),
                                false,
                                ctx,
                            )?;
                            {
                                ctx.check()?;
                                (write_file(&p, &bytes, policy)?, bytes.len(), prep.blocks_note(built, &census))
                            }
                        };
                        let mut e = merged(saved_entry(ctx.roots(), &p, size, &fmt, kept.as_ref()), Some(note));
                        e["space"] = json!(name);
                        // (item 26 rule 4: the width is said, and whether it was the default)
                        if a.get("width").is_none_or(Value::is_null) {
                            e["width_default_used"] = json!(if fmt == "svg" { 1600 } else { 2400 });
                        }
                        saved.push(e);
                    }
                    Ok(())
                };
                each().map_err(|e| with_written(e, &saved))?;
            }
            other => {
                return Err(ToolError::new(code::UNSUPPORTED, format!("CADCraft does not write `{other}` as a picture"), "use pdf, svg or png"));
            }
        }
        Ok(Reply::json(json!({"document": doc.handle, "format": fmt, "saved": saved, "note": "a copy: the drawing stays on its own file"})))
    }

    /// `save`: a drawing format (dwg, dxf, dwt) saves the drawing there, as AutoCAD's Save As; pdf, svg and png write a copy
    /// (`export`). The format is `format`, else the path's extension, else the drawing's own.
    fn save_any(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let ext = s(a, "path").and_then(|p| Path::new(p).extension()).map(|e| e.to_string_lossy().to_ascii_lowercase());
        let fmt = s(a, "format").map(str::to_ascii_lowercase).or(ext).unwrap_or_default();
        let given = |k: &str| a.get(k).is_some_and(|v| !v.is_null());
        match fmt.as_str() {
            "pdf" | "svg" | "png" => {
                if let Some(k) = ["version", "binary"].into_iter().find(|k| given(k)) {
                    return Err(ToolError::new(
                        code::INVALID_ARGUMENT,
                        format!("`{k}` is for a dwg or dxf save; a {fmt} has none"),
                        "leave it out; nothing was written",
                    ));
                }
                self.export(a, ctx)
            }
            "" | "dwg" | "dxf" | "dwt" => {
                // (a drawing file is the whole drawing: what only a picture or PDF reads is refused, not passed over — item 26 rule 1)
                const PICTURE_ONLY: &[&str] = &[
                    "space",
                    "window",
                    "layers_off",
                    "layers_on",
                    "only_layers",
                    "paper",
                    "landscape",
                    "scale",
                    "fit",
                    "lineweights",
                    "width",
                    "height",
                ];
                if let Some(k) = PICTURE_ONLY.iter().find(|k| given(k)) {
                    return Err(ToolError::new(
                        code::INVALID_ARGUMENT,
                        format!("`{k}` is for a pdf, svg or png; a drawing file is saved whole"),
                        "leave it out to save the drawing, or save as .pdf / .svg / .png for a picture; nothing was written",
                    ));
                }
                self.save(a, ctx)
            }
            other => Err(ToolError::new(
                code::UNSUPPORTED,
                format!("CADCraft does not save `{other}`"),
                "save as dwg, dxf or dwt (the drawing is on that file after) or pdf, svg or png (a copy)",
            )),
        }
    }

    fn save(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let i = self.target(a, "source", ctx)?;
        let caller = ctx.caller.clone().or_else(|| ctx.settings.author.clone());
        let doc = &mut self.docs.list[i];
        let mut path = match s(a, "path") {
            Some(p) => std::path::PathBuf::from(p),
            None => match doc.source.as_ref().and_then(|p| p.file_name()) {
                Some(n) => std::path::PathBuf::from(n),
                None => std::path::PathBuf::from(format!("{}.dwg", doc.name().trim_end_matches(".dwg").trim_end_matches(".dxf"))),
            },
        };
        if let Some(f) = s(a, "format").map(str::to_ascii_lowercase)
            && path.extension().is_none_or(|e| !e.to_string_lossy().eq_ignore_ascii_case(&f))
        {
            path.set_extension(&f);
        }
        let path = path.to_string_lossy().into_owned();
        let ext = Path::new(&path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if !["dwg", "dxf", "dwt"].contains(&ext.as_str()) {
            return Err(ToolError::new(
                code::INVALID_ARGUMENT,
                format!("`{path}` has no drawing extension"),
                "give a path ending .dwg, .dxf or .dwt (or `format`); pdf, svg and png write a copy",
            ));
        }
        // (item 26, C42: binary is DXF's; with DWG it was ignored without a word)
        if flag(a, "binary") == Some(true) && ext != "dxf" {
            return Err(ToolError::new(
                code::INVALID_ARGUMENT,
                format!("`binary` is for DXF only; this save is {ext}"),
                "leave binary out, or save as .dxf",
            ));
        }
        // a version the writer has not is refused before any file is touched or the drawing stamped
        if let Some(t) = a.get("version").filter(|v| !v.is_null()).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
            && cadcraft_io::Version::parse(&t).is_none()
        {
            return Err(ToolError::new(
                code::INVALID_ARGUMENT,
                format!("unknown version `{t}`"),
                "use 2000, 2004, 2007, 2010, 2013 or 2018; nothing was written",
            ));
        }
        let p = ctx.resolve(&path, Access::Write)?;
        let mut kept = None;
        if p.exists() && ctx.settings.old_copies && !flag(a, "overwrite").unwrap_or(false) {
            let old = old_name(&p)?;
            std::fs::rename(&p, &old).map_err(|e| io_error(&p, &e))?;
            kept = Some((p.clone(), old));
        }
        if let Some(c) = caller
            && let Ok(dr) = doc.session.doc_mut()
        {
            dr.header.set_str("LASTSAVEDBY", &c);
        }
        let text =
            p.to_str().ok_or_else(|| ToolError::new(code::INVALID_ARGUMENT, "the path is not valid Unicode", "use another file name"))?.to_string();
        let mut params = json!({"path": text});
        for k in ["version", "binary", "blocks_as_boxes"] {
            if let Some(v) = a.get(k).filter(|v| !v.is_null()) {
                params[k] = v.clone();
            }
        }
        // (WHIQ item 53, point 54) A file the drawing refers to that lies in this server's folders (an xref, an image or a data
        // link attached from a file the caller staged) is written as the path from the saved drawing to it, not as the full path
        // of this server's own folder; the open drawing keeps the full path (its references stay loaded from where they are).
        // (H3) Only a drawing that keeps such a path is touched, and a save that wrote it leaves it saved: the full paths put back
        // are the same drawing as the file (a save answered dirty: true, and close then refused "unsaved changes").
        let rewrite = doc.session.doc().is_ok_and(|d| {
            let mut any = false;
            each_kept_path(d, &mut |s| any |= ctx.roots().from_saved(s, &p).is_some());
            any
        });
        let mut full: Vec<Option<String>> = Vec::new();
        if rewrite && let Ok(dr) = doc.session.doc_mut() {
            kept_paths(dr, &mut |s| full.push(ctx.roots().from_saved(s, &p).map(|rel| std::mem::replace(s, rel))));
        }
        ctx.stage("saving", 0);
        let r = doc.session.execute("saveas", &params);
        if rewrite {
            let written = r.is_ok() && doc.session.state().is_ok_and(|st| !st.is_dirty());
            if let Ok(dr) = doc.session.doc_mut() {
                let mut was = full.into_iter();
                kept_paths(dr, &mut |s| {
                    if let Some(Some(old)) = was.next() {
                        *s = old;
                    }
                });
            }
            if written && let Ok(st) = doc.session.state_mut() {
                st.saved = st.doc.clone();
            }
        }
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                if let Some((p, old)) = &kept {
                    let _ = std::fs::rename(old, p);
                }
                return Err(engine_error(e));
            }
        };
        let bytes = r["bytes"].as_u64().unwrap_or(0);
        // The drawing now lives in the saved file (as after Save As).
        doc.source = Some(p.clone());
        doc.saves += 1;
        doc.format = ext.replace("dwt", "dwg");
        doc.version =
            r["version"].as_u64().and_then(|y| cadcraft_io::Version::parse(&y.to_string())).map(|v| v.code().to_string()).or(doc.version.clone());
        let mut v = doc.info(ctx.roots());
        let mut saved = saved_entry(ctx.roots(), &p, usize::try_from(bytes).unwrap_or(0), &ext, kept.as_ref());
        saved["version"] = r["version"].clone();
        // (item 26 rule 4: the version written is said, and whether it was the default — the drawing's own, a DWG at least 2004)
        if a.get("version").is_none_or(Value::is_null) {
            saved["version_default_used"] = json!(if ext == "dxf" {
                "the version of the file the drawing came from (2018 for a new drawing)"
            } else {
                "the version of the file the drawing came from (2018 for a new drawing), at least 2004"
            });
        }
        v["saved"] = json!([saved]);
        v["version"] = r["version"].clone();
        if r.get("blocks_as_boxes_note").is_some() {
            v["blocks_as_boxes_used"] = json!(false);
            v["blocks_as_boxes_note"] = json!(cadcraft_engine::BOXES_NOT_USED);
        }
        Ok(Reply::json(v))
    }
}

/// [`kept_paths`] without write access: what each path is, to know whether a save has any to write otherwise.
fn each_kept_path(d: &Drawing, f: &mut dyn FnMut(&str)) {
    let in_store = |st: &EntityStore, f: &mut dyn FnMut(&str)| {
        for e in st.iter() {
            match &e.kind {
                EntityKind::Image(i) => f(&i.path),
                EntityKind::Table(t) => {
                    if let Some(l) = &t.data_link {
                        f(&l.path);
                    }
                }
                _ => {}
            }
        }
    };
    in_store(&d.model, f);
    for l in &d.layouts {
        in_store(&l.entities, f);
    }
    for b in d.blocks.values() {
        if let Some(x) = &b.xref_path {
            f(x);
        }
        in_store(&b.entities, f);
    }
}

/// (WHIQ item 53, point 54) Every file path the drawing keeps — xref paths, image files, tables' data links — handed to `f` in
/// one fixed order; what `f` changes is put in the drawing (only the blocks and objects that hold a path are touched).
fn kept_paths(d: &mut Drawing, f: &mut dyn FnMut(&mut String)) {
    fn holds(k: &EntityKind) -> bool {
        match k {
            EntityKind::Image(_) => true,
            EntityKind::Table(t) => t.data_link.is_some(),
            _ => false,
        }
    }
    fn in_store(st: &mut EntityStore, f: &mut dyn FnMut(&mut String)) {
        let held: Vec<_> = st.iter().filter(|e| holds(&e.kind)).cloned().collect();
        for e in held {
            let mut n = (*e).clone();
            match &mut n.kind {
                EntityKind::Image(i) => f(&mut i.path),
                EntityKind::Table(t) => {
                    if let Some(l) = t.data_link.as_mut() {
                        f(&mut l.path);
                    }
                }
                _ => {}
            }
            st.replace(n);
        }
    }
    in_store(&mut d.model, f);
    for l in &mut d.layouts {
        in_store(&mut l.entities, f);
    }
    for b in d.blocks.values_mut() {
        if b.xref_path.is_none() && !b.entities.iter().any(|e| holds(&e.kind)) {
            continue;
        }
        let b = std::sync::Arc::make_mut(b);
        if let Some(x) = b.xref_path.as_mut() {
            f(x);
        }
        in_store(&mut b.entities, f);
    }
}

/// (item 29.9, owner D2 A) What a save of `doc` in its own format would drop: written in memory as a save would write it (the file's
/// format, the version a save gives it), read back and compared. None when nothing would be. A new drawing has no file to keep.
fn save_check(doc: &Doc, ctx: &Ctx) -> Result<Option<Value>, ToolError> {
    let fmt = match doc.format.as_str() {
        "dwg" | "dxf" => doc.format.clone(),
        _ => return Ok(None),
    };
    let d = doc.drawing()?;
    let name = format!("roundtrip.{fmt}");
    // What is compared is taken from each drawing in turn, and the copy read back is dropped
    // before the comparison: at no point are the open drawing, the written file, the copy
    // read back and their texts all held at once (C3: a 1.5-million-entity DXF went past
    // 6.9 GB this way).
    // four steps: read the drawing's model, write it, read the copy back, read the copy's model
    ctx.stage("checking what a save would drop", 4);
    let before = Modelled::of(d, ctx)?;
    ctx.step(1);
    // Test hook: a stop that arrives during the check.
    #[cfg(test)]
    if STOP_IN_SAVE_CHECK.with(std::cell::Cell::get) {
        ctx.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // the version a save without one writes (a DWG at least 2004)
    let version = Some(cadcraft_io::written_version(d, fmt == "dwg", None));
    let bytes = cadcraft_io::write_with(d, &name, &cadcraft_io::SaveOptions { version, binary: false })
        .map_err(|e| ToolError::new(code::FAILED, e.to_string(), "the drawing is open; a save in the other format may work"))?;
    let written = bytes.len();
    ctx.step(1);
    ctx.check()?;
    let back = cadcraft_io::read_limited(&bytes, &name, limits_for(written, ctx.settings.max_memory_bytes)).map_err(|e| {
        ToolError::new(code::FAILED, format!("the written {fmt} does not read back: {e}"), "the drawing is open; save it in the other format")
    })?;
    drop(bytes);
    ctx.step(1);
    ctx.check()?;
    let after = Modelled::of(&back, ctx)?;
    drop(back);
    ctx.step(1);
    let problems = before.problems(&after);
    Ok((!problems.is_empty()).then(|| json!(problems)))
}

#[cfg(test)]
thread_local! {
    static STOP_IN_SAVE_CHECK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a save check compares of a drawing: entities per space and type, layer, block and
/// layout counts, every text (plain), and the multiline texts of each space and named block as
/// written (contents with formatting codes, width, attachment, rotation; anonymous blocks are
/// dimension and table pictures, rebuilt on save). Texts are sorted, so a comparison is a merge.
struct Modelled {
    entities: BTreeMap<String, BTreeMap<String, usize>>,
    layers: usize,
    blocks: usize,
    layouts: usize,
    texts: Vec<String>,
    mtexts: Vec<String>,
}

impl Modelled {
    fn of(d: &Drawing, ctx: &Ctx) -> Result<Self, ToolError> {
        let (entities, _) = read::counts(d);
        let flt = read::Filter { layers: None, window: None, contains: None, exact: false, types: None, expand_blocks: false };
        let mut texts = read::text_values(d, &read::spaces(d), &flt, ctx)?;
        texts.sort_unstable();
        let mut mtexts = Vec::new();
        // (WHIQ item 53, point 54) What a loaded xref brought is the referenced drawing's, not this one's to save (the written
        // file holds the reference, and gets it all back when it is opened): its own objects and its blocks (`xref|name`) are
        // not compared — an open of a drawing with an xref that holds a block answered would_drop for that block.
        let own = |b: &&std::sync::Arc<cadcraft_engine::doc::Block>| !b.anonymous && b.xref_path.is_none() && !b.name.contains('|');
        let stores = read::spaces(d).into_iter().filter_map(|(_, sp)| d.space(&sp)).chain(d.blocks.values().filter(own).map(|b| &b.entities));
        for store in stores {
            for e in store.iter() {
                if let EntityKind::MText(t) = &e.kind {
                    mtexts.push(mtext_key(t));
                }
            }
        }
        mtexts.sort_unstable();
        Ok(Modelled {
            entities,
            layers: d.layers.len(),
            blocks: d.blocks.values().filter(|b| !b.anonymous && !b.name.contains('|')).count(),
            layouts: d.layouts.len(),
            texts,
            mtexts,
        })
    }

    fn problems(&self, after: &Modelled) -> Vec<Value> {
        let mut problems = Vec::new();
        for (space, c) in &self.entities {
            for (ty, n) in c {
                let m = after.entities.get(space).and_then(|x| x.get(ty)).copied().unwrap_or(0);
                if m != *n {
                    problems.push(json!({"what": "entities", "space": space, "type": ty, "before": n, "after": m}));
                }
            }
        }
        for (space, c) in &after.entities {
            for (ty, m) in c {
                if self.entities.get(space).and_then(|x| x.get(ty)).is_none() {
                    problems.push(json!({"what": "entities", "space": space, "type": ty, "before": 0, "after": m}));
                }
            }
        }
        for (what, x, y) in [("layers", self.layers, after.layers), ("blocks", self.blocks, after.blocks), ("layouts", self.layouts, after.layouts)] {
            if x != y {
                problems.push(json!({"what": what, "before": x, "after": y}));
            }
        }
        if self.texts != after.texts {
            // AGREED LIMIT (owner, 2026-11-28): 20 lost-text examples, 5 changed-MTEXT examples, each MTEXT's contents cut at 300
            // characters — the roundtrip's examples, with the totals and a note saying so — why: item 26 rule 3 (examples of a check,
            // the counts are whole) — arbitrary by agreement. [C21]
            let lost = only_in(&self.texts, &after.texts, usize::MAX);
            let mut p = json!({"what": "texts", "before": self.texts.len(), "after": after.texts.len(), "lost": lost.len(), "lost_examples": lost.iter().take(20).collect::<Vec<_>>()});
            if lost.len() > 20 {
                p["note"] = json!(format!("the first 20 of the {} texts lost are shown", lost.len()));
            }
            problems.push(p);
        }
        if self.mtexts != after.mtexts {
            let lost = only_in(&self.mtexts, &after.mtexts, usize::MAX);
            let changed: Vec<Value> = lost.iter().take(5).map(|k| mtext_example(k)).collect();
            let shown = if lost.len() > 5 { format!("; the first 5 of the {} are shown", lost.len()) } else { String::new() };
            problems.push(json!({"what": "mtext", "before": self.mtexts.len(), "after": after.mtexts.len(), "changed": lost.len(),
                "examples": changed, "note": format!("multiline texts whose contents (formatting codes included), width, attachment or rotation changed{shown}; an example's contents are cut at 300 characters (contents_cut says so)")}));
        }
        problems
    }
}

/// The items of sorted `a` that sorted `b` does not hold (counting repeats), at most `limit`.
/// A merge, so a drawing with a million texts compares in one pass.
fn only_in<'a>(a: &'a [String], b: &[String], limit: usize) -> Vec<&'a String> {
    let mut out = Vec::new();
    let mut j = 0;
    for x in a {
        while b.get(j).is_some_and(|y| y < x) {
            j += 1;
        }
        if b.get(j) == Some(x) {
            j += 1;
        } else {
            out.push(x);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// Separates the fields of an MTEXT key (a character no contents hold: control characters other
/// than tab and line feed are dropped on write).
const KEY_SEP: char = '\u{1f}';

/// A multiline text as written: contents with its formatting codes, width, attachment and
/// rotation (in [0, 2π) and rounded to 1e-9: DWG stores the direction, not the angle).
fn mtext_key(t: &cadcraft_engine::doc::MText) -> String {
    let r = |v: f64| if v.is_finite() { (v * 1e9).round() / 1e9 } else { 0.0 };
    let turn = std::f64::consts::TAU;
    let a = if t.rotation.is_finite() { t.rotation.rem_euclid(turn) } else { 0.0 };
    let a = if turn - a < 1e-9 { 0.0 } else { a };
    format!("{}{KEY_SEP}{}{KEY_SEP}{}{KEY_SEP}{}", t.contents, r(t.width), t.attach, r(a))
}

fn mtext_example(key: &str) -> Value {
    let mut it = key.split(KEY_SEP);
    let full = it.next().unwrap_or_default();
    let contents: String = full.chars().take(300).collect();
    let (width, attach, rotation) = (it.next().unwrap_or_default(), it.next().unwrap_or_default(), it.next().unwrap_or_default());
    let mut v = json!({"contents": contents, "width": width.parse::<f64>().ok(), "attach": attach.parse::<u8>().ok(), "rotation": rotation.parse::<f64>().ok()});
    if full.chars().count() > 300 {
        v["contents_cut"] = json!(true);
    }
    v
}

/// A call that writes several files and fails part way: the error lists the files already
/// written (`files_written`, as `saved` lists them) and says so, as they stay on disk.
/// `v` (an object) with the fields of `note` (the block-expansion cap report, when there is one).
fn merged(mut v: Value, note: Option<Value>) -> Value {
    if let (Some(o), Some(Value::Object(n))) = (v.as_object_mut(), note) {
        o.extend(n);
    }
    v
}

fn with_written(e: ToolError, written: &[Value]) -> ToolError {
    if written.is_empty() {
        return e;
    }
    let n = written.len();
    let reason = format!("{} ({n} file{} written before it, listed in files_written)", e.reason, if n == 1 { " was" } else { "s were" });
    ToolError { reason, ..e }.with("files_written", json!(written))
}

/// Commands `execute` and `batch` refuse: they open, close or save documents, which the server's own tools do
/// inside the roots.
const REFUSED: &[&str] =
    &["open", "new", "qnew", "close", "closeall", "quit", "exit", "qsave", "save", "saveas", "document.switch", "recover", "partialopen"];

/// The commands that read a file their params name, with those params (`_meta["whiq/files"].commands` of execute and batch: the
/// platform stages each such file where this server may read it — item 29.9, blind review: `xattach {path}` was never staged).
/// Taken from each command's parameter docs, under its id and its aliases; a command that writes files, or does what the tools
/// do, is not one.
/// (point 162) The commands that only read: they change neither the drawing nor a file — the queries (inquiry, lists, inspections,
/// measurements, variables) and the selection, as AutoCAD's own inquiry commands are. Not the view moves (zoom, pan, view
/// changes: the view is the drawing's, saved with it), FIND (it replaces), COUNT (it can highlight and insert a table) or TIME. A
/// command line (`text`) is never one of these: it can run anything. The platform lets a planning chat and its read-only advisor run
/// them (`whiq/reads_when`).
pub const READ_COMMANDS: &[&str] = &[
    // queries
    "view.get", "qselect.info", "blocks.list", "blocks.dynamic", "blocks.reference", "blocks.reference.grips", "groups.list",
    "layerstate.list", "layout.list", "style.list", "dimstyle.list", "layer", "dist", "id", "list", "area", "status",
    "drawing.inspect", "entities", "shapes", "usage", "loops", "texts", "countlist", "massprop", "getvar", "sysvars", "measuregeom",
    "radius.measure", "angle.measure", "volume.measure", "cal", "constraints.inspect", "constraints.dof", "document.bytes",
    "properties",
    // the selection
    "select", "selectall", "ai_deselect", "qselect", "selectsimilar", "copyclip",
];

fn file_reading_commands() -> Value {
    const KEYS: &[&str] = &["path", "file", "filename", "patternFile"];
    // A parameter named in the docs before the answer (`→`): not a type word (`file?: path`), a quoted value (`"path"`) or a
    // drawing object (`path (handle)`).
    let names = |doc: &str| -> Vec<&'static str> {
        let doc = doc.split('→').next().unwrap_or_default();
        KEYS.iter()
            .copied()
            .filter(|k| {
                doc.match_indices(k).any(|(i, _)| {
                    let (head, tail) = (&doc[..i], &doc[i + k.len()..]);
                    let word = head.chars().next_back().is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '"')
                        && tail.chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '"');
                    word && !head.ends_with(": ") && !tail.starts_with(" (handle)")
                })
            })
            .collect()
    };
    let mut m = Map::new();
    for c in cadcraft_engine::command_specs() {
        if REFUSED.contains(&c.id) || writes_files(c.id) {
            continue;
        }
        let keys = names(c.params);
        if keys.is_empty() {
            continue;
        }
        for id in std::iter::once(c.id).chain(c.aliases.iter().copied()) {
            m.insert(id.to_string(), json!(keys));
        }
    }
    Value::Object(m)
}

/// [`Session::command_gate`] while a caller's commands run: the commands of [`REFUSED`], however they are reached.
fn refused_here(id: &str) -> Option<String> {
    REFUSED
        .contains(&id.to_ascii_lowercase().as_str())
        .then(|| format!("`{id}` is not run as a command here: use the tools open, new, save and close"))
}

/// Argument names that hold file paths, and the commands whose paths are written.
const PATH_KEYS: &[&str] = &["path", "file", "filename", "output", "dir", "folder"];
fn writes_files(cmd: &str) -> bool {
    let c = cmd.to_ascii_lowercase();
    [
        "wblock",
        "dataextraction",
        "eattext",
        "plot",
        "publish",
        "export",
        "dxfout",
        "pdf",
        "png",
        "svg",
        "saveas",
        "layout.saveas",
        "mlstyle.save",
        "layerstate.export",
        "stlout",
        "wmfout",
        "bmpout",
        "jpgout",
        "tifout",
        "psout",
        "acisout",
        "etransmit",
        "archive",
    ]
    .iter()
    .any(|w| c.starts_with(w) || c.ends_with("out") || c.contains("export"))
}

/// Paths in a command's parameters, resolved inside the roots (absolute afterwards).
fn confine_paths(cmd: &str, params: &mut Value, ctx: &Ctx, host: Option<&str>) -> Result<(), ToolError> {
    // (a command that loads and saves, STYLESMANAGER: its save writes the path)
    let saves = params.get("action").and_then(Value::as_str).is_some_and(|a| a.eq_ignore_ascii_case("save") || a.eq_ignore_ascii_case("export"));
    let access = if writes_files(cmd) || saves { Access::Write } else { Access::Read };
    // (WHIQ item 53, H3) -XREF Path: a relative path is the path from the drawing's own folder, as AutoCAD reads a reference's
    // path (`..\refs\site.dwg`; it was read from the roots and refused outside_root). A drawing with no file yet reads it from the
    // roots, as every other name.
    let from_drawing = matches!(cmd.to_ascii_lowercase().as_str(), "-xref" | "-xr")
        && params.get("option").and_then(Value::as_str).is_some_and(|o| matches!(o.trim().to_ascii_lowercase().as_str(), "path" | "p"));
    let base = host.filter(|_| from_drawing).and_then(|h| Path::new(h).parent().map(Path::to_path_buf));
    if let Some(o) = params.as_object_mut() {
        for (k, v) in o.iter_mut() {
            if PATH_KEYS.contains(&k.to_ascii_lowercase().as_str())
                && let Some(p) = v.as_str()
            {
                let rel = if cfg!(windows) { p.trim().to_string() } else { p.trim().replace('\\', "/") };
                let p = match &base {
                    Some(b) if Path::new(&rel).is_relative() => b.join(&rel).to_string_lossy().into_owned(),
                    _ => p.to_string(),
                };
                let r = ctx.resolve(&p, access)?;
                *v = json!(r.to_string_lossy());
            }
        }
    }
    Ok(())
}

/// One command of `execute` or `batch` as (command id, params), or a command-line text.
enum Step {
    Cmd(String, Value),
    Line(String),
}

/// One command of `execute` or `batch`: `{command, params}` or `{text}` (a command line). (Item 29.9: the shorthands that named a
/// command a second time are gone, S8; the two that did more are the commands `attedit {block}` and `blocks.delete`.)
fn step_of(op: &Value) -> Result<Step, ToolError> {
    let shape = || {
        ToolError::new(
            code::INVALID_ARGUMENT,
            "each command is {command, params} or {text}",
            "e.g. {\"command\": \"line\", \"params\": {\"points\": [[0, 0], [10, 0]]}} or {\"text\": \"circle 0,0 5\"}; list_commands names the commands",
        )
    };
    let o = op.as_object().ok_or_else(shape)?;
    // (item 26 blind review, rule 1: a command's own fields are checked as the tool's arguments are)
    for k in ["command", "text"] {
        if let Some(v) = o.get(k).filter(|v| !v.is_null() && !v.is_string()) {
            return Err(ToolError::new(
                code::INVALID_ARGUMENT,
                format!("`{k}` takes a text, and {v} was sent"),
                "send it as text (list_commands names the commands)",
            ));
        }
    }
    let (allowed, step): (&[&str], Step) = match (o.get("command").and_then(Value::as_str), o.get("text").and_then(Value::as_str)) {
        (Some(c), None) => {
            let p = match o.get("params") {
                None | Some(Value::Null) => json!({}),
                Some(p) if p.is_object() => p.clone(),
                Some(p) => {
                    return Err(ToolError::new(
                        code::INVALID_ARGUMENT,
                        format!("`params` takes an object, and {p} was sent"),
                        "send the command's parameters as {name: value}",
                    ));
                }
            };
            (&["command", "params"], Step::Cmd(c.to_string(), p))
        }
        (None, Some(t)) => (&["text"], Step::Line(t.to_string())),
        _ => return Err(shape()),
    };
    if let Some(k) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(ToolError::new(
            code::INVALID_ARGUMENT,
            format!("`{k}` is not part of a command (only {})", allowed.join(" and ")),
            "put the command's arguments in `params`",
        ));
    }
    Ok(step)
}

impl Engine {
    /// `execute`: one command, or one command line.
    fn execute(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let mut op = serde_json::Map::new();
        for k in ["command", "params", "text"] {
            if let Some(v) = a.get(k).filter(|v| !v.is_null()) {
                op.insert(k.into(), v.clone());
            }
        }
        self.run_commands(a, &[Value::Object(op)], false, true, ctx)
    }

    /// `batch`: many commands, all or nothing unless keepGoing.
    fn batch(&mut self, a: &Value, ctx: &Ctx) -> Result<Reply, ToolError> {
        let commands = a.get("commands").and_then(Value::as_array).filter(|c| !c.is_empty()).cloned().ok_or_else(|| {
            ToolError::new(
                code::INVALID_ARGUMENT,
                "batch needs `commands`: a list of commands",
                "e.g. {\"commands\": [{\"command\": \"layer.new\", \"params\": {\"name\": \"WALLS\"}}, {\"command\": \"line\", \"params\": {\"points\": [[0, 0], [10, 0]]}}]}",
            )
        })?;
        self.run_commands(a, &commands, flag(a, "keepGoing").unwrap_or(false), false, ctx)
    }

    fn run_commands(&mut self, a: &Value, all: &[Value], keep_going: bool, one: bool, ctx: &Ctx) -> Result<Reply, ToolError> {
        let i = self.docs.index(a)?;
        self.docs.list[i].session.state().map_err(engine_error)?;
        ctx.stage("editing", u64::try_from(all.len()).unwrap_or(0));
        let before = self.call.insert(Before::of(&self.docs.list[i]));
        let known: Vec<u64> = before.docs.iter().map(|st| st.uid).collect();
        // The commands the tools do (open, new, save, close) do not start however a command is reached: a command line, a script,
        // AutoLISP's `command` (WHIQ item 29.9). Only while the caller's commands run: save itself runs SAVEAS.
        let doc = &mut self.docs.list[i];
        doc.session.command_gate = Some(refused_here);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| edit_ops(doc, before, all, !keep_going, one, ctx)));
        doc.session.command_gate = None;
        let r = r.unwrap_or_else(|p| std::panic::resume_unwind(p));
        self.call = None;
        if r.is_ok() {
            self.adopt_opened(i, &known);
        }
        r
    }

    /// A drawing a command opened beside the document's own (COMPAREEXPORT makes one) becomes a document of its own, the active one,
    /// as AutoCAD makes it current; the document keeps its drawing. (WHIQ item 29.9: it stayed inside the document, which then showed,
    /// saved and rendered the new drawing in its place.)
    fn adopt_opened(&mut self, i: usize, known: &[u64]) {
        let session = &mut self.docs.list[i].session;
        let Some(own) = session.docs.iter().position(|st| known.contains(&st.uid)) else { return };
        let own_uid = session.docs[own].uid;
        let mut opened = Vec::new();
        let mut k = 0;
        while k < session.docs.len() {
            if known.contains(&session.docs[k].uid) {
                k += 1;
            } else {
                opened.push(session.docs.remove(k));
            }
        }
        session.active = session.docs.iter().position(|st| st.uid == own_uid).unwrap_or(0);
        session.bump_doc_epoch();
        for st in opened {
            let mut s = Session::empty();
            s.docs.push(st);
            self.docs.add(s, None, "new", None, 0);
        }
    }

    /// After a call panicked: the `execute` or `batch` it interrupted is undone whole, so the drawing (and what
    /// is published and auto-saved after the panic) is as it was before the call. Returns whether
    /// there was one.
    pub fn undo_interrupted_call(&mut self) -> bool {
        let Some(before) = self.call.take() else { return false };
        let Some(doc) = self.docs.list.iter_mut().find(|d| d.uid == before.uid) else { return false };
        rollback(doc, &before);
        true
    }
}

/// The commands of `execute` (`one`) or `batch` on `doc`; `before` is the document as it was before the call.
fn edit_ops(doc: &mut Doc, before: &Before, all: &[Value], atomic: bool, one: bool, ctx: &Ctx) -> Result<Reply, ToolError> {
    let mut results = Vec::new();
    let mut failed_at = None;
    // A command that writes a picture (plot, export, publish, pdfbook, preview) draws it complete or
    // writes nothing, as the picture tools do.
    doc.session.complete_pictures = Some(cadcraft_engine::PictureRule { limit: preview::block_limit(), cancel: Some(ctx.cancel.clone()) });
    let label = |op: &Value| op.get("command").or(op.get("text")).cloned().unwrap_or(Value::Null);
    for (k, op) in all.iter().enumerate() {
        if ctx.cancelled() {
            rollback(doc, before);
            return Err(ToolError::new(
                code::CANCELLED,
                if one { "stopped as asked".to_string() } else { format!("stopped as asked before command {k}") },
                "the drawing is as it was before the call",
            )
            .with("rolled_back", json!(true)));
        }
        // With keepGoing each command is all or nothing on its own: one that fails part way (a
        // script of several lines) is undone whole. A command line typed into a command an earlier
        // one left waiting is that command's input: the command keeps its own undo (it ends
        // restored on an error).
        let op_before = (!atomic && doc.session.running.is_none()).then(|| Before::of(doc));
        let outcome = (|| -> Result<Value, ToolError> {
            let step = step_of(op)?;
            let run = |s: &mut Session, id: &str, mut p: Value| -> Result<Value, ToolError> {
                if REFUSED.contains(&id.to_ascii_lowercase().as_str()) {
                    return Err(ToolError::new(
                        code::UNSUPPORTED,
                        format!("`{id}` is not run as a command here"),
                        "use the tools open, new, save and close",
                    ));
                }
                if cadcraft_engine::find_command(id).is_none() {
                    let ids: Vec<&str> = cadcraft_engine::command_specs().iter().map(|c| c.id).collect();
                    return Err(ToolError::new(
                        code::NOT_FOUND,
                        format!("unknown command `{id}`"),
                        "list_commands names every command and its parameters",
                    )
                    .with("closest", json!(super::contract::closest(id, ids, super::contract::CLOSEST))));
                }
                // (item 64.1: a param the command's doc does not name is refused; it was dropped without a word)
                cadcraft_engine::cmd::check_params(id, &p)
                    .map_err(|m| ToolError::new(code::INVALID_ARGUMENT, m, "list_commands {query: the command} names its params"))?;
                confine_paths(id, &mut p, ctx, s.state().ok().and_then(|st| st.path.clone()).as_deref())?;
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.execute(id, &p)))
                    .map_err(|_| {
                        ToolError::new(code::INTERNAL, format!("`{id}` failed inside the engine"), "the drawing was restored; check the parameters")
                    })?
                    .map_err(engine_error)
            };
            match step {
                Step::Cmd(id, p) => run(&mut doc.session, &id, p),
                Step::Line(text) => {
                    let s = &mut doc.session;
                    let (r, output) = s.captured(|s| if text.contains('\n') { s.script(&text) } else { s.cmdline(&text) });
                    r.map_err(engine_error)?;
                    Ok(json!({"output": output, "prompt": s.prompt_text(), "running": s.running.as_ref().map(|r| r.id.clone())}))
                }
            }
        })();
        // (WHIQ item 53, owner 2026-12-05) What a command answers names its files by the paths in this server's folders, never the folders.
        let outcome = outcome
            .map(|mut v| {
                ctx.roots().hide_value(&mut v);
                v
            })
            .map_err(|e| ToolError { reason: ctx.roots().hide(&e.reason), next_step: ctx.roots().hide(&e.next_step), ..e });
        ctx.step(1);
        match outcome {
            Ok(v) => results.push(json!({"index": k, "op": label(op), "ok": true, "result": v})),
            Err(e) => {
                let mut r = json!({"index": k, "op": label(op), "ok": false, "error": e.to_value()});
                if atomic {
                    results.push(r);
                    failed_at = Some((k, e));
                    break;
                }
                if let Some(b) = &op_before {
                    rollback(doc, b);
                    r["rolled_back"] = json!(true);
                    r["error"]["next_step"] = json!(format!("{} — nothing of this command was applied; send it again (fixed)", e.next_step));
                }
                results.push(r);
            }
        }
    }
    // A command left waiting for input (a command line that did not finish it) is ended.
    if doc.session.running.is_some() {
        doc.session.cancel();
    }
    if let Some((k, e)) = failed_at {
        rollback(doc, before);
        if one {
            // one command: its own error, nothing of it kept
            return Err(ToolError { next_step: format!("{} — nothing of it was applied", e.next_step), ..e }.with("rolled_back", json!(true)));
        }
        return Err(ToolError::new(
            e.code.as_str(),
            format!("command {k} failed: {}", e.reason),
            format!(
                "{} — nothing of this call was applied; send it again with that command fixed, or with keepGoing: true to keep the others",
                e.next_step
            ),
        )
        .with("failed_at", json!(k))
        .with("rolled_back", json!(true))
        .with("results", json!(results)));
    }
    let mut v = doc.info(ctx.roots());
    v["entities"] = json!(doc.drawing()?.entity_count());
    if one {
        v["result"] = results.pop().map(|mut r| r["result"].take()).unwrap_or(Value::Null);
        return Ok(Reply::json(v));
    }
    let ok = results.iter().filter(|r| r["ok"] == true).count();
    v["applied"] = json!(ok);
    v["failed"] = json!(results.len() - ok);
    // (item 26 blind review: the commands that failed are listed on their own, with their index and reason — in a long call they were past
    // the 25 results shown and only in the file)
    let failed: Vec<Value> = results
        .iter()
        .enumerate()
        .filter(|(_, r)| r["ok"] != true)
        .map(|(k, r)| json!({"index": k, "op": r["op"], "error": r.get("error").cloned().unwrap_or(Value::Null)}))
        .collect();
    v["results"] = json!(results);
    if failed.is_empty() {
        v["next_step"] = json!("save to keep the changes; render to look at them");
    } else {
        v["next_step"] = json!(format!(
            "{} command(s) failed (failed_commands names them and why) and the others were kept: fix and send those again, then save",
            failed.len()
        ));
        v["failed_commands"] = json!(failed);
    }
    Ok(Reply::json(v))
}

/// A document's session as it was at one point of an `execute` or `batch` call: its drawings, each with its
/// undo and redo history, selection, space, views and Block Editor, and which one is active.
struct Before {
    uid: u64,
    docs: Vec<cadcraft_engine::DocState>,
    active: usize,
}

impl Before {
    fn of(doc: &Doc) -> Self {
        Before { uid: doc.uid, docs: doc.session.docs.clone(), active: doc.session.active }
    }
}

/// Put `doc` back as it was at `before`. A command the call left waiting for input is ended first.
fn rollback(doc: &mut Doc, before: &Before) {
    if doc.session.running.is_some() {
        doc.session.cancel();
    }
    doc.session.docs.clone_from(&before.docs);
    doc.session.active = before.active;
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::super::docs::Settings;
    use super::super::files::Roots;
    use super::*;

    fn ctx(write: Option<PathBuf>, old_copies: bool) -> Ctx {
        Ctx::new(Settings { roots: Roots { read: None, write, write_as: None }, old_copies, ..Settings::default() })
    }

    fn engine() -> (Engine, Ctx) {
        let mut e = Engine::default();
        let c = ctx(None, true);
        e.call("new", &json!({}), &c).unwrap();
        (e, c)
    }

    fn state(e: &Engine) -> &cadcraft_engine::DocState {
        e.docs.list[0].session.state().unwrap()
    }

    /// (point 162) The calls that only read are declared for the platform (its Plan mode and read-only advisor): a close without
    /// `discard`, an execute of a query or of the selection — and each declared command, run as an agent runs it on a saved drawing
    /// with a line, a circle, a closed polyline, text and a layer, leaves the drawing as saved (the same drawing, nothing unsaved).
    #[test]
    fn the_calls_that_only_read_are_declared_and_change_nothing() {
        let defs = definitions();
        let def = |n: &str| defs.iter().find(|t| t["name"] == n).cloned().unwrap();
        let rc = json!(READ_COMMANDS);
        assert_eq!(def("execute")["_meta"]["whiq/reads_when"], json!({"command": rc, "text": [null]}));
        assert_eq!(def("batch")["_meta"]["whiq/reads_when"], json!({"commands[].command": rc, "commands[].text": [null]}));
        assert_eq!(def("close")["_meta"]["whiq/writes_when"], json!(["discard"]));
        assert!(def("save").get("_meta").and_then(|m| m.get("whiq/reads_when")).is_none());
        assert!(def("execute")["_meta"].get("whiq/writes_when").is_none());
        let dir = std::env::temp_dir().join(format!("cc-reads-162-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({"metric": true}), &c).unwrap();
        let ex = |e: &mut Engine, cmd: &str, p: Value| e.call("execute", &json!({"command": cmd, "params": p}), &c).map(|r| r.value);
        let line = ex(&mut e, "line", json!({"points": [[0, 0], [100, 0]]})).unwrap();
        let handle = line["result"]["handles"][0].as_str().unwrap_or_else(|| panic!("{line}")).to_string();
        ex(&mut e, "circle", json!({"center": [50, 50], "radius": 10})).unwrap();
        ex(&mut e, "pline", json!({"points": [[0, 0], [10, 0], [10, 10], [0, 10]], "closed": true})).unwrap();
        ex(&mut e, "text", json!({"at": [0, 20], "text": "Alpha", "height": 2.5})).unwrap();
        ex(&mut e, "layer.new", json!({"name": "Walls"})).unwrap();
        // as saved (this test build writes no drawing file): what a save leaves
        let st = e.docs.list[0].session.state_mut().unwrap();
        st.saved = st.drawing().clone();
        assert!(!e.docs.list[0].dirty());
        let before = e.docs.list[0].session.state().unwrap().drawing().clone();
        let params = |cmd: &str| -> Value {
            match cmd {
                "dist" => json!({"p1": [0, 0], "p2": [3, 4]}),
                "id" => json!({"at": [1, 1]}),
                "area" => json!({"points": [[0, 0], [10, 0], [10, 10]]}),
                "getvar" => json!({"name": "LTSCALE"}),
                "measuregeom" => json!({"mode": "distance", "p1": [0, 0], "p2": [3, 4]}),
                "angle.measure" => json!({"vertex": [0, 0], "p1": [1, 0], "p2": [0, 1]}),
                "volume.measure" => json!({"points": [[0, 0], [10, 0], [10, 10]], "height": 2}),
                "cal" => json!({"expr": "(3+4)*2"}),
                "list" | "properties" | "massprop" | "constraints.dof" => json!({"handles": [handle]}),
                "radius.measure" => json!({"handle": handle}),
                "select" => json!({"handles": [handle]}),
                "qselect" => json!({"type": "Line"}),
                _ => json!({}),
            }
        };
        let mut failed = Vec::new();
        for cmd in READ_COMMANDS {
            if let Err(err) = ex(&mut e, cmd, params(cmd)) {
                failed.push(format!("{cmd}: {}", err.reason));
            }
            let st = e.docs.list[0].session.state().unwrap();
            assert!(Arc::ptr_eq(st.drawing(), &before) && !st.is_dirty(), "{cmd} changed the drawing");
        }
        assert!(failed.len() * 10 <= READ_COMMANDS.len() * 2, "{failed:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn labels(e: &Engine) -> Vec<String> {
        state(e).undo.iter().map(|u| u.label.clone()).collect()
    }

    fn batch(e: &mut Engine, c: &Ctx, args: Value) -> Result<Value, ToolError> {
        e.call("batch", &args, c).map(|r| r.value)
    }

    fn made(r: &Value, k: usize) -> String {
        let x = &r["results"][k]["result"];
        x["handle"].as_str().or_else(|| x["handles"][0].as_str()).unwrap_or_else(|| panic!("no handle in {r}")).to_string()
    }

    fn scratch(tag: &str) -> PathBuf {
        // A folder of its own per call: tests run side by side and delete their folder when done.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("cadcraft-whiq-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A failed atomic call leaves the undo and redo history exactly as it was, even when an
    /// `undo` op in it moved steps before another op recorded a new one.
    #[test]
    fn a_failed_atomic_call_keeps_the_history_as_it_was() {
        let (mut e, c) = engine();
        let circle = json!({"command": "circle", "params": {"center": [0, 0], "radius": 1}});
        batch(&mut e, &c, json!({"commands": [circle, circle]})).unwrap();
        batch(&mut e, &c, json!({"commands": [{"command": "undo"}]})).unwrap();
        let (doc, undo, redo) = (state(&e).doc.clone(), labels(&e), state(&e).redo.len());
        let err = batch(
            &mut e,
            &c,
            json!({"commands": [{"command": "undo"}, {"command": "line", "params": {"points": [[0, 0], [5, 5]]}}, {"command": "no-such-command"}]}),
        )
        .unwrap_err();
        assert!(err.next_step.contains("nothing of this call was applied"), "{}", err.next_step);
        assert!(Arc::ptr_eq(&state(&e).doc, &doc));
        assert_eq!(labels(&e), undo);
        assert_eq!(state(&e).redo.len(), redo);
        assert!(e.call.is_none());
    }

    /// With keepGoing a command that makes several changes and fails part way (a script of several
    /// lines) keeps none of them; the commands that worked are kept.
    #[test]
    fn an_operation_that_fails_part_way_keeps_none_of_it() {
        let (mut e, c) = engine();
        let (count, undo) = (state(&e).doc.entity_count(), labels(&e));
        let script = "circle {\"center\": [0, 0], \"radius\": 1}\nno-such-command";
        let r = batch(
            &mut e,
            &c,
            json!({"keepGoing": true, "commands": [{"text": script}, {"command": "line", "params": {"points": [[0, 0], [5, 5]]}}]}),
        )
        .unwrap();
        assert_eq!((r["applied"].as_u64(), r["failed"].as_u64()), (Some(1), Some(1)), "{r}");
        assert_eq!(r["results"][0]["rolled_back"], true, "{r}");
        assert!(r["results"][0]["error"]["next_step"].as_str().unwrap().contains("nothing of this command was applied"), "{r}");
        assert_eq!(state(&e).doc.entity_count(), count + 1, "the script's circle is gone, the line stays");
        assert_eq!(labels(&e), [undo, vec!["Line".to_string()]].concat());
        assert!(e.docs.list[0].session.running.is_none());
    }

    /// attedit by block name, which sets every reference of the block, and fails on the second
    /// reference keeps the first one's change neither (one command: all of it or none).
    #[test]
    fn attedit_by_block_that_fails_on_its_second_reference_keeps_none_of_it() {
        let (mut e, c) = engine();
        let r = batch(
            &mut e,
            &c,
            json!({"commands": [
                {"command": "line", "params": {"points": [[0, 0], [10, 0]]}},
                {"command": "attdef", "params": {"tag": "NO", "prompt": "Number", "default": "1", "at": [0, 5], "height": 1}}
            ]}),
        )
        .unwrap();
        let (l, t) = (made(&r, 0), made(&r, 1));
        let r = batch(
            &mut e,
            &c,
            json!({"commands": [
                {"command": "block", "params": {"name": "B", "base": [0, 0], "handles": [l, t], "keep": "delete"}},
                {"command": "insert", "params": {"name": "B", "at": [100, 0]}},
                {"command": "insert", "params": {"name": "B", "at": [0, 50]}}
            ]}),
        )
        .unwrap();
        let a = made(&r, 1);
        // While reference A is edited in place, only its working set may change: the attribute
        // edit of the other reference is refused after A's has been made.
        batch(&mut e, &c, json!({"commands": [{"command": "refedit", "params": {"handle": a}}]})).unwrap();
        let (doc, undo) = (state(&e).doc.clone(), labels(&e));
        let r = batch(&mut e, &c, json!({"keepGoing": true, "commands": [{"command": "attedit", "params": {"block": "B", "values": {"NO": "2"}}}]}))
            .unwrap();
        assert_eq!(r["failed"], 1, "{r}");
        assert_eq!(r["results"][0]["rolled_back"], true, "{r}");
        assert!(Arc::ptr_eq(&state(&e).doc, &doc), "reference A keeps its old value");
        assert_eq!(labels(&e), undo);
    }

    /// What a panic part way through an edit leaves (a change made, a command waiting for input)
    /// is undone by the runtime's panic arm before it publishes and auto-saves.
    #[test]
    fn an_interrupted_edit_is_undone_whole() {
        let (mut e, c) = engine();
        batch(&mut e, &c, json!({"commands": [{"command": "circle", "params": {"center": [0, 0], "radius": 1}}]})).unwrap();
        assert!(e.call.is_none(), "a finished call leaves nothing to undo");
        let (doc, undo) = (state(&e).doc.clone(), labels(&e));
        e.call = Some(Before::of(&e.docs.list[0]));
        let s = &mut e.docs.list[0].session;
        s.execute("line", &json!({"points": [[0, 0], [5, 5]]})).unwrap();
        s.cmdline("line").unwrap();
        s.cmdline("0,0").unwrap();
        assert!(s.running.is_some());
        assert!(e.undo_interrupted_call());
        assert!(Arc::ptr_eq(&state(&e).doc, &doc));
        assert_eq!(labels(&e), undo);
        assert!(e.docs.list[0].session.running.is_none());
        assert!(!e.undo_interrupted_call(), "once only");
    }

    /// An export of several layouts that fails part way names the files it already wrote.
    #[test]
    fn a_failed_multi_layout_export_lists_the_files_written() {
        let dir = scratch("export-written");
        let c = ctx(Some(dir.clone()), false);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        batch(&mut e, &c, json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [10, 10]]}}]})).unwrap();
        let spaces = read::spaces(e.docs.list[0].drawing().unwrap());
        assert!(spaces.len() > 1, "a new drawing has layouts");
        // The second space's file can't be written: a folder stands in its place.
        std::fs::create_dir_all(dir.join(format!("plan-{}.svg", spaces[1].0)).join("x")).unwrap();
        let err = e.call("save", &json!({"path": "plan.svg", "space": "all"}), &c).map(|_| ()).unwrap_err();
        let written = err.extra["files_written"].as_array().unwrap_or_else(|| panic!("{}", err.to_value()));
        assert_eq!(written.len(), 1);
        assert!(written[0]["path"].as_str().unwrap().ends_with("plan-Model.svg"), "{written:?}");
        assert!(err.reason.contains("1 file was written before it"), "{}", err.reason);
        assert!(dir.join("plan-Model.svg").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preview written to files tile by tile that fails part way names the tiles written.
    #[test]
    fn a_failed_tiled_preview_lists_the_files_written() {
        let dir = scratch("render-written");
        let c = ctx(Some(dir.clone()), false);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        batch(&mut e, &c, json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [10, 10]]}}]})).unwrap();
        std::fs::create_dir_all(dir.join("prev-c1r0.svg").join("x")).unwrap();
        let err = e.call("render", &json!({"output": "prev.svg", "tiles": {"cols": 2, "rows": 1}}), &c).map(|_| ()).unwrap_err();
        let written = err.extra["files_written"].as_array().unwrap_or_else(|| panic!("{}", err.to_value()));
        assert_eq!(written.len(), 1);
        assert!(written[0]["path"].as_str().unwrap().ends_with("prev-c0r0.svg"), "{written:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The sample drawing the SVG fixture was made from (with the code that wrote the whole SVG
    /// into one string): lines, a circle, text, a point, an infinite line, a wipeout, on 3 layers.
    fn svg_sample() -> (Engine, Ctx) {
        let (mut e, c) = engine();
        batch(
            &mut e,
            &c,
            json!({"commands": [
                {"command": "layer.new", "params": {"name": "WALLS", "color": 1}},
                {"command": "layer.new", "params": {"name": "TEXT", "color": 3}},
                {"command": "line", "params": {"points": [[0, 0], [100, 50]]}},
                {"command": "layer.current", "params": {"name": "WALLS"}},
                {"command": "circle", "params": {"center": [30, 30], "radius": 12.5}},
                {"command": "line", "params": {"points": [[5, 90], [60, 10]]}},
                {"command": "layer.current", "params": {"name": "TEXT"}},
                {"command": "text", "params": {"at": [10, 70], "text": "Hello & <World>", "height": 6}},
                {"command": "mtext", "params": {"at": [50, 80], "text": "Multi line\\Ptext", "height": 4}},
                {"command": "layer.current", "params": {"name": "0"}},
                {"command": "point", "params": {"at": [70, 20]}},
                {"command": "xline", "params": {"base": [20, 20], "angle": 45}},
                {"command": "pline", "params": {"points": [[0, 0], [20, 0], [20, 20], [0, 20]], "closed": true}},
                {"command": "wipeout", "params": {"points": [[25, 25], [45, 25], [45, 45], [25, 45]]}},
                {"command": "line", "params": {"points": [[0, 100], [100, 0]]}}
            ]}),
        )
        .unwrap();
        (e, c)
    }

    /// The SVG written slice by slice is byte for byte the one the old whole-string code wrote
    /// (`testdata/export_sample.svg` was made with it before the change), whatever the slice size,
    /// and so is `svg_tile` of the whole display list.
    #[test]
    fn an_svg_written_in_slices_is_byte_identical_to_the_whole_string_one() {
        let (e, c) = svg_sample();
        let d = e.docs.list[0].drawing().unwrap();
        let expected = include_str!("testdata/export_sample.svg");
        let prep = preview::prepare(d, &json!({"space": "Model"}), &c).unwrap();
        let whole = preview::svg_tile(&prep.list_for(&prep.window, 1600.0, &c).unwrap(), &prep.layers, &prep.window, 1600.0, false, &c).unwrap().0;
        assert_eq!(whole, expected);
        for slice in [1, 2, 3, 7, preview::SLICE_ENTITIES] {
            let mut out = Vec::new();
            let (n, _) = prep.write_svg_sliced(&mut out, &prep.window, 1600.0, &c, slice).unwrap_or_else(|_| panic!("slice {slice}"));
            assert_eq!(n, out.len());
            assert_eq!(String::from_utf8(out).unwrap(), expected, "slice of {slice} entities");
        }
    }

    /// `export` writes that same SVG to the file and answers its size; an earlier file is kept as
    /// OLD_<name>; no temporary file stays.
    #[test]
    fn export_svg_writes_the_file_and_reports_its_size() {
        let dir = scratch("export-svg-stream");
        let c = ctx(Some(dir.clone()), true);
        let (mut e, _) = svg_sample();
        let r = e.call("save", &json!({"path": "plan.svg"}), &c).unwrap().value;
        let expected = include_str!("testdata/export_sample.svg");
        assert_eq!(std::fs::read_to_string(dir.join("plan.svg")).unwrap(), expected);
        assert_eq!(r["saved"][0]["bytes"], json!(expected.len()));
        e.call("save", &json!({"path": "plan.svg"}), &c).unwrap();
        assert!(dir.join("OLD_plan.svg").is_file());
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(left.iter().all(|n| !n.ends_with(".cctmp")), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// More than 2,000 entities, among them inserts of a block, so `build_slice` builds big slices
    /// on all cores and seeds the block-expansion count: lines, circles and references to a
    /// block of a line and a circle.
    fn many_entities() -> (Engine, Ctx) {
        let (mut e, c) = engine();
        let r = batch(
            &mut e,
            &c,
            json!({"commands": [
                {"command": "line", "params": {"points": [[0, 0], [8, 0]]}},
                {"command": "circle", "params": {"center": [4, 4], "radius": 2}}
            ]}),
        )
        .unwrap();
        let (l, ci) = (made(&r, 0), made(&r, 1));
        let mut ops = vec![json!({"command": "block", "params": {"name": "B", "base": [0, 0], "handles": [l, ci], "keep": "delete"}})];
        for k in 0..700 {
            let x = f64::from(k) * 20.0;
            ops.push(json!({"command": "line", "params": {"points": [[x, 20], [x + 5.0, 30]]}}));
            ops.push(json!({"command": "insert", "params": {"name": "B", "at": [x, 40]}}));
            ops.push(json!({"command": "circle", "params": {"center": [x, 60], "radius": 3}}));
        }
        batch(&mut e, &c, json!({"commands": ops})).unwrap();
        (e, c)
    }

    /// The same, for a drawing big enough that the slices of 512 and more are built in parallel
    /// and later slices start from the earlier ones' expansion count: slices of 1, 512 and 16,384
    /// entities are byte for byte the SVG of the whole display list.
    #[test]
    fn a_big_svg_written_in_slices_is_byte_identical_to_the_whole_list_one() {
        let (e, c) = many_entities();
        let d = e.docs.list[0].drawing().unwrap();
        assert!(d.model.len() >= 2_000, "{}", d.model.len());
        let prep = preview::prepare(d, &json!({"space": "Model"}), &c).unwrap();
        let whole = preview::svg_tile(&prep.list_for(&prep.window, 1600.0, &c).unwrap(), &prep.layers, &prep.window, 1600.0, false, &c).unwrap().0;
        for slice in [1, 512, preview::SLICE_ENTITIES] {
            let mut out = Vec::new();
            let (n, expanded) = prep.write_svg_sliced(&mut out, &prep.window, 1600.0, &c, slice).unwrap_or_else(|_| panic!("slice {slice}"));
            assert_eq!(n, out.len());
            let note = prep.blocks_note(expanded, &prep.census(&prep.window, None, &c).unwrap());
            assert!(expanded > 0 && note["blocks_expanded_total"] == json!(expanded), "{note}");
            assert_eq!(note, json!({"blocks_expanded_total": expanded}));
            assert!(String::from_utf8(out).unwrap() == whole, "slice of {slice} entities");
        }
    }

    /// A layout with sheet objects below and over two viewports (one clipped to a triangle) and
    /// 2,400 model objects, a third of them block references.
    fn layout_drawing() -> Drawing {
        use cadcraft_engine::doc::{Block, Circle, Common, Entity, Handle, Insert, Line, LwPolyline, Solid, Viewport};
        use cadcraft_engine::geom::{PolyVertex, Vec2, Vec3};
        let mut d = Drawing::new_metric();
        let mut b = Block::new("B");
        for k in 0..2u64 {
            let mut e = Entity::new(Handle(900 + k), EntityKind::Line(Line { a: Vec3::ZERO, b: Vec3::new(6.0, 4.0, 0.0) }));
            e.common = Common::default();
            b.entities.push(e);
        }
        d.blocks.insert("B".into(), std::sync::Arc::new(b));
        let insert = |at: Vec3| {
            EntityKind::Insert(Insert {
                block: "B".into(),
                insert: at,
                scale: Vec3::new(1.0, 1.0, 1.0),
                rotation: 0.0,
                attribs: vec![],
                cols: 1,
                rows: 1,
                col_spacing: 0.0,
                row_spacing: 0.0,
            })
        };
        for k in 0..2_400u32 {
            let at = Vec3::new(f64::from(k % 80) * 10.0, f64::from(k / 80) * 10.0, 0.0);
            let kind = match k % 3 {
                0 => insert(at),
                1 => EntityKind::Line(Line { a: at, b: at + Vec3::new(6.0, 4.0, 0.0) }),
                _ => EntityKind::Circle(Circle { center: at, radius: 2.0 }),
            };
            d.add(&Space::Model, Common::default(), kind).unwrap();
        }
        let solid = |x: f64| {
            EntityKind::Solid(Solid {
                corners: [Vec3::new(x, 0.0, 0.0), Vec3::new(x + 8.0, 0.0, 0.0), Vec3::new(x, 8.0, 0.0), Vec3::new(x + 8.0, 8.0, 0.0)],
            })
        };
        d.add(&Space::Model, Common::default(), solid(100.0)).unwrap();
        let paper = Space::Paper("Layout1".into());
        d.add(&paper, Common::default(), solid(10.0)).unwrap();
        let line = |x: f64, y: f64| EntityKind::Line(Line { a: Vec3::new(x, y, 0.0), b: Vec3::new(x + 120.0, y + 30.0, 0.0) });
        let vp = |c: Vec2, vc: Vec2, h: f64, id: u32| Viewport {
            center: c.to3(0.0),
            width: 100.0,
            height: 80.0,
            view_center: vc,
            view_height: h,
            id,
            locked: false,
            frozen_layers: Vec::new(),
            layer_colors: Vec::new(),
            clip: None,
            on: true,
            twist: 0.0,
        };
        d.add(&paper, Common::default(), line(0.0, 10.0)).unwrap();
        d.add(&paper, Common::default(), EntityKind::Viewport(vp(Vec2::new(60.0, 60.0), Vec2::new(300.0, 150.0), 320.0, 2))).unwrap();
        let tri = [(150.0, 20.0), (250.0, 20.0), (200.0, 100.0)].map(|(x, y)| PolyVertex::new(Vec2::new(x, y))).to_vec();
        let boundary = d
            .add(
                &paper,
                Common::default(),
                EntityKind::LwPolyline(LwPolyline { vertices: tri, closed: true, const_width: 0.0, elevation: 0.0, plinegen: false }),
            )
            .unwrap();
        let mut clipped = vp(Vec2::new(200.0, 60.0), Vec2::new(500.0, 150.0), 340.0, 3);
        clipped.clip = Some(boundary);
        d.add(&paper, Common::default(), EntityKind::Viewport(clipped)).unwrap();
        d.add(&paper, Common::default(), line(20.0, 80.0)).unwrap();
        d.add(&paper, Common::default(), EntityKind::Circle(Circle { center: Vec3::new(100.0, 60.0, 0.0), radius: 30.0 })).unwrap();
        d
    }

    /// A paper-space layout written in slices (its own objects and each viewport's model-space
    /// contents, clipped as in the whole build) is byte for byte the SVG of the whole display list,
    /// for slices of 1, 512 and 16,384; and past the limit (lowered for the test) no picture is built.
    #[test]
    fn a_layout_svg_written_in_slices_is_byte_identical_to_the_whole_list_one() {
        let c = ctx(None, true);
        let d = layout_drawing();
        assert!(d.model.len() >= 2_000);
        let mut prep = preview::prepare(&d, &json!({"space": "Layout1"}), &c).unwrap();
        let need = prep.list_for(&prep.window, 1600.0, &c).unwrap().expanded;
        assert!(need > 300, "{need}");
        let list = prep.list_for(&prep.window, 1600.0, &c).unwrap();
        assert!(list.prims.len() > 2_000, "{}", list.prims.len());
        let whole = preview::svg_tile(&list, &prep.layers, &prep.window, 1600.0, false, &c).unwrap().0;
        assert!(whole.contains("<polyline") && whole.contains("<path") && whole.contains(r#"data-layer="""#));
        for slice in [1, 512, preview::SLICE_ENTITIES] {
            let mut out = Vec::new();
            let (n, expanded) = prep.write_svg_sliced(&mut out, &prep.window, 1600.0, &c, slice).unwrap_or_else(|_| panic!("slice {slice}"));
            assert_eq!(n, out.len());
            assert_eq!(expanded, list.expanded, "slice {slice}");
            assert!(String::from_utf8(out).unwrap() == whole, "slice of {slice} objects");
        }
        // Past the limit no picture is built, however it is asked for.
        prep.block_cap = need / 3;
        assert!(prep.list_for(&prep.window, 1600.0, &c).is_err());
        assert!(prep.write_svg_sliced(Vec::new(), &prep.window, 1600.0, &c, 512).is_err());
        // A stop between slices leaves the writer with an error, not a short file.
        prep.block_cap = cadcraft_engine::render::MAX_BLOCK_EXPANSION;
        c.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(prep.write_svg_sliced(Vec::new(), &prep.window, 1600.0, &c, 512).is_err());
    }

    /// A block array of `cols` x `rows` copies of the 4-line block `Tree`, on layer `layer`.
    fn tree_array(cols: u32, rows: u32) -> cadcraft_engine::doc::EntityKind {
        use cadcraft_engine::doc::Insert;
        use cadcraft_engine::geom::Vec3;
        EntityKind::Insert(Insert {
            block: "Tree".into(),
            insert: Vec3::ZERO,
            scale: Vec3::new(1.0, 1.0, 1.0),
            rotation: 0.0,
            attribs: vec![],
            cols,
            rows,
            col_spacing: 10.0,
            row_spacing: 10.0,
        })
    }

    /// A drawing with the block `Tree` (four lines) and the layers `names`.
    fn tree_drawing(names: &[&str]) -> Drawing {
        use cadcraft_engine::doc::{Block, Entity, Handle, Layer, Line};
        use cadcraft_engine::geom::Vec3;
        let mut d = Drawing::new_metric();
        for n in names {
            d.layers.push(Layer { name: (*n).into(), on: true, ..Default::default() });
        }
        let mut b = Block::new("Tree");
        for k in 0..4u64 {
            b.entities.push(Entity::new(Handle(900 + k), EntityKind::Line(Line { a: Vec3::ZERO, b: Vec3::new(3.0, 1.0 + k as f64, 0.0) })));
        }
        d.blocks.insert("Tree".into(), std::sync::Arc::new(b));
        d
    }

    /// The ways to a complete picture, as the refusal's `next_step` says them.
    fn words(note: &Value) -> String {
        note["next_step"].as_str().unwrap().to_string()
    }

    /// The refusal of the picture `prep` would make (its figures as one object), from the count made
    /// before anything is drawn.
    fn refused(prep: &preview::Prepared<'_>, c: &Ctx) -> Value {
        let census = prep.census(&prep.window, None, c).unwrap();
        let err = prep.refusal(&census).expect("the picture is over the limit");
        let mut v = err.to_value();
        v["text"] = json!(err.text());
        v
    }

    /// An engine whose drawing has the 4-line block `Tree`, a 30 x 30 array of it on layer `Refs`
    /// (900 copies of 5 pieces: 4,500) and three single references on `Small` (15): 4,515 block
    /// pieces. With the limit at 300 (`preview::lower_limit`), nothing less than the layer, the block
    /// as boxes or the layer off fits.
    fn forest() -> (Engine, Ctx, PathBuf) {
        use cadcraft_engine::doc::Common;
        let dir = scratch("forest");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        let d = e.docs.list[0].session.doc_mut().unwrap();
        let t = tree_drawing(&["Refs", "Small"]);
        d.layers.extend(t.layers.iter().filter(|l| l.name == "Refs" || l.name == "Small").cloned());
        d.blocks.insert("Tree".into(), t.blocks["Tree"].clone());
        d.add(&Space::Model, Common { layer: "Refs".into(), ..Common::default() }, tree_array(30, 30)).unwrap();
        for k in 0..3 {
            let mut one = tree_array(1, 1);
            if let EntityKind::Insert(i) = &mut one {
                i.insert = cadcraft_engine::geom::Vec3::new(f64::from(k) * 400.0 + 1000.0, 0.0, 0.0);
            }
            d.add(&Space::Model, Common { layer: "Small".into(), ..Common::default() }, one).unwrap();
        }
        (e, c, dir)
    }

    fn polylines(svg: &str) -> usize {
        svg.matches("<polyline").count()
    }

    /// Past the limit NO picture is made and NO file is written, however it is asked for
    /// (render svg / png, with output, save as svg / png / pdf); a file already at the path is
    /// not touched, renamed or removed; the refusal says what the picture needs, the limit and every
    /// way to a complete one with its figure; and each way works: layers off, the block as boxes (one
    /// outline per reference, an array one outline, the answer names the block and its references,
    /// the name is matched in any case). Still over after a choice: refused again with the new figures.
    #[test]
    fn a_picture_over_the_limit_is_refused_and_nothing_is_written() {
        let (mut e, c, dir) = forest();
        let _limit = preview::lower_limit(300);
        let refusal_of = |r: Result<Reply, ToolError>| r.map(|_| ()).expect_err("a picture was made");
        // render, svg and png, inline and with output.
        for args in [json!({}), json!({"format": "png"}), json!({"output": "p"}), json!({"format": "png", "output": "p"})] {
            let err = refusal_of(e.call("render", &args, &c));
            assert_eq!(err.code, code::TOO_LARGE, "{args}");
            assert_eq!(err.extra["blocks_expanded_total"], json!(4_515));
            assert_eq!(err.extra["blocks_expanded_limit"], json!(300));
            assert_eq!(err.extra["picture_made"], json!(false));
        }
        // export: a file already at the path stays as it is, byte for byte, with no OLD_ copy and no
        // temporary file beside it.
        for f in ["plan.svg", "plan.png", "plan.pdf"] {
            std::fs::write(dir.join(f), "earlier").unwrap();
        }
        let before = std::fs::read_dir(&dir).unwrap().count();
        for f in ["plan.svg", "plan.png", "plan.pdf"] {
            let err = refusal_of(e.call("save", &json!({"path": f}), &c));
            assert_eq!(err.code, code::TOO_LARGE, "{f}");
            assert_eq!(std::fs::read_to_string(dir.join(f)).unwrap(), "earlier", "{f}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before, "nothing was added: no file, no OLD_ copy, no temporary file");
        let _ = std::fs::remove_file(dir.join("plan.pdf"));
        // The refusal: figures, tables and ways.
        let err = refusal_of(e.call("render", &json!({}), &c));
        let x = &err.extra;
        assert!(
            err.reason.contains("needs 4515 block pieces") && err.reason.contains("at most 300") && err.reason.contains("no file was written"),
            "{}",
            err.reason
        );
        assert_eq!(x["largest_object"]["block"], json!("Tree"));
        assert_eq!(x["largest_object"]["blocks_expanded_total"], json!(4_500));
        assert_eq!(
            x["layers_that_reduce"],
            json!([
                {"layer": "Refs", "saves": 4_500, "blocks_expanded_total_if_off": 15, "fits_one_picture": true},
                {"layer": "Small", "saves": 15, "blocks_expanded_total_if_off": 4_500, "fits_one_picture": false}
            ])
        );
        // Tree as boxes: the array is one piece and each single reference one: 4. All listed fits.
        assert_eq!(x["heaviest_blocks"], json!([{"block": "Tree", "saves": 4_511, "blocks_expanded_total_if_boxed": 4, "fits_one_picture": true}]));
        assert_eq!(x["heaviest_blocks_all_boxed"], json!({"blocks": 1, "blocks_expanded_total": 4, "fits_one_picture": true}));
        let ways = words(&err.to_value());
        assert!(ways.contains("blocks_as_boxes") && ways.contains("Tree leaves 4, which fits one picture"), "{ways}");
        assert!(ways.contains("Refs leaves 15, which fits one picture") && ways.contains("windows and tiles cannot complete this"), "{ways}");
        assert!(err.text().contains("blocks_as_boxes") && err.text().starts_with("[too_large]"), "{}", err.text());
        for edit in ["explode", "arrayrect", "undo", "discard", ".dwg", ".dxf"] {
            assert!(!err.text().contains(edit), "an editing route is offered: {edit}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each way the refusal offers works: the layer off draws the picture whole and writes it, the
    /// block as boxes draws ONE outline per reference (an array one outline; the name is matched in any
    /// case; svg, png and pdf; the answer names the block and its references), and when the choice
    /// still leaves more than the limit the picture is refused again with the figures that choice leaves.
    #[test]
    fn the_ways_the_refusal_offers_each_make_a_complete_picture() {
        let (mut e, c, dir) = forest();
        let _limit = preview::lower_limit(300);
        let refusal_of = |r: Result<Reply, ToolError>| r.map(|_| ()).expect_err("a picture was made");
        // Way 1: the layer off. Drawn whole and written, complete.
        let r = e.call("render", &json!({"layers_off": ["REFS"]}), &c).unwrap().value;
        let tile = &r["tiles"][0];
        assert_eq!(tile["blocks_expanded_total"], json!(15));
        assert_eq!(polylines(tile["svg"].as_str().unwrap()), 3 * 4);
        let r = e.call("save", &json!({"path": "off.svg", "layers_off": ["Refs"]}), &c).unwrap().value;
        assert_eq!(r["saved"][0]["blocks_expanded_total"], json!(15));
        assert_eq!(polylines(&std::fs::read_to_string(dir.join("off.svg")).unwrap()), 12);

        // Way 2: the block as boxes (any case): the array is ONE outline, each single reference one.
        let r = e.call("render", &json!({"blocks_as_boxes": ["tree"]}), &c).unwrap().value;
        let tile = &r["tiles"][0];
        assert_eq!(tile["blocks_expanded_total"], json!(4));
        assert_eq!(tile["blocks_drawn_as_boxes"], json!([{"block": "Tree", "outlines_drawn": 4}]));
        let svg = tile["svg"].as_str().unwrap();
        assert_eq!(polylines(svg), 4, "one outline per reference, the array one");
        let r = e.call("save", &json!({"path": "boxed.svg", "blocks_as_boxes": ["Tree"]}), &c).unwrap().value;
        assert_eq!(r["saved"][0]["blocks_drawn_as_boxes"], json!([{"block": "Tree", "outlines_drawn": 4}]));
        assert_eq!(std::fs::read_to_string(dir.join("boxed.svg")).unwrap(), svg);
        for f in ["boxed.png", "boxed.pdf"] {
            let r = e.call("save", &json!({"path": f, "blocks_as_boxes": ["Tree"]}), &c).unwrap().value;
            assert_eq!(r["saved"][0]["blocks_expanded_total"], json!(4), "{f}");
            assert!(std::fs::metadata(dir.join(f)).unwrap().len() > 100, "{f}");
        }
        // The pdf answer names the blocks too.
        let r = e.call("save", &json!({"path": "boxed2.pdf", "blocks_as_boxes": ["Tree"]}), &c).unwrap().value;
        assert_eq!(r["saved"][0]["blocks_drawn_as_boxes"], json!([{"block": "Tree", "outlines_drawn": 4}]));

        // Still over after a choice: refused again with the figures that choice leaves.
        let _tighter = preview::lower_limit(3);
        let err = refusal_of(e.call("render", &json!({"blocks_as_boxes": ["Tree"]}), &c));
        assert_eq!(err.extra["blocks_expanded_total"], json!(4));
        assert_eq!(err.extra["blocks_expanded_limit"], json!(3));
        assert!(err.extra.get("heaviest_blocks").is_none(), "nothing is left to box");
        assert!(words(&err.to_value()).contains("blocks_as_boxes cannot shorten this"));
        assert_eq!(
            err.extra["layers_that_reduce"][0],
            json!({"layer": "Small", "saves": 3, "blocks_expanded_total_if_off": 1, "fits_one_picture": true})
        );
        assert_eq!(
            err.extra["layers_that_reduce"][1],
            json!({"layer": "Refs", "saves": 1, "blocks_expanded_total_if_off": 3, "fits_one_picture": true})
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The file format hooks the engine's own picture commands need (the host installs them; once).
    fn install_io() {
        use cadcraft_engine::cmd::file::{IoHooks, set_io};
        set_io(IoHooks {
            read: |b, n| cadcraft_io::read(b, n).map_err(|e| e.to_string()),
            write: |d, n| cadcraft_io::write(d, n).map_err(|e| e.to_string()),
            plot: Some(|d, s, o| cadcraft_io::plotter::plot(d, s, o).map_err(|e| e.to_string())),
        });
    }

    /// Every picture-making command reached through `edit` follows the rule of the picture tools: over
    /// the limit nothing is written (a file already there is untouched) and the refusal says what
    /// happened and where a complete picture is made; under the limit they still work.
    #[test]
    fn the_picture_commands_of_edit_write_nothing_over_the_limit() {
        install_io();
        let (mut e, c, dir) = forest();
        let _limit = preview::lower_limit(300);
        // A frame for pdfbook: a closed polyline 420 x 297.
        batch(
            &mut e,
            &c,
            json!({"commands": [{"command": "pline", "params": {"points": [[0, 0], [420, 0], [420, 297], [0, 297]], "closed": true}}]}),
        )
        .unwrap();
        std::fs::write(dir.join("plan.svg"), "earlier").unwrap();
        let before = std::fs::read_dir(&dir).unwrap().count();
        let cmds = [
            ("export", json!({"path": "x.svg"})),
            ("export", json!({"path": "x.png"})),
            ("export", json!({"path": "plan.svg"})),
            ("export", json!({"path": "x.pdf"})),
            ("plot", json!({"layout": "Model", "path": "x.pdf"})),
            ("plot", json!({"layout": "Model", "device": "CADCraft PNG", "path": "x2.png"})),
            ("plot", json!({"layouts": ["Model"], "path": "x3.pdf"})),
            ("publish", json!({"path": "pub", "layouts": ["Model"]})),
            ("pdfbook", json!({"path": "book.pdf"})),
            ("preview", json!({"layout": "Model"})),
            ("pngout", json!({"path": "o.png"})),
            ("jpgout", json!({"path": "o.jpg"})),
            ("bmpout", json!({"path": "o.bmp"})),
        ];
        for (cmd, params) in cmds {
            let err = e
                .call("batch", &json!({"commands": [{"command": cmd, "params": params}]}), &c)
                .map(|_| ())
                .expect_err(&format!("{cmd} {params} made a picture"));
            let known = cadcraft_engine::find_command(cmd).is_some();
            let text = format!("{} {}", err.reason, err.next_step);
            if known {
                assert!(
                    text.contains("block pieces")
                        && text.contains("no file was written")
                        && text.contains("`save` tool")
                        && text.contains("blocks_as_boxes")
                        && text.contains("call it again"),
                    "{cmd}: {text}"
                );
            } else {
                assert!(text.contains("unknown command"), "{cmd}: {text}");
            }
        }
        assert_eq!(std::fs::read_to_string(dir.join("plan.svg")).unwrap(), "earlier");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before, "no file was written");
        // Under the limit (the real one) the same commands work.
        drop(_limit);
        let r = e.call("batch", &json!({"commands": [{"command": "export", "params": {"path": "ok.svg"}}]}), &c);
        assert!(r.is_ok() && dir.join("ok.svg").is_file(), "{:?}", r.map(|_| ()).err().map(|x| x.text()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `plot` through `edit` counts what the plotter itself draws, not the drawing as it stands: with
    /// `offLayers: true` the layers that are off are drawn too (a PDF), and the SVG of a layout is the screen
    /// build, which includes the layers marked do-not-plot. With the limit at 100 each of the two used to be
    /// accepted and wrote a file whose build expands 520; now each is refused, nothing written, and the same
    /// commands without that option (which draw less) still work.
    #[test]
    fn plot_through_edit_refuses_what_the_plotter_draws_over_the_limit() {
        use cadcraft_engine::doc::{Common, Layer};
        install_io();
        let dir = scratch("plot-draws");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        let d = e.docs.list[0].session.doc_mut().unwrap();
        let t = tree_drawing(&[]);
        d.blocks.insert("Tree".into(), t.blocks["Tree"].clone());
        d.layers.push(Layer { name: "Hidden".into(), on: false, ..Default::default() });
        d.layers.push(Layer { name: "NoPlot".into(), on: true, plot: false, ..Default::default() });
        // 100 trees (500 pieces) on a layer that is off, a tree on layer 0.
        d.add(&Space::Model, Common { layer: "Hidden".into(), ..Common::default() }, tree_array(10, 10)).unwrap();
        d.add(&Space::Model, Common::default(), tree_array(1, 1)).unwrap();
        // The same on the sheet of a layout, on a layer marked do-not-plot.
        let sheet = d.layouts[0].name.clone();
        d.add(&Space::Paper(sheet.clone()), Common { layer: "NoPlot".into(), ..Common::default() }, tree_array(10, 10)).unwrap();
        let _limit = preview::lower_limit(100);
        let run = |e: &mut Engine, params: Value| e.call("batch", &json!({"commands": [{"command": "plot", "params": params}]}), &c).map(|_| ());
        // offLayers: the PDF would draw the 500 pieces of the layer that is off.
        let err = run(&mut e, json!({"layout": "Model", "path": "off.pdf", "offLayers": true})).unwrap_err();
        let text = format!("{} {}", err.reason, err.next_step);
        assert!(text.contains("block pieces") && text.contains("no file was written") && text.contains("`save` tool"), "{text}");
        assert!(text.contains("needs 505 block pieces") && text.contains("at most 100"), "{text}");
        assert!(!dir.join("off.pdf").exists());
        // Without it the layer stays off and the PDF is the one tree: it is made.
        run(&mut e, json!({"layout": "Model", "path": "on.pdf"})).unwrap();
        assert!(std::fs::read(dir.join("on.pdf")).unwrap().starts_with(b"%PDF"));
        // The SVG of the layout is the screen build: it draws the do-not-plot layer (500 pieces).
        let err = run(&mut e, json!({"layout": sheet, "device": "CADCraft SVG", "path": "l.svg"})).unwrap_err();
        let text = format!("{} {}", err.reason, err.next_step);
        assert!(text.contains("block pieces") && text.contains("no file was written") && text.contains("call it again"), "{text}");
        assert!(!dir.join("l.svg").exists());
        // The PDF of the same layout does not draw a do-not-plot layer: made. Model space as svg / png (a
        // plot build): the layer that is off is not drawn: made.
        run(&mut e, json!({"layout": sheet, "path": "l.pdf"})).unwrap();
        run(&mut e, json!({"layout": "Model", "device": "CADCraft SVG", "path": "m.svg"})).unwrap();
        run(&mut e, json!({"layout": "Model", "device": "CADCraft PNG", "path": "m.png"})).unwrap();
        for f in ["l.pdf", "m.svg", "m.png"] {
            assert!(dir.join(f).is_file(), "{f}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A layout over the limit is refused once for the call (it is built whole for every tile), before
    /// any tile or file; its slices are not written either.
    #[test]
    fn a_layout_over_the_limit_is_refused_once_before_any_tile() {
        let dir = scratch("layout-refused");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        *e.docs.list[0].session.doc_mut().unwrap() = layout_drawing();
        let _limit = preview::lower_limit(300);
        std::fs::write(dir.join("l.svg"), "earlier").unwrap();
        for args in [
            json!({"space": "Layout1"}),
            json!({"space": "Layout1", "tiles": {"cols": 3, "rows": 3}}),
            json!({"space": "Layout1", "tiles": {"cols": 3, "rows": 3}, "output": "t.svg"}),
        ] {
            let err = e.call("render", &args, &c).map(|_| ()).unwrap_err();
            assert_eq!(err.code, code::TOO_LARGE, "{args}");
            assert!(err.extra["blocks_expanded_total"].as_u64().unwrap() > 300);
        }
        let err = e.call("save", &json!({"path": "l.svg", "space": "Layout1"}), &c).map(|_| ()).unwrap_err();
        assert_eq!(err.code, code::TOO_LARGE);
        assert_eq!(std::fs::read_to_string(dir.join("l.svg")).unwrap(), "earlier");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Anything given for `blocks_as_boxes` that is not a list of block names is refused naming what was
    /// given, on every path (tools, the PDF JSON, the engine's plot hook): a number, a number in a list,
    /// an object, a name that is no block.
    #[test]
    fn a_blocks_as_boxes_that_is_not_a_list_of_block_names_is_refused() {
        let (mut e, c, dir) = forest();
        for bad in [json!(5), json!([123]), json!({"a": 1}), json!(["Tree", null]), json!(true)] {
            for (tool, args) in [
                ("render", json!({"blocks_as_boxes": bad})),
                ("save", json!({"path": "b.svg", "blocks_as_boxes": bad})),
                ("save", json!({"path": "b.pdf", "blocks_as_boxes": bad})),
            ] {
                let err = e.call(tool, &args, &c).map(|_| ()).unwrap_err();
                assert_eq!(err.code, code::INVALID_ARGUMENT, "{tool} {args}");
                let given = match &bad {
                    Value::Array(a) => a.iter().find(|n| !n.is_string()).unwrap().to_string(),
                    other => other.to_string(),
                };
                assert!(err.reason.contains("must be a list of block names, got") && err.reason.contains(&given), "{}", err.reason);
                assert!(err.next_step.contains("[\"Tree\", \"Chair\"]") && err.next_step.contains("call again"), "{}", err.next_step);
            }
        }
        // The same on the io paths that take the JSON.
        let d = e.docs.list[0].drawing().unwrap();
        for opts in [json!({"blocks_as_boxes": 5}), json!({"blocks_as_boxes": ["Nope"]}), json!({"blocks_as_boxes": [1]})] {
            let msg = cadcraft_io::plot_complete(d, &Space::Model, &opts, 300, None).map(|_| ()).unwrap_err().to_string();
            assert!(msg.contains("call again") && (msg.contains("[\"Tree\", \"Chair\"]") || msg.contains("inspect")), "{msg}");
            assert!(cadcraft_io::plot(d, &Space::Model, &opts).is_err(), "{opts}");
            assert!(
                cadcraft_io::plotter::plot(d, &Space::Model, &json!({"output": "png", "blocks_as_boxes": opts["blocks_as_boxes"]})).is_err(),
                "{opts}"
            );
        }
        // A list is what is taken: a string is refused (naming the form), a list of names works.
        let msg = cadcraft_io::plot_complete(d, &Space::Model, &json!({"blocks_as_boxes": "Tree"}), 300, None).map(|_| ()).unwrap_err().to_string();
        assert!(msg.contains("must be a list of block names, got \"Tree\"") && msg.contains("call again"), "{msg}");
        let pdf = cadcraft_io::plot_complete(d, &Space::Model, &json!({"blocks_as_boxes": ["Tree"]}), 300, None).unwrap();
        assert!(matches!(pdf, cadcraft_io::Plot::Drawn(_)));
        // An unknown name on the io path: named, nearest names, where the list is.
        let msg = cadcraft_io::plot(d, &Space::Model, &json!({"blocks_as_boxes": ["Tre"]})).unwrap_err().to_string();
        assert!(msg.contains("`Tre`") && msg.contains("nearest block names: Tree") && msg.contains("inspect") && msg.contains("call again"), "{msg}");
        let msg = cadcraft_io::plotter::plot(d, &Space::Model, &json!({"output": "png", "blocks_as_boxes": ["Tree"]})).unwrap_err().to_string();
        assert!(msg.contains("`save` tool") && msg.contains("call again"), "{msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The heaviest list is said once in the words and once as the field (the first name too, also when it
    /// fits alone); the refusal is bounded by the answer budget: as many as fit, the heaviest first, and how
    /// many more there are and that boxing the listed ones and calling again lists the next; each case of
    /// "boxing does not help" is a different, true sentence, also with a saturated total.
    #[test]
    fn the_refusal_is_bounded_says_each_name_once_and_tells_which_case() {
        use cadcraft_engine::render::{BlockCensus, BlockSaving};
        let list: Vec<BlockSaving> =
            (0..2_000).map(|k| BlockSaving { block: format!("Block{k:04}"), saving: 89_000 - k, total_if_boxed: Some(1_000 + k) }).collect();
        let census = BlockCensus { total: 90_000, heaviest: list, total_if_listed_boxed: 250, ..Default::default() };
        // The whole list fits the budget: every name once in the words, once in the field.
        let e = preview::refusal(300, 90_000, preview::Through::Model, &census, &[], 10_000_000);
        for k in ["Block0000", "Block1999"] {
            assert_eq!(e.next_step.matches(k).count(), 1, "{k} is said once in the words");
        }
        assert_eq!(e.extra["heaviest_blocks"].as_array().unwrap().len(), 2_000);
        assert!(e.extra.get("heaviest_blocks_more").is_none());
        // A budget of 20,000 bytes: the heaviest first, as far as the serialised refusal fits, and how many more.
        let e = preview::refusal(300, 90_000, preview::Through::Model, &census, &[], 20_000);
        let shown = e.extra["heaviest_blocks"].as_array().unwrap().len();
        let size = e.to_value().to_string().len();
        assert!(shown >= 1 && shown < 2_000 && size <= 20_000, "{shown} entries, {size} bytes");
        // One more entry would not have fitted.
        let more = preview::refusal(300, 90_000, preview::Through::Model, &census, &[], 20_000 + 400);
        assert!(more.extra["heaviest_blocks"].as_array().unwrap().len() > shown || more.to_value().to_string().len() > 20_000);
        assert_eq!(e.extra["heaviest_blocks"][0]["block"], json!("Block0000"));
        assert_eq!(e.extra["heaviest_blocks_more"], json!(2_000 - shown));
        // The words say all of them, the ones listed and the ones that are not.
        assert!(
            e.next_step.contains(&format!("{} more are not listed here", 2_000 - shown))
                && e.next_step.contains(&format!("all 2000 (the {shown} listed and {} more)", 2_000 - shown))
                && e.next_step.contains("call again"),
            "{}",
            e.next_step
        );
        assert!(!e.next_step.contains(&format!("Block{:04}", shown + 1)));
        // A budget too small for one entry still shows the first.
        let e = preview::refusal(300, 90_000, preview::Through::Model, &census, &[], 1);
        assert_eq!(e.extra["heaviest_blocks"].as_array().unwrap().len(), 1);
        // The first block fits alone: its name is said once in the words.
        let one = BlockCensus {
            total: 900,
            heaviest: vec![BlockSaving { block: "Tree".into(), saving: 800, total_if_boxed: Some(100) }],
            total_if_listed_boxed: 100,
            ..Default::default()
        };
        let e = preview::refusal(300, 900, preview::Through::Model, &one, &[], 1_000_000);
        assert_eq!(e.next_step.matches("Tree").count(), 1, "{}", e.next_step);
        // Blocks are referred to but boxing saves nothing / no block is referred to: two different sentences.
        let none = BlockCensus { total: 900, blocks_referenced: 3, ..Default::default() };
        assert!(
            preview::refusal(300, 900, preview::Through::Model, &none, &[], 1_000_000).next_step.contains("the 3 block(s) the picture refers to")
        );
        let none = BlockCensus { total: 900, ..Default::default() };
        assert!(preview::refusal(300, 900, preview::Through::Model, &none, &[], 1_000_000).next_step.contains("refers to no block"));
        // A saturated total with blocks that save "more than can be counted": they are listed, and the
        // sentences say they fit when boxed together.
        let sat: Vec<BlockSaving> = (0..3).map(|k| BlockSaving { block: format!("Over{k}"), saving: u64::MAX, total_if_boxed: None }).collect();
        let census = BlockCensus { total: u64::MAX, heaviest: sat, total_if_listed_boxed: 3, blocks_referenced: 3, ..Default::default() };
        let e = preview::refusal(300, u64::MAX, preview::Through::Model, &census, &[], 1_000_000);
        assert!(
            e.next_step.contains("Over0 saves more than can be counted")
                && e.next_step.contains("Drawing all 3 listed blocks as boxes leaves 3, which fits one picture"),
            "{}",
            e.next_step
        );
        assert!(!e.next_step.contains("cannot shorten") && !e.next_step.contains("none of these alone"), "{}", e.next_step);
        assert_eq!(e.extra["heaviest_blocks_all_boxed"], json!({"blocks": 3, "blocks_expanded_total": 3, "fits_one_picture": true}));
    }

    /// Every engine command that can write or return an image, an SVG or a PDF follows the rule through
    /// `edit`: `export`, `plot`, `publish`, `pdfbook`, `preview` (above), and `wblock`, `qsave`/`save`, `saveas`,
    /// `document.bytes`, `layout.saveas` when the file is svg, png or pdf. And `blocks_as_boxes` is either
    /// drawn (plot to pdf: counted with the boxes and written with them) or refused naming the tool that takes
    /// it (never counted one way and drawn the other); names are checked like the tools check them.
    #[test]
    fn every_command_that_writes_a_picture_and_the_boxes_through_edit() {
        install_io();
        let (mut e, c, dir) = forest();
        let _limit = preview::lower_limit(300);
        let big = e.docs.list[0].drawing().unwrap().model.iter().next().unwrap().handle.hex();
        let before = std::fs::read_dir(&dir).unwrap().count();
        let refused = [
            ("wblock", json!({"path": "w.svg", "handles": [big]})),
            ("wblock", json!({"path": "w2.png", "handles": [big]})),
            ("wblock", json!({"path": "w3.pdf", "handles": [big]})),
            ("saveas", json!({"path": "s.svg"})),
            ("qsave", json!({"path": "s2.png"})),
            ("document.bytes", json!({"format": "svg"})),
            ("document.bytes", json!({"format": "pdf"})),
            ("layout.saveas", json!({"path": "t.svg"})),
        ];
        for (cmd, params) in refused {
            let r = e.call("batch", &json!({"commands": [{"command": cmd, "params": params}]}), &c).map(|_| ());
            // `saveas` and the like are refused by edit itself; the rest by the picture rule.
            let text = match r {
                Err(err) => format!("{} {}", err.reason, err.next_step),
                Ok(()) => panic!("{cmd} {params} made a picture"),
            };
            assert!(
                text.contains("block pieces")
                    || text.contains("not run as a command here")
                    || text.contains("unknown")
                    || text.contains("no layout")
                    || text.contains("layout"),
                "{cmd}: {text}"
            );
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before, "no file was written");
        // The engine's export does not draw boxes: given them it refuses, naming the tool that takes them.
        let r = e.call("batch", &json!({"commands": [{"command": "export", "params": {"path": "b.pdf", "blocks_as_boxes": ["Tree"]}}]}), &c);
        let text = r.map(|_| ()).unwrap_err().text();
        assert!(text.contains("does not draw blocks as boxes") && text.contains("`save` tool") && text.contains("call again"), "{text}");
        assert!(!dir.join("b.pdf").exists());
        // Names are checked as the tools check them: nearest names, where the list is, call again.
        let r = e.call(
            "batch",
            &json!({"commands": [{"command": "plot", "params": {"layout": "Model", "path": "p.pdf", "blocks_as_boxes": ["Tre"]}}]}),
            &c,
        );
        let text = r.map(|_| ()).unwrap_err().text();
        assert!(
            text.contains("`Tre`") && text.contains("nearest block names: Tree") && text.contains("inspect") && text.contains("call again"),
            "{text}"
        );
        let r = e.call(
            "batch",
            &json!({"commands": [{"command": "plot", "params": {"layout": "Model", "path": "p.pdf", "blocks_as_boxes": "Tree"}}]}),
            &c,
        );
        assert!(r.map(|_| ()).unwrap_err().text().contains("must be a list of block names"));
        // plot to pdf with the boxes: counted with them and drawn with them, so the file is complete.
        let r = e.call(
            "batch",
            &json!({"commands": [{"command": "plot", "params": {"layout": "Model", "path": "boxed.pdf", "blocks_as_boxes": ["Tree"]}}]}),
            &c,
        );
        assert!(r.is_ok() && std::fs::read(dir.join("boxed.pdf")).unwrap().starts_with(b"%PDF"), "{:?}", r.map(|_| ()).err().map(|x| x.text()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `saveas`, `qsave`, `document.bytes` and `wblock` write no boxes (`layout.saveas` writes only drawing files, never a picture): given `blocks_as_boxes` with
    /// a picture file they refuse, naming the `save` tool (they used to ignore it), and write nothing.
    #[test]
    fn a_blocks_as_boxes_given_to_a_save_command_is_refused_naming_export() {
        install_io();
        let (mut e, _c, dir) = forest();
        let big = e.docs.list[0].drawing().unwrap().model.iter().next().unwrap().handle.hex();
        let s = &mut e.docs.list[0].session;
        s.complete_pictures = Some(cadcraft_engine::PictureRule { limit: 1_000_000, cancel: None });
        let cases = [
            ("saveas", json!({"path": dir.join("s.svg").to_string_lossy(), "blocks_as_boxes": ["Tree"]})),
            ("qsave", json!({"path": dir.join("s2.png").to_string_lossy(), "blocks_as_boxes": ["Tree"]})),
            ("document.bytes", json!({"format": "svg", "blocks_as_boxes": ["Tree"]})),
            ("document.bytes", json!({"format": "pdf", "blocks_as_boxes": ["Tree"]})),
            ("wblock", json!({"path": dir.join("w.svg").to_string_lossy(), "handles": [big], "blocks_as_boxes": ["Tree"]})),
        ];
        for (cmd, params) in cases {
            let text = s.execute(cmd, &params).map(|_| ()).expect_err(&format!("{cmd} ignored blocks_as_boxes")).to_string();
            assert!(text.contains("does not draw blocks as boxes") && text.contains("`save` tool") && text.contains("call again"), "{cmd}: {text}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing was written");
        // Without it they are not refused for that (a drawing file is not a picture).
        s.execute("document.bytes", &json!({"format": "dxf", "blocks_as_boxes": ["Tree"]})).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Refused tile entries are answered like any other tile, within the answer rule (WHIQ item 26: one answer size; a call's
    /// max_bytes is no argument any more), and continue_from reads on from a tile.
    #[test]
    fn refused_tile_entries_are_answered_within_the_answer_rule() {
        let (mut e, c, dir) = forest();
        let _limit = preview::lower_limit(300);
        let r = e.call("render", &json!({"tiles": {"cols": 1, "rows": 3}}), &c).unwrap().value;
        assert_eq!(r["returned"], json!(3), "{r}");
        assert_eq!(r["tiles"][0]["picture_made"], json!(false));
        assert!(r.get("continue_from").is_none());
        let r = e.call("render", &json!({"tiles": {"cols": 1, "rows": 3}, "continue_from": 1}), &c).unwrap().value;
        assert_eq!(r["returned"], json!(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The count said a picture fits and the build went over the limit anyway: no picture, and the answer
    /// says so in words with both figures and what to do next (PDF sheets too).
    #[test]
    fn a_build_over_the_limit_that_the_count_missed_says_what_to_try() {
        let c = ctx(None, true);
        let mut d = tree_drawing(&["Refs"]);
        d.add(&Space::Model, cadcraft_engine::doc::Common::default(), tree_array(10, 10)).unwrap();
        let mut prep = preview::prepare(&d, &json!({"space": "Model"}), &c).unwrap();
        let counted = prep.census(&prep.window, None, &c).unwrap().total;
        assert_eq!(counted, 500);
        // Force the mismatch: the limit drops after the count was made.
        prep.block_cap = 50;
        let err = prep.list_for(&prep.window, 800.0, &c).map(|_| ()).unwrap_err();
        let text = err.text();
        assert_eq!(err.code, code::TOO_LARGE);
        assert!(
            text.contains("still came out over the 50 block-piece limit")
                && text.contains("count made before drawing said it fits (it counted 500)")
                && text.contains("the count may be wrong"),
            "{text}"
        );
        assert!(
            text.contains("switch off more layers") && text.contains("blocks_as_boxes") && text.contains("call again") && !text.contains("try again"),
            "{text}"
        );
        assert_eq!(err.extra["blocks_expanded_counted"], json!(500));
        // The same from a PDF sheet whose count said it fits.
        let sheet = cadcraft_io::SheetBlocks {
            sheet: "Model".into(),
            number: 2,
            total: 60,
            limit: 50,
            census: cadcraft_engine::render::BlockCensus { total: 0, ..Default::default() },
        };
        let err = preview::pdf_refusal(&[sheet], &[], 1_000_000);
        assert!(
            err.reason.contains("PDF sheet 2 (Model) still came out over the 50 block-piece limit") && err.next_step.contains("call again"),
            "{}",
            err.text()
        );
    }

    /// The whole refusal, measured as it is serialised, stays within the answer budget the call has (its
    /// `max_bytes`, else the server's), however many blocks the call already draws as boxes (their names are
    /// counted when they do not fit) and however long the names: as many entries as fit, the first always, and
    /// no growth from one round to the next; below the fixed text and one entry of each, that much and no more.
    #[test]
    fn the_refusal_fits_the_answer_budget_whatever_is_in_it() {
        use cadcraft_engine::render::{BlockCensus, BlockSaving, LayerOff};
        let long = "N".repeat(180);
        let blocks: Vec<BlockSaving> =
            (0..300).map(|k| BlockSaving { block: format!("{long}{k:03}"), saving: 1_000_000 - k, total_if_boxed: Some(5_000_000 - k) }).collect();
        let layers: Vec<LayerOff> =
            (0..300).map(|k| LayerOff { layer: format!("{long}L{k:03}"), saving: 1_000 - k, total_if_off: Some(5_000_000 - k) }).collect();
        let census = BlockCensus { total: 6_000_000, heaviest: blocks, layers_off: layers, total_if_listed_boxed: 4_000_000, ..Default::default() };
        let size = |e: &ToolError| e.to_value().to_string().len();
        // The least a refusal can be: the fixed text and one entry of each, the boxed names counted.
        let boxed: Vec<String> = (0..30).map(|k| format!("Already{k:02}{long}")).collect();
        let least = size(&preview::refusal(300, 6_000_000, preview::Through::Model, &census, &boxed, 0));
        for budget in [4_000usize, 20_000, 60_000] {
            let mut grown = Vec::new();
            // Round after round: the blocks drawn as boxes grow (the call names more each time).
            for round in [0usize, 8, 16, 24] {
                let names: Vec<String> = (0..round + 1).map(|k| format!("Already{k:02}{long}")).collect();
                let e = preview::refusal(300, 6_000_000, preview::Through::Model, &census, &names, budget);
                grown.push(size(&e));
                assert!(size(&e) <= budget.max(least), "budget {budget} round {round}: {} bytes", size(&e));
                assert!(e.extra["heaviest_blocks"].as_array().unwrap().len() >= 1 && e.extra["layers_that_reduce"].as_array().unwrap().len() >= 1);
                // One entry more of either list would not have fitted (unless every entry is already shown).
                let shown = e.extra["heaviest_blocks"].as_array().unwrap().len();
                if shown < 300 {
                    assert!(e.extra["heaviest_blocks_more"] == json!(300 - shown), "{budget}");
                }
            }
            assert!(grown.iter().all(|g| *g <= budget.max(least)), "{budget}: {grown:?}");
        }
        // With the names listed when they fit, summarised by count when they do not.
        let few = vec!["Tree".to_string(), "Chair".to_string()];
        let e = preview::refusal(300, 6_000_000, preview::Through::Model, &census, &few, 1_000_000);
        assert!(e.next_step.contains("already drawn as boxes in this call: Tree, Chair"), "{}", e.next_step);
        let e = preview::refusal(300, 6_000_000, preview::Through::Model, &census, &boxed, 4_000);
        assert!(e.next_step.contains("already drawn as boxes in this call: 30 blocks") && !e.next_step.contains("Already00"), "{}", e.next_step);
        // The answer rule is the budget of the picture tools' refusal (a call's max_bytes is no argument any more).
        let c = ctx(None, true);
        let d = tree_drawing(&[]);
        assert_eq!(preview::prepare(&d, &json!({}), &c).unwrap().budget, super::super::answer_cap::MAX_ANSWER_CHARS - 4096);
    }

    /// A layer whose switching off leaves nothing is an empty picture, not a way through: it is not said to
    /// fit one picture, and the refusal still says that none of the ways alone gives a complete picture. A
    /// remainder that could not be counted is never turned into "none of these", and a dimension is not said
    /// to be reducible by boxes.
    #[test]
    fn a_way_that_leaves_nothing_is_not_a_way_and_no_sentence_is_false() {
        use cadcraft_engine::doc::Handle;
        use cadcraft_engine::render::{BlockCensus, LargestRef, LayerOff};
        let big = |kind| LargestRef { handle: Handle(0x2A), kind, block: "D".into(), count: 5_000 };
        // One reference layer: switching it off leaves 0.
        let one = BlockCensus {
            total: 5_000,
            largest: Some(big("block reference")),
            reference_layers: vec!["Refs".into()],
            layers_off: vec![LayerOff { layer: "Refs".into(), saving: 5_000, total_if_off: Some(0) }],
            ..Default::default()
        };
        let e = preview::refusal(300, 5_000, preview::Through::Model, &one, &[], 1_000_000);
        assert!(!e.next_step.contains("leaves 0, which fits") && e.next_step.contains("leaves 0, an empty picture"), "{}", e.next_step);
        assert!(e.next_step.contains("none of these alone gives a complete picture"), "{}", e.next_step);
        assert_eq!(e.extra["layers_that_reduce"][0]["fits_one_picture"], json!(false));
        // A layer that leaves 20 (after an overflowing total) fits: no "none".
        let dims = BlockCensus {
            total: u64::MAX,
            largest: Some(big("dimension")),
            reference_layers: vec!["Big".into(), "Rest".into()],
            layers_off: vec![LayerOff { layer: "Big".into(), saving: u64::MAX, total_if_off: Some(20) }],
            ..Default::default()
        };
        let e = preview::refusal(300, u64::MAX, preview::Through::Model, &dims, &[], 1_000_000);
        assert!(e.next_step.contains("Big leaves 20, which fits one picture") && !e.next_step.contains("none of these"), "{}", e.next_step);
        // A dimension is not reduced by boxes; a block reference is.
        assert!(
            e.next_step.contains("blocks_as_boxes does not apply to the dimension itself and no block inside it is listed in heaviest_blocks, so only switching off the layer it is on can reduce it")
                && !e.next_step.contains("only layers or blocks_as_boxes can reduce it"),
            "{}",
            e.next_step
        );
        assert!(e.next_step.contains("blocks_as_boxes cannot shorten this"), "{}", e.next_step);
        let e = preview::refusal(300, 5_000, preview::Through::Model, &one, &[], 1_000_000);
        assert!(e.next_step.contains("only layers or blocks_as_boxes can reduce it"), "{}", e.next_step);
        // What is left could not be counted for the only layer: not "none", and the field says so.
        let unknown = BlockCensus {
            total: u64::MAX,
            largest: Some(big("block reference")),
            reference_layers: vec!["Big".into()],
            layers_off: vec![LayerOff { layer: "Big".into(), saving: u64::MAX, total_if_off: None }],
            ..Default::default()
        };
        let e = preview::refusal(300, u64::MAX, preview::Through::Model, &unknown, &[], 1_000_000);
        assert!(!e.next_step.contains("none of these") && e.next_step.contains("cannot be counted"), "{}", e.next_step);
        assert_eq!(e.extra["layers_that_reduce"][0]["left_cannot_be_counted"], json!(true));
    }

    /// A stop that arrives while the picture is being drawn ends the call as cancelled and writes nothing,
    /// for svg, png and the tile loop (a PDF is stopped the same way inside the plotter: io tests).
    #[test]
    fn a_stop_during_drawing_writes_nothing() {
        let (mut e, c, dir) = forest();
        std::fs::write(dir.join("keep.svg"), "earlier").unwrap();
        let calls = [
            ("render", json!({"output": "t"})),
            ("render", json!({"output": "t", "format": "png"})),
            ("save", json!({"path": "keep.svg"})),
            ("save", json!({"path": "s.png"})),
        ];
        for (tool, args) in calls {
            c.cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            preview::STOP_AFTER_COUNT.with(|f| f.set(true));
            let err = e.call(tool, &args, &c).map(|_| ()).unwrap_err();
            preview::STOP_AFTER_COUNT.with(|f| f.set(false));
            assert_eq!(err.code, code::CANCELLED, "{tool} {args}: {}", err.text());
        }
        assert_eq!(std::fs::read_to_string(dir.join("keep.svg")).unwrap(), "earlier");
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["keep.svg".to_string()], "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dimension past the limit: `blocks_as_boxes` does not apply to the dimension itself, but when blocks inside
    /// its block are listed in `heaviest_blocks`, drawing those as boxes reduces it (the sentence says so and names
    /// them); when none is, only the layer can. And the wording about a dimension appears only with a dimension.
    #[test]
    fn the_dimension_sentences_are_true_with_and_without_blocks_inside_it() {
        use cadcraft_engine::doc::Handle;
        use cadcraft_engine::render::{BlockCensus, BlockSaving, LargestRef};
        let dim = LargestRef { handle: Handle(0x2A), kind: "dimension", block: "D".into(), count: 6_000_001 };
        let p = BlockSaving { block: "P".into(), saving: 5_999_999, total_if_boxed: Some(2) };
        let q = BlockSaving { block: "Q".into(), saving: 10, total_if_boxed: Some(5_999_991) };
        // Block P inside the dimension, listed: "P leaves 2" and boxing it reduces the dimension.
        let inside = BlockCensus {
            total: 6_000_001,
            largest: Some(dim.clone()),
            heaviest: vec![p.clone(), q.clone()],
            total_if_listed_boxed: 1,
            largest_holds: vec!["P".into()],
            ..Default::default()
        };
        let e = preview::refusal(300, 6_000_001, preview::Through::Model, &inside, &[], 1_000_000);
        assert!(e.next_step.contains("P leaves 2"), "{}", e.next_step);
        assert!(
            e.next_step.contains("blocks_as_boxes does not apply to the dimension itself, but drawing the blocks inside it as boxes reduces it (P), and so does switching off the layer it is on"),
            "{}",
            e.next_step
        );
        assert!(!e.next_step.contains("only switching off the layer it is on can reduce it"), "{}", e.next_step);
        // The same block beyond the entries shown: said as "not listed here".
        let hidden = preview::ways_through(300, 6_000_001, preview::Through::Model, &inside, &[], preview::Shown { blocks: 0, layers: 0 }).join(" ");
        assert!(hidden.contains("reduces it (1 of the blocks not listed here (heaviest_blocks_more))"), "{hidden}");
        // Nothing inside the dimension is listed: only the layer can reduce it.
        let outside = BlockCensus { largest_holds: Vec::new(), ..inside.clone() };
        let e = preview::refusal(300, 6_000_001, preview::Through::Model, &outside, &[], 1_000_000);
        assert!(
            e.next_step.contains("blocks_as_boxes does not apply to the dimension itself and no block inside it is listed in heaviest_blocks, so only switching off the layer it is on can reduce it"),
            "{}",
            e.next_step
        );
        // The parenthesis about a dimension only when a dimension is the largest object.
        let none = |largest| BlockCensus { total: 900, largest, ..Default::default() };
        let e = preview::refusal(300, 900, preview::Through::Model, &none(Some(dim)), &[], 1_000_000);
        assert!(e.next_step.contains("(a dimension is drawn from its own block, and that block is not drawn as a box)"), "{}", e.next_step);
        let e = preview::refusal(300, 900, preview::Through::Model, &none(None), &[], 1_000_000);
        assert!(
            e.next_step.contains("refers to no block") && !e.next_step.contains("a dimension is drawn") && !e.next_step.contains("definition"),
            "{}",
            e.next_step
        );
    }

    /// "for N of the layers and blocks above" counts only what is shown; with entries the budget did not show it
    /// says "N layers or blocks, some not listed here".
    #[test]
    fn the_cannot_be_counted_sentence_counts_only_what_is_shown() {
        use cadcraft_engine::render::{BlockCensus, LayerOff};
        let layers: Vec<LayerOff> = (0..3).map(|k| LayerOff { layer: format!("L{k}"), saving: u64::MAX, total_if_off: None }).collect();
        let c = BlockCensus { total: u64::MAX, reference_layers: vec!["L0".into(), "L1".into()], layers_off: layers, ..Default::default() };
        let all = preview::ways_through(300, u64::MAX, preview::Through::Layout, &c, &[], preview::Shown { blocks: 0, layers: 3 }).join(" ");
        assert!(all.contains("for 3 of the layers and blocks above what would be left cannot be counted"), "{all}");
        let part = preview::ways_through(300, u64::MAX, preview::Through::Layout, &c, &[], preview::Shown { blocks: 0, layers: 1 }).join(" ");
        assert!(part.contains("for 3 layers or blocks, some not listed here, what would be left cannot be counted"), "{part}");
    }

    /// `blocks_as_boxes` given to a save of a drawing file is not refused (the save is valid) but the answer says it
    /// was not used and why.
    #[test]
    fn a_blocks_as_boxes_given_to_a_drawing_file_save_says_it_was_not_used() {
        install_io();
        let (mut e, c, dir) = forest();
        let note = cadcraft_engine::BOXES_NOT_USED;
        assert!(note.contains("applies only when a picture or PDF is made") && note.contains("saved complete"), "{note}");
        let s = &mut e.docs.list[0].session;
        for (cmd, params) in [
            ("saveas", json!({"path": dir.join("s.dxf").to_string_lossy(), "blocks_as_boxes": ["Tree"]})),
            ("qsave", json!({"path": dir.join("s2.dxf").to_string_lossy(), "blocks_as_boxes": ["Tree"]})),
            ("document.bytes", json!({"format": "dxf", "blocks_as_boxes": ["Tree"]})),
            ("export", json!({"path": dir.join("x.dxf").to_string_lossy(), "blocks_as_boxes": ["Tree"]})),
        ] {
            let r = s.execute(cmd, &params).unwrap_or_else(|e| panic!("{cmd}: {e}"));
            assert_eq!((r["blocks_as_boxes_used"].clone(), r["blocks_as_boxes_note"].as_str()), (json!(false), Some(note)), "{cmd}: {r}");
        }
        // Without it, nothing is said.
        let r = s.execute("document.bytes", &json!({"format": "dxf"})).unwrap();
        assert!(r.get("blocks_as_boxes_note").is_none(), "{r}");
        // The tool: save to dxf / dwg.
        let r = e.call("save", &json!({"path": "t.dxf", "blocks_as_boxes": ["Tree"]}), &c).unwrap().value;
        assert_eq!((r["blocks_as_boxes_used"].clone(), r["blocks_as_boxes_note"].as_str()), (json!(false), Some(note)), "{r}");
        for f in ["t2.dxf", "t3.dwg"] {
            let r = e.call("save", &json!({"path": f, "blocks_as_boxes": ["Tree"]}), &c).unwrap().value;
            assert_eq!((r["blocks_as_boxes_used"].clone(), r["blocks_as_boxes_note"].as_str()), (json!(false), Some(note)), "{f}: {r}");
        }
        let r = e.call("save", &json!({"path": "t4.dxf"}), &c).unwrap().value;
        assert!(r.get("blocks_as_boxes_note").is_none(), "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The answer budget the refusals are kept within has the same floor the runtime trims the answer to.
    #[test]
    fn the_answer_budget_is_the_answer_rule() {
        // (item 26, rule 2: one answer size, the platform's; a call's max_bytes is no argument any more)
        let c = ctx(None, true);
        assert_eq!(preview::answer_budget(&json!({}), &c), super::super::answer_cap::MAX_ANSWER_CHARS - 4096);
    }

    /// A name in `blocks_as_boxes` that is no block of the drawing is refused in words naming it
    /// (never ignored), nothing is drawn or written, and the nearest names are offered.
    #[test]
    fn an_unknown_block_name_is_refused_naming_it() {
        let (mut e, c, dir) = forest();
        for tool_args in [
            ("render", json!({"blocks_as_boxes": ["Tre", "tree"]})),
            ("save", json!({"path": "u.svg", "blocks_as_boxes": ["Tre"]})),
            ("save", json!({"path": "u.pdf", "blocks_as_boxes": ["Tre"]})),
        ] {
            let err = e.call(tool_args.0, &tool_args.1, &c).map(|_| ()).unwrap_err();
            assert_eq!(err.code, code::NOT_FOUND, "{}", tool_args.1);
            assert!(
                err.reason.contains("`Tre`") && err.reason.contains("not a block of this drawing") && !err.reason.contains("`tree`"),
                "{}",
                err.reason
            );
            assert_eq!(err.extra["unknown_blocks"], json!(["Tre"]));
            assert_eq!(err.extra["closest"]["Tre"][0], json!("Tree"));
            assert!(
                err.next_step.contains("inspect section \"blocks\"")
                    && err.next_step.contains("call again with blocks_as_boxes names taken from that list"),
                "{}",
                err.next_step
            );
        }
        assert!(!dir.join("u.svg").exists() && !dir.join("u.pdf").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each tile is its own picture: the tiles that fit are drawn and written, a tile over the limit
    /// is not (no file, an existing file at its path untouched) and its entry says so with its own
    /// figures. Asked for one tile, the refusal is the call's error.
    #[test]
    fn tiles_that_fit_are_written_and_a_tile_over_the_limit_is_refused_on_its_own() {
        use cadcraft_engine::doc::Common;
        use cadcraft_engine::geom::Vec3;
        let dir = scratch("tiles-limit");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        let d = e.docs.list[0].session.doc_mut().unwrap();
        d.blocks.insert("Tree".into(), tree_drawing(&[]).blocks["Tree"].clone());
        // 40 references (200 pieces) on the left, 2 (10 pieces) far right.
        for k in 0..42 {
            let x = if k < 40 { f64::from(k) * 20.0 } else { 5_000.0 + f64::from(k) * 20.0 };
            let mut one = tree_array(1, 1);
            if let EntityKind::Insert(i) = &mut one {
                i.insert = Vec3::new(x, 0.0, 0.0);
            }
            d.add(&Space::Model, Common::default(), one).unwrap();
        }
        let _limit = preview::lower_limit(100);
        std::fs::write(dir.join("t-c0r0.svg"), "earlier").unwrap();
        let r = e.call("render", &json!({"tiles": {"cols": 2, "rows": 1}, "output": "t.svg"}), &c).unwrap().value;
        let t = r["tiles"].as_array().unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0]["picture_made"], json!(false));
        assert_eq!(t[0]["refused"]["code"], json!("too_large"));
        assert_eq!(t[0]["refused"]["blocks_expanded_total"], json!(200));
        assert!(t[0].get("saved").is_none() && t[0].get("svg").is_none());
        assert_eq!(t[1]["blocks_expanded_total"], json!(10));
        assert!(t[1]["saved"]["path"].as_str().unwrap().ends_with("t-c1r0.svg"), "{}", t[1]);
        assert!(dir.join("t-c1r0.svg").is_file());
        assert_eq!(std::fs::read_to_string(dir.join("t-c0r0.svg")).unwrap(), "earlier");
        // Inline: the refused tile carries no picture, the other does.
        let r = e.call("render", &json!({"tiles": {"cols": 2, "rows": 1}}), &c).unwrap().value;
        assert!(r["tiles"][0].get("svg").is_none() && r["tiles"][0]["refused"]["code"] == json!("too_large"));
        assert!(r["tiles"][1]["svg"].as_str().unwrap().contains("<polyline"));
        let r = e.call("render", &json!({"tiles": {"cols": 2, "rows": 1}, "format": "png"}), &c).unwrap();
        assert_eq!(r.extra.len(), 1, "one image: the tile that fits");
        // One tile asked for: the call's error.
        let err = e.call("render", &json!({"tiles": {"cols": 2, "rows": 1}, "tile": [0, 0], "output": "one.svg"}), &c).map(|_| ()).unwrap_err();
        assert_eq!(err.code, code::TOO_LARGE);
        assert!(!dir.join("one-c0r0.svg").exists() && !dir.join("one.svg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PDF is one file: if any sheet is over the limit no PDF is written (an existing file at the
    /// path stays), the refusal names the sheets over the limit with their page numbers and gives each
    /// sheet's own figures; with the block drawn as boxes the file is made.
    #[test]
    fn a_pdf_with_a_sheet_over_the_limit_is_not_written_and_names_the_sheets() {
        use cadcraft_engine::doc::Common;
        let dir = scratch("pdf-limit");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        let d = e.docs.list[0].session.doc_mut().unwrap();
        d.blocks.insert("Tree".into(), tree_drawing(&[]).blocks["Tree"].clone());
        let names: Vec<String> = d.layouts.iter().map(|l| l.name.clone()).collect();
        assert!(names.len() >= 2, "{names:?}");
        d.add(&Space::Model, Common::default(), tree_array(1, 1)).unwrap();
        d.add(&Space::Paper(names[0].clone()), Common::default(), tree_array(1, 1)).unwrap();
        d.add(&Space::Paper(names[1].clone()), Common::default(), tree_array(10, 10)).unwrap();
        let _limit = preview::lower_limit(50);
        std::fs::write(dir.join("book.pdf"), "earlier").unwrap();
        let err = e.call("save", &json!({"path": "book.pdf", "space": "all"}), &c).map(|_| ()).unwrap_err();
        assert_eq!(err.code, code::TOO_LARGE);
        assert_eq!(std::fs::read_to_string(dir.join("book.pdf")).unwrap(), "earlier");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(err.extra["sheet_numbers_over_limit"], json!([3]));
        assert!(err.reason.contains(&format!("sheet 3 ({}) needs 500", names[1])) && err.reason.contains("no PDF was written"), "{}", err.reason);
        assert_eq!(err.extra["sheets_over_limit"][0]["sheet_number"], json!(3));
        assert_eq!(err.extra["sheets_over_limit"][0]["blocks_expanded_total"], json!(500));
        assert_eq!(err.extra["sheets_over_limit"][0]["heaviest_blocks"][0]["blocks_expanded_total_if_boxed"], json!(1));
        assert_eq!(err.extra["sheets_within_limit"].as_array().unwrap().len(), 2);
        assert!(words(&err.to_value()).contains("only places the drawing on the page"));
        // Boxes: the sheet is one piece, the file is written over the earlier one (kept as OLD_).
        let r = e.call("save", &json!({"path": "book.pdf", "space": "all", "blocks_as_boxes": ["Tree"]}), &c).unwrap().value;
        let saved = &r["saved"][0];
        assert_eq!(saved["blocks_drawn_as_boxes"], json!([{"block": "Tree", "outlines_drawn": 3}]));
        assert_eq!(saved["sheets"].as_array().unwrap().len(), 3);
        assert!(std::fs::read(dir.join("book.pdf")).unwrap().starts_with(b"%PDF"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nothing under the limit changes: a drawing with block references is drawn as before, the
    /// answer is the build's count, and no refusal fields appear.
    #[test]
    fn under_the_limit_the_answer_is_the_count_and_nothing_else() {
        let (mut e, c, dir) = forest();
        let r = e.call("render", &json!({}), &c).unwrap().value;
        let tile = &r["tiles"][0];
        assert_eq!(tile["blocks_expanded_total"], json!(4_515));
        for k in ["refused", "picture_made", "ways_through", "blocks_truncated", "blocks_drawn_as_boxes", "heaviest_blocks"] {
            assert!(tile.get(k).is_none(), "{k}: {tile}");
        }
        let r = e.call("save", &json!({"path": "all.svg"}), &c).unwrap().value;
        assert_eq!(r["saved"][0]["blocks_expanded_total"], json!(4_515));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The refusal of a count that overflows says the words and never a number; above 2^53 a decimal
    /// string (a JSON client reads numbers as doubles), up to it a number.
    #[test]
    fn a_count_that_overflows_answers_the_words_and_no_number() {
        use cadcraft_engine::render::{BlockCensus, BlockSaving, LargestRef, LayerOff};
        let words_only = "more than can be counted (nested references multiply past 1.8e19)";
        let huge = BlockCensus {
            total: u64::MAX,
            largest: Some(LargestRef { handle: cadcraft_engine::doc::Handle(0x2A), kind: "block reference", block: "L0".into(), count: u64::MAX }),
            ..Default::default()
        };
        let e = preview::refusal(300, u64::MAX, preview::Through::Model, &huge, &[], 1_000_000);
        let text = format!("{} {}", e.to_value(), e.text());
        assert!(!text.contains("18446744073709551615") && !text.contains("at least") && !text.contains("render with tiles"), "{text}");
        assert_eq!(e.extra["blocks_expanded_total"], json!(words_only));
        assert_eq!(e.extra["largest_object"]["blocks_expanded_total"], json!(words_only));
        assert!(e.reason.contains(words_only));
        let census = |total| BlockCensus { total, ..Default::default() };
        let e = preview::refusal(300, (1u64 << 53) + 1, preview::Through::Model, &census((1u64 << 53) + 1), &[], 1_000_000);
        assert_eq!(e.extra["blocks_expanded_total"], json!("9007199254740993"));
        let e = preview::refusal(300, 1u64 << 53, preview::Through::Model, &census(1u64 << 53), &[], 1_000_000);
        assert_eq!(e.extra["blocks_expanded_total"], json!(1u64 << 53));
        // The tables carry the same types.
        let tables = BlockCensus {
            total: 1u64 << 60,
            layers_off: vec![
                LayerOff { layer: "A".into(), saving: 5, total_if_off: Some(1u64 << 60) },
                LayerOff { layer: "B".into(), saving: (1u64 << 60) - 7, total_if_off: Some(7) },
            ],
            heaviest: vec![
                BlockSaving { block: "Big".into(), saving: u64::MAX, total_if_boxed: None },
                BlockSaving { block: "Small".into(), saving: 5, total_if_boxed: Some(9) },
            ],
            total_if_listed_boxed: 9,
            ..Default::default()
        };
        let e = preview::refusal(300, 1u64 << 60, preview::Through::Model, &tables, &[], 1_000_000);
        assert_eq!(e.extra["layers_that_reduce"][0]["blocks_expanded_total_if_off"], json!("1152921504606846976"));
        assert_eq!(e.extra["layers_that_reduce"][1]["blocks_expanded_total_if_off"], json!(7));
        assert_eq!(e.extra["heaviest_blocks"][0]["saves"], json!(words_only));
        assert!(e.extra["heaviest_blocks"][0].get("blocks_expanded_total_if_boxed").is_none(), "no after-figure when the saving overflowed");
        assert_eq!(e.extra["heaviest_blocks"][1]["blocks_expanded_total_if_boxed"], json!(9));
        assert_eq!(e.extra["heaviest_blocks_all_boxed"], json!({"blocks": 2, "blocks_expanded_total": 9, "fits_one_picture": true}));
    }

    /// When boxing every block still does not fit, the refusal lists every block that saves anything,
    /// in order, and says plainly that boxes alone are not enough; a layout and a PDF get their own
    /// words about windows.
    #[test]
    fn when_even_boxing_every_block_does_not_fit_it_says_so() {
        use cadcraft_engine::render::{BlockCensus, BlockSaving};
        let census = BlockCensus {
            total: 2_100,
            heaviest: vec![
                BlockSaving { block: "A".into(), saving: 1_100, total_if_boxed: Some(1_000) },
                BlockSaving { block: "B".into(), saving: 600, total_if_boxed: Some(1_500) },
            ],
            total_if_listed_boxed: 700,
            ..Default::default()
        };
        let e = preview::refusal(300, 2_100, preview::Through::Model, &census, &[], 1_000_000);
        let ways = words(&e.to_value());
        assert!(ways.contains("A leaves 1000; B leaves 1500"), "{ways}");
        assert!(ways.contains("still leaves 700, more than 300: boxes alone do not give a complete picture"), "{ways}");
        assert_eq!(e.extra["heaviest_blocks_all_boxed"], json!({"blocks": 2, "blocks_expanded_total": 700, "fits_one_picture": false}));
        let layout =
            preview::ways_through(300, 2100, preview::Through::Layout, &BlockCensus::default(), &[], preview::Shown::all(&BlockCensus::default()))
                .join(" ");
        assert!(layout.contains("viewport: <handle>") && layout.contains("does not reduce"), "{layout}");
        let pdf = preview::ways_through(300, 2100, preview::Through::Pdf, &BlockCensus::default(), &[], preview::Shown::all(&BlockCensus::default()))
            .join(" ");
        assert!(pdf.contains("only places the drawing on the page"), "{pdf}");
    }

    /// The picture limit is said once, in the instructions (item 29.9, S4): what a picture over the limit does (no picture, no file),
    /// what each field that can be a number or a string is, what `blocks_as_boxes` draws and what the answer names; it never tells the
    /// agent to change the drawing to get a picture, and the old vocabulary of a cut picture is gone. `render` and `save` point to it.
    #[test]
    fn the_descriptions_document_the_limit_and_the_boxes() {
        let d = PICTURE_LIMIT;
        for field in [
            "blocks_expanded_total",
            "blocks_expanded_limit",
            "largest_object.blocks_expanded_total",
            "blocks_expanded_total_if_off",
            "heaviest_blocks",
            "blocks_expanded_total_if_boxed",
            "decimal string above 2^53",
            "more than can be counted",
            "blocks_as_boxes",
            "blocks_drawn_as_boxes",
            "ONE outline",
            "NOT made",
            "too_large",
            "2,000,000 block pieces",
        ] {
            assert!(d.contains(field), "{field}");
        }
        for gone in ["blocks_truncated", "blocks_not_drawn", "is the first", "went past the limit"] {
            assert!(!d.contains(gone), "the limit still describes a cut picture: {gone}");
        }
        let defs = definitions();
        for tool in ["render", "save"] {
            let t = defs.iter().find(|t| t["name"] == tool).unwrap();
            let desc = t["description"].as_str().unwrap();
            assert!(desc.contains("picture limit in the instructions"), "{tool}: {desc}");
            for text in [d, desc] {
                for edit in ["explode", "arrayrect", "discard", "undo", "execute", "batch"] {
                    assert!(!text.contains(edit), "{tool} names an editing route: {edit}");
                }
            }
            assert!(t["inputSchema"]["properties"].get("blocks_as_boxes").is_some(), "{tool}");
            // (said once: the long text is not repeated in a tool's description)
            assert!(!desc.contains("decimal string above 2^53"), "{tool} repeats the limit");
        }
        let save = defs.iter().find(|t| t["name"] == "save").unwrap()["description"].as_str().unwrap().to_string();
        assert!(save.contains("sheet_numbers_over_limit") && save.contains("no PDF is written"), "{save}");
    }

    /// Annotative dimensions are drawn from their definition, so a drawing of them is a complete
    /// picture (the build expands nothing) even though the stored blocks they name hold more than
    /// the limit: render and save (svg and png) still DRAW it (a count that read the
    /// block table naively would refuse a picture the build draws whole).
    #[test]
    fn a_picture_of_annotative_dimensions_is_still_drawn() {
        use cadcraft_engine::doc::{AnnoScale, Block, Common, Dimension, Entity, Handle, Line};
        use cadcraft_engine::geom::Vec3;
        let dir = scratch("annotative-dims");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        let d = e.docs.list[0].session.doc_mut().unwrap();
        // 50,000 lines in the block each dimension names: 41 dimensions would count 2,050,041 > 2,000,000.
        let mut b = Block::new("DB");
        for k in 0..50_000u64 {
            b.entities.push(Entity::new(Handle(10_000 + k), EntityKind::Line(Line { a: Vec3::ZERO, b: Vec3::new(1.0, 1.0, 0.0) })));
        }
        d.blocks.insert("DB".into(), std::sync::Arc::new(b));
        let annotative = Common { anno_scales: vec![AnnoScale::new("1:1", 1.0, 1.0)], ..Common::default() };
        let dims = |d: &mut Drawing, common: &Common| {
            for k in 0..41 {
                let at = f64::from(k) * 20.0;
                let dim = Dimension {
                    kind: cadcraft_engine::doc::DimKind::Linear { rotation: 0.0 },
                    defpt: Vec3::new(at, 2.0, 0.0),
                    insertion_point: Vec3::ZERO,
                    text_mid: Vec3::ZERO,
                    p13: Vec3::new(at, 0.0, 0.0),
                    p14: Vec3::new(at + 10.0, 0.0, 0.0),
                    p15: Vec3::ZERO,
                    p16: Vec3::ZERO,
                    text: String::new(),
                    style: "Standard".into(),
                    measurement: 0.0,
                    text_rotation: 0.0,
                    user_text_pos: false,
                    block: Some("DB".into()),
                    overrides: Default::default(),
                    assoc: Vec::new(),
                    marks: Default::default(),
                };
                d.add(&Space::Model, common.clone(), EntityKind::Dimension(dim)).unwrap();
            }
        };
        // The same dimensions, not annotative, take the stored block's entities: that is the count
        // a naive reading of the block table gives, over the limit.
        let mut plain = d.clone();
        dims(&mut plain, &Common::default());
        let naive = cadcraft_engine::render::count_space(&plain, &Space::Model, false);
        assert_eq!(naive, 41 * 50_000);
        assert!(naive > cadcraft_engine::render::MAX_BLOCK_EXPANSION as u64);
        dims(d, &annotative);
        let r = e.call("render", &json!({}), &c).unwrap().value;
        let tile = &r["tiles"][0];
        assert_eq!(tile["blocks_expanded_total"], json!(0), "{tile}");
        assert!(
            tile["svg"].as_str().is_some_and(|s| s.contains("<polyline")) && tile.get("refused").is_none() && tile.get("ways_through").is_none(),
            "{tile}"
        );
        let r = e.call("render", &json!({"format": "png"}), &c).unwrap().value;
        assert!(r["tiles"][0].get("refused").is_none() && r["tiles"][0]["blocks_expanded_total"] == json!(0), "{r}");
        assert_eq!(r["returned"], json!(1));
        for f in ["a.svg", "a.png"] {
            let r = e.call("save", &json!({"path": f}), &c).unwrap().value;
            let saved = &r["saved"][0];
            assert_eq!(saved["blocks_expanded_total"], json!(0), "{f}: {saved}");
            assert!(saved.get("refused").is_none() && saved.get("ways_through").is_none() && dir.join(f).is_file(), "{f}: {saved}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One reference that alone needs more than the limit is expanded whole in every window that
    /// touches it. The refusal names it (handle, kind, block, count), says windows cannot split it,
    /// does not advise windows, and offers only what leaves the drawing as it is: the layer the
    /// references are on, whose switching off really reduces the build to the figure given, the block
    /// drawn as boxes (the figure given is what a build with it expands), and reading.
    #[test]
    fn one_object_over_the_limit_is_named_and_only_routes_that_leave_the_drawing_are_offered() {
        use cadcraft_engine::doc::Common;
        let c = ctx(None, true);
        let cap = 300;
        // A 30 x 30 array on "Refs" (900 copies x 5 = 4,500) and three small references on "Small" (15).
        let mut d = tree_drawing(&["Refs", "Small", "Other"]);
        let big = d.add(&Space::Model, Common { layer: "Refs".into(), ..Common::default() }, tree_array(30, 30)).unwrap();
        for _ in 0..3 {
            d.add(&Space::Model, Common { layer: "Small".into(), ..Common::default() }, tree_array(1, 1)).unwrap();
        }
        let mut prep = preview::prepare(&d, &json!({"space": "Model"}), &c).unwrap();
        prep.block_cap = cap;
        let note = refused(&prep, &c);
        assert_eq!(note["blocks_expanded_total"], json!(4_515));
        assert_eq!(
            note["largest_object"],
            json!({"handle": big.hex(), "kind": "array of block references (MINSERT)", "block": "Tree", "blocks_expanded_total": 4_500, "fits_one_picture": false})
        );
        let ways = words(&note);
        assert!(ways.contains("windows and tiles cannot complete this"), "{ways}");
        assert!(ways.contains(&big.hex()) && ways.contains("block Tree") && ways.contains("4500"), "{ways}");
        assert!(!ways.contains("at least") && !ways.contains("draw it in windows"), "windows are not advised: {ways}");
        assert!(ways.contains("reading is not affected"), "{ways}");
        for edit in ["explode", "arrayrect", "undo", "discard", ".dwg", ".dxf", "edit", "execute", "batch"] {
            assert!(!ways.contains(edit) && !note.to_string().contains(edit), "an editing route is offered: {edit}");
        }
        // Windows really do not help: every tile that reaches the array is over the limit.
        let mut cut = 0;
        let tiles = preview::tiles(&prep.window, &json!({"tiles": {"cols": 6, "rows": 6}})).unwrap();
        for (_, win) in &tiles {
            cut += usize::from(prep.expansions(win, &c).unwrap() > cap as u64);
        }
        assert!(cut >= 6, "{cut}");
        // The layer route: "Refs" off leaves the 15 of the small ones, the figure the answer gave,
        // and a build with that layer off takes exactly that, under the limit.
        assert_eq!(
            note["layers_that_reduce"][0],
            json!({"layer": "Refs", "saves": 4_500, "blocks_expanded_total_if_off": 15, "fits_one_picture": true})
        );
        assert!(ways.contains("Refs leaves 15, which fits one picture"), "{ways}");
        let mut off = preview::prepare(&d, &json!({"space": "Model", "layers_off": ["REFS"]}), &c).unwrap();
        off.block_cap = cap;
        assert_eq!(off.list_for(&off.window, 800.0, &c).unwrap().expanded, 15);
        // The box route: the figure given is what a build with the block as boxes expands.
        assert_eq!(
            note["heaviest_blocks"],
            json!([{"block": "Tree", "saves": 4_511, "blocks_expanded_total_if_boxed": 4, "fits_one_picture": true}])
        );
        let mut boxed = preview::prepare(&d, &json!({"space": "Model", "blocks_as_boxes": ["Tree"]}), &c).unwrap();
        boxed.block_cap = cap;
        assert_eq!(boxed.list_for(&boxed.window, 800.0, &c).unwrap().expanded, 4);

        // Two big arrays on two layers: no layer leaves a picture that fits, and the block as boxes does.
        let mut d = tree_drawing(&["Refs", "Other"]);
        d.add(&Space::Model, Common { layer: "Refs".into(), ..Common::default() }, tree_array(30, 30)).unwrap();
        d.add(&Space::Model, Common { layer: "Other".into(), ..Common::default() }, tree_array(30, 30)).unwrap();
        let mut prep = preview::prepare(&d, &json!({"space": "Model"}), &c).unwrap();
        prep.block_cap = cap;
        let note = refused(&prep, &c);
        for l in note["layers_that_reduce"].as_array().unwrap() {
            assert_eq!(l["fits_one_picture"], json!(false));
        }
        assert_eq!(note["heaviest_blocks_all_boxed"], json!({"blocks": 1, "blocks_expanded_total": 2, "fits_one_picture": true}));
        assert!(!words(&note).contains("none of these alone"), "boxes fit: {}", words(&note));
        // Boxes that do not fit either: 400 arrays each one piece, limit 300, one layer.
        let mut d = tree_drawing(&["Refs"]);
        for _ in 0..400 {
            d.add(&Space::Model, Common { layer: "Refs".into(), ..Common::default() }, tree_array(1, 1)).unwrap();
        }
        let mut prep = preview::prepare(&d, &json!({"space": "Model"}), &c).unwrap();
        prep.block_cap = 300;
        let note = refused(&prep, &c);
        assert_eq!(note["heaviest_blocks_all_boxed"], json!({"blocks": 1, "blocks_expanded_total": 400, "fits_one_picture": false}));
        let ways = words(&note);
        // Windows still help here (no single object is over the limit), so only the boxes' own words.
        assert!(ways.contains("boxes alone do not give a complete picture") && ways.contains("draw it in windows"), "{ways}");
    }

    /// Which layer to switch off: the build takes one expansion for every entity of a block before
    /// it looks at the entity's layer, so switching off the layer of a block's CONTENTS reduces
    /// nothing and only the layer the REFERENCES are on does. The answer says so, lists the
    /// reference layers with what each leaves, and the advised route really reduces the build's
    /// count; when every reference is on one layer it says there is no split into passes.
    #[test]
    fn the_layer_advice_names_the_reference_layers_and_it_reduces_the_build() {
        use cadcraft_engine::doc::{Block, Common, Entity, Handle, Insert, Layer, Line};
        use cadcraft_engine::geom::Vec3;
        let c = ctx(None, true);
        let mut d = Drawing::new_metric();
        for n in ["Trees", "Bark", "Shrubs"] {
            d.layers.push(Layer { name: n.into(), on: true, ..Default::default() });
        }
        let mut b = Block::new("Tree");
        for k in 0..4u64 {
            let mut e = Entity::new(Handle(900 + k), EntityKind::Line(Line { a: Vec3::ZERO, b: Vec3::new(3.0, 4.0, 0.0) }));
            e.common = Common { layer: "Bark".into(), ..Common::default() };
            b.entities.push(e);
        }
        d.blocks.insert("Tree".into(), std::sync::Arc::new(b));
        let tree = |x: f64| {
            EntityKind::Insert(Insert {
                block: "Tree".into(),
                insert: Vec3::new(x, 0.0, 0.0),
                scale: Vec3::new(1.0, 1.0, 1.0),
                rotation: 0.0,
                attribs: vec![],
                cols: 1,
                rows: 1,
                col_spacing: 0.0,
                row_spacing: 0.0,
            })
        };
        for k in 0..60 {
            let layer = if k % 3 == 0 { "Shrubs" } else { "Trees" };
            d.add(&Space::Model, Common { layer: layer.into(), ..Common::default() }, tree(f64::from(k) * 10.0)).unwrap();
        }
        let mut prep = preview::prepare(&d, &json!({"space": "Model"}), &c).unwrap();
        prep.block_cap = 100;
        let note = refused(&prep, &c);
        // 60 references, each its copy and 4 entities.
        assert_eq!(note["blocks_expanded_total"], json!(300));
        assert_eq!(note["reference_layers"], json!(["Shrubs", "Trees"]));
        assert_eq!(
            note["layers_that_reduce"],
            json!([
                {"layer": "Trees", "saves": 200, "blocks_expanded_total_if_off": 100, "fits_one_picture": true},
                {"layer": "Shrubs", "saves": 100, "blocks_expanded_total_if_off": 200, "fits_one_picture": false}
            ])
        );
        let ways = words(&note);
        assert!(ways.contains("switch off the layer the block references are on"), "{ways}");
        assert!(ways.contains("Switching off the layers of the references' contents does not reduce the count"), "{ways}");
        assert!(ways.contains("Trees leaves 100, which fits one picture; Shrubs leaves 200"), "{ways}");
        assert!(!ways.contains("Bark"), "the contents' layer is not advised: {ways}");
        // The advice is right: the references' layer off cuts the build's count to what is said, the
        // contents' layer off changes nothing.
        let built = |args: Value| {
            let mut a = json!({"space": "Model"});
            a.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
            let mut p = preview::prepare(&d, &a, &c).unwrap();
            p.block_cap = usize::MAX;
            p.list_for(&p.window, 800.0, &c).unwrap().expanded
        };
        assert_eq!(built(json!({})), 300);
        assert_eq!(built(json!({"layers_off": ["Bark"]})), 300);
        assert_eq!(built(json!({"layers_off": ["Trees"]})), 100);
        assert_eq!(built(json!({"layers_off": ["Shrubs"]})), 200);
        assert_eq!(built(json!({"layers_off": ["Trees", "Shrubs"]})), 0);
        // Every reference on one layer: said so, and no list of layers that split anything.
        let mut one = Drawing::new_metric();
        one.layers.push(Layer { name: "Trees".into(), on: true, ..Default::default() });
        one.blocks.insert("Tree".into(), d.blocks["Tree"].clone());
        for k in 0..60 {
            one.add(&Space::Model, Common { layer: "Trees".into(), ..Common::default() }, tree(f64::from(k) * 10.0)).unwrap();
        }
        let mut prep = preview::prepare(&one, &json!({"space": "Model"}), &c).unwrap();
        prep.block_cap = 100;
        let note = refused(&prep, &c);
        let ways = words(&note);
        assert!(ways.contains("every block reference is on one layer (Trees)") && ways.contains("cannot split the drawing into passes"), "{ways}");
    }

    /// An array of more than 10,000 columns is drawn short; every answer that draws says so
    /// (also when nothing is truncated) and names the way to draw all of it.
    #[test]
    fn an_array_drawn_short_is_reported() {
        use cadcraft_engine::doc::{Block, Common, Entity, Handle, Insert, Line};
        use cadcraft_engine::geom::Vec3;
        let c = ctx(None, true);
        let mut d = Drawing::new_metric();
        let mut b = Block::new("Pole");
        b.entities.push(Entity::new(Handle(900), EntityKind::Line(Line { a: Vec3::ZERO, b: Vec3::new(0.0, 4.0, 0.0) })));
        d.blocks.insert("Pole".into(), std::sync::Arc::new(b));
        let array = |cols: u32| {
            EntityKind::Insert(Insert {
                block: "Pole".into(),
                insert: Vec3::ZERO,
                scale: Vec3::new(1.0, 1.0, 1.0),
                rotation: 0.0,
                attribs: vec![],
                cols,
                rows: 1,
                col_spacing: 2.0,
                row_spacing: 0.0,
            })
        };
        let h = d.add(&Space::Model, Common::default(), array(12_000)).unwrap();
        let prep = preview::prepare(&d, &json!({"space": "Model"}), &c).unwrap();
        let list = prep.list_for(&prep.window, 800.0, &c).unwrap();
        assert_eq!(list.prims.len(), 10_000);
        let note = prep.blocks_note(list.expanded, &prep.census(&prep.window, None, &c).unwrap());
        assert_eq!(
            note["arrays_clamped"],
            json!([{"handle": h.hex(), "block": "Pole", "cols": 12_000, "rows": 1, "drawn_cols": 10_000, "drawn_rows": 1}])
        );
        let text = note["arrays_clamped_note"].as_str().unwrap();
        assert!(text.contains("drawn short") && text.contains("10,000 columns and 10,000 rows"), "{text}");
        assert!(!text.contains("arrayrect") && !text.contains("explode") && text.contains("No way to draw more"), "{text}");
        // An array within the limit says nothing.
        let mut ok = d.clone();
        ok.remove_entity(h);
        ok.add(&Space::Model, Common::default(), array(9_000)).unwrap();
        let prep = preview::prepare(&ok, &json!({"space": "Model"}), &c).unwrap();
        let list = prep.list_for(&prep.window, 800.0, &c).unwrap();
        let note = prep.blocks_note(list.expanded, &prep.census(&prep.window, None, &c).unwrap());
        assert!(note.get("arrays_clamped").is_none() && note["blocks_expanded_total"] == json!(18_000), "{note}");
    }

    /// A PDF answer gives each sheet's figures and totals that add up, the blocks drawn as boxes over
    /// all sheets, and (past the limit) the refusal names the sheets over it by number.
    #[test]
    fn a_pdf_note_gives_the_sheets_figures_and_they_add_up() {
        use cadcraft_engine::doc::{Block, Common, Entity, Handle, Insert, Line};
        use cadcraft_engine::geom::Vec3;
        let mut d = Drawing::new_metric();
        let mut b = Block::new("A");
        b.entities.push(Entity::new(Handle(900), EntityKind::Line(Line { a: Vec3::ZERO, b: Vec3::new(1.0, 1.0, 0.0) })));
        d.blocks.insert("A".into(), std::sync::Arc::new(b));
        let array = |cols: u32, rows: u32| {
            EntityKind::Insert(Insert {
                block: "A".into(),
                insert: Vec3::ZERO,
                scale: Vec3::new(1.0, 1.0, 1.0),
                rotation: 0.0,
                attribs: vec![],
                cols,
                rows,
                col_spacing: 2.0,
                row_spacing: 2.0,
            })
        };
        // The model needs 2 x 100 = 200 and the layout's own reference 2 x 20 = 40, with a limit of 50.
        d.add(&Space::Model, Common::default(), array(10, 10)).unwrap();
        d.add(&Space::Paper("Layout1".into()), Common::default(), array(5, 4)).unwrap();
        let spaces = [Space::Model, Space::Paper("Layout1".into())];
        let o = cadcraft_io::PdfOptions { max_block_expansion: 50, complete_only: true, ..Default::default() };
        let cadcraft_io::Plot::TooBig(sheets) = cadcraft_io::pdf::pdf_sheets_with_blocks(&d, &spaces, &o).unwrap() else { panic!("a file was made") };
        let err = preview::pdf_refusal(&sheets, &[], 1_000_000);
        assert_eq!(err.extra["sheet_numbers_over_limit"], json!([1]));
        assert_eq!(err.extra["blocks_expanded_total"], json!(200));
        assert_eq!(err.extra["sheets_over_limit"][0]["largest_object"]["kind"], json!("array of block references (MINSERT)"));
        assert_eq!(err.extra["sheets_within_limit"], json!([{"sheet_number": 2, "sheet": "Layout1", "blocks_expanded_total": 40}]));
        assert!(
            err.reason.starts_with("1 of the 2 sheets of this PDF needs more block pieces") && err.reason.contains("sheet 1 (Model) needs 200"),
            "{}",
            err.reason
        );
        // Under the limit: the figures only, and the sums are the answer's.
        let fine = cadcraft_io::pdf::pdf_sheets_with_blocks(&d, &spaces, &cadcraft_io::PdfOptions::default()).unwrap();
        let cadcraft_io::Plot::Drawn(fine) = fine else { panic!("too big") };
        let note = preview::pdf_blocks_note(&fine.blocks);
        assert_eq!(
            note,
            json!({"blocks_expanded_total": 240, "sheets": [
                {"sheet": "Model", "sheet_number": 1, "blocks_expanded_total": 200},
                {"sheet": "Layout1", "sheet_number": 2, "blocks_expanded_total": 40}]})
        );
        // Boxed: one piece per sheet and the references named over both.
        let o = cadcraft_io::PdfOptions { blocks_as_boxes: vec!["A".into()], ..Default::default() };
        let cadcraft_io::Plot::Drawn(p) = cadcraft_io::pdf::pdf_sheets_with_blocks(&d, &spaces, &o).unwrap() else { panic!("too big") };
        let note = preview::pdf_blocks_note(&p.blocks);
        assert_eq!(note["blocks_expanded_total"], json!(2));
        assert_eq!(note["blocks_drawn_as_boxes"], json!([{"block": "A", "outlines_drawn": 2}]));
        assert_eq!(note["sheets"][0]["blocks_drawn_as_boxes"], json!([{"block": "A", "outlines_drawn": 1}]));
    }

    /// What counting costs per tile of a tiled preview (L2): the objects a tile takes were picked
    /// twice (once to build, once to count), now once. Prints both for 4 x 4 tiles of 400,000
    /// objects (`cargo test -p cadcraft-mcp counting_cost -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn counting_cost_per_tile() {
        use cadcraft_engine::doc::{Block, Common, Entity, Handle, Insert, Line};
        use cadcraft_engine::geom::Vec3;
        let c = ctx(None, true);
        let mut d = Drawing::new_metric();
        let mut b = Block::new("Tree");
        for k in 0..4u64 {
            b.entities.push(Entity::new(Handle(900 + k), EntityKind::Line(Line { a: Vec3::ZERO, b: Vec3::new(3.0, 1.0 + k as f64, 0.0) })));
        }
        d.blocks.insert("Tree".into(), std::sync::Arc::new(b));
        for k in 0..400_000u32 {
            let at = Vec3::new(f64::from(k % 800) * 10.0, f64::from(k / 800) * 10.0, 0.0);
            let kind = if k % 4 == 0 {
                EntityKind::Insert(Insert {
                    block: "Tree".into(),
                    insert: at,
                    scale: Vec3::new(1.0, 1.0, 1.0),
                    rotation: 0.0,
                    attribs: vec![],
                    cols: 1,
                    rows: 1,
                    col_spacing: 0.0,
                    row_spacing: 0.0,
                })
            } else {
                EntityKind::Line(Line { a: at, b: at + Vec3::new(6.0, 4.0, 0.0) })
            };
            d.add(&Space::Model, Common::default(), kind).unwrap();
        }
        let prep = preview::prepare(&d, &json!({"space": "Model"}), &c).unwrap();
        let tiles = preview::tiles(&prep.window, &json!({"tiles": {"cols": 4, "rows": 4}})).unwrap();
        let t = std::time::Instant::now();
        for (_, win) in &tiles {
            let picked = prep.pick(win, &c).unwrap(); // the build's pick
            let again = prep.pick(win, &c).unwrap(); // the count's own pick (before)
            prep.census(win, Some(&again), &c).unwrap();
            assert_eq!(picked.len(), again.len());
        }
        let before = t.elapsed();
        let t = std::time::Instant::now();
        for (_, win) in &tiles {
            let picked = prep.pick(win, &c).unwrap();
            prep.census(win, Some(&picked), &c).unwrap();
        }
        let after = t.elapsed();
        let t = std::time::Instant::now();
        for (_, win) in &tiles {
            prep.pick(win, &c).unwrap();
        }
        println!("16 tiles of 400,000 objects: pick + count again {before:?}; pick once, count from it {after:?}; the pick alone {:?}", t.elapsed());
    }

    /// An SVG export that is stopped leaves nothing of itself: no file, no temporary file, and an
    /// earlier file stays where it was. Also when the stop comes after bytes were written.
    #[test]
    fn a_stopped_svg_export_leaves_nothing() {
        let dir = scratch("export-svg-stopped");
        let c = ctx(Some(dir.clone()), true);
        let (mut e, _) = svg_sample();
        std::fs::write(dir.join("plan.svg"), "earlier").unwrap();
        c.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(e.call("save", &json!({"path": "plan.svg"}), &c).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("plan.svg")).unwrap(), "earlier");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

        // The stop arrives once the file has bytes in it: the writer sets the flag after its
        // first write, the next slice's check ends the call.
        struct StopAfterBytes<'a, W> {
            inner: W,
            stop: &'a std::sync::atomic::AtomicBool,
            wrote: &'a std::cell::Cell<usize>,
        }
        impl<W: std::io::Write> std::io::Write for StopAfterBytes<'_, W> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let n = self.inner.write(buf)?;
                self.wrote.set(self.wrote.get() + n);
                self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.inner.flush()
            }
        }
        let (big, _) = many_entities();
        let d = big.docs.list[0].drawing().unwrap();
        let c = ctx(Some(dir.clone()), true);
        let prep = preview::prepare(d, &json!({"space": "Model"}), &c).unwrap();
        let wrote = std::cell::Cell::new(0);
        let err = write_file_with(&dir.join("plan.svg"), WritePolicy { old_copies: true, overwrite: false }, |w| {
            let out = StopAfterBytes { inner: w, stop: &c.cancel, wrote: &wrote };
            prep.write_svg_sliced(out, &prep.window, 1600.0, &c, 512)
        })
        .unwrap_err();
        assert!(wrote.get() > 0, "bytes were written before the stop");
        assert_eq!(err.code, code::CANCELLED);
        assert_eq!(std::fs::read_to_string(dir.join("plan.svg")).unwrap(), "earlier");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file, no OLD_ copy");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------------ item 29.9: the shared vocabulary

    /// Item 64.3 (owner 2026-12-10): list_commands as in the five engines — query, offset, limit, continue_from — answering
    /// {items, total, offset}; `filter` went.
    #[test]
    fn list_commands_is_searched_and_paged_as_in_every_engine() {
        let (mut e, c) = engine();
        let v = e.call("list_commands", &json!({"query": "dim", "offset": 1, "limit": 2}), &c).unwrap().value;
        assert!(v["items"].as_array().unwrap().len() == 2 && v["total"].as_u64().unwrap() > 2 && v["offset"] == 1, "{v}");
        let all = e.call("list_commands", &json!({"query": "dim"}), &c).unwrap().value;
        assert_eq!(v["items"][0], all["items"][1], "offset skips");
        // WHIQ (ledger point 122): the matches the page leaves out are named by id, in order; all shown, none named
        let every: Vec<Value> = all["items"].as_array().unwrap().iter().map(|c| c["id"].clone()).collect();
        assert_eq!(v["not_shown"].as_array().unwrap(), &[&every[..1], &every[3..]].concat(), "{v}");
        assert!(all.get("not_shown").is_none(), "{all}");
        assert!(e.call("list_commands", &json!({"limit": 2}), &c).unwrap().value.get("not_shown").is_none(), "no query: none named");
        // (the runtime refuses an argument the schema does not list: `filter` is not in it)
        let def = definitions().into_iter().find(|d| d["name"] == "list_commands").unwrap();
        let props = def["inputSchema"]["properties"].as_object().unwrap();
        assert!(props.contains_key("query") && props.contains_key("offset") && props.contains_key("limit") && !props.contains_key("filter"), "{def}");
    }

    /// The tools are the vocabulary the craft engines share, and no old name answers (owner 2026-11-14).
    #[test]
    fn the_tools_are_the_shared_vocabulary() {
        let names: Vec<String> = definitions().iter().map(|d| d["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["list_commands", "execute", "batch", "new", "open", "save", "close", "inspect", "render"]);
        let (mut e, c) = engine();
        for old in [
            "open_drawing",
            "new_drawing",
            "read_drawing",
            "search_drawing",
            "render_preview",
            "export",
            "edit",
            "save_drawing",
            "close_drawing",
            "roundtrip_check",
        ] {
            assert_eq!(e.call(old, &json!({}), &c).map(|_| ()).unwrap_err().code, code::NOT_FOUND, "{old}");
        }
    }

    /// execute runs one command (or one command line) and answers its result; a failure is that command's own error and nothing
    /// of it is kept. A command is {command, params} or {text}: anything else is refused in words.
    #[test]
    fn execute_runs_one_command_and_batch_takes_commands_only() {
        let (mut e, c) = engine();
        let r = e.call("execute", &json!({"command": "circle", "params": {"center": [0, 0], "radius": 2}}), &c).unwrap().value;
        assert!(r["result"]["handle"].is_string() && r["entities"] == 1 && r.get("results").is_none(), "{r}");
        let r = e.call("execute", &json!({"text": "circle {\"center\": [5, 5], \"radius\": 1}"}), &c).unwrap().value;
        assert_eq!(r["entities"], 2, "{r}");
        let undo = labels(&e);
        let err = e.call("execute", &json!({"command": "no-such-command"}), &c).map(|_| ()).unwrap_err();
        assert_eq!(err.code, code::NOT_FOUND);
        assert!(err.reason.contains("unknown command `no-such-command`") && !err.reason.contains("command 0"), "{}", err.reason);
        assert_eq!(labels(&e), undo);
        let err = e.call("execute", &json!({"command": "saveas", "params": {"path": "x.dxf"}}), &c).map(|_| ()).unwrap_err();
        assert!(err.next_step.contains("the tools open, new, save and close"), "{}", err.text());
        for (bad, says) in [
            (json!({"op": "add", "type": "line", "points": [[0, 0], [1, 1]]}), "each command is {command, params} or {text}"),
            (json!({"command": "line", "points": [[0, 0], [1, 1]]}), "`points` is not part of a command (only command and params)"),
            (json!({"command": "line", "params": [1]}), "`params` takes an object"),
            (json!({"command": 5}), "`command` takes a text"),
        ] {
            let err = e.call("batch", &json!({"commands": [bad]}), &c).map(|_| ()).unwrap_err();
            assert!(err.reason.contains(says), "{bad}: {}", err.reason);
        }
        assert_eq!(e.call("batch", &json!({"commands": []}), &c).map(|_| ()).unwrap_err().code, code::INVALID_ARGUMENT);
        assert_eq!(labels(&e), undo, "nothing of a refused call is kept");
        // a batch: all or nothing, or keepGoing
        let ok = json!({"command": "line", "params": {"points": [[0, 0], [9, 9]]}});
        let err = e.call("batch", &json!({"commands": [ok.clone(), {"command": "nope"}]}), &c).map(|_| ()).unwrap_err();
        assert!(err.reason.starts_with("command 1 failed") && err.next_step.contains("keepGoing: true"), "{}", err.text());
        assert_eq!(state(&e).doc.entity_count(), 2);
        let r = batch(&mut e, &c, json!({"keepGoing": true, "commands": [ok, {"command": "nope"}]})).unwrap();
        assert_eq!((r["applied"].as_u64(), r["failed"].as_u64()), (Some(1), Some(1)), "{r}");
        assert_eq!(r["failed_commands"][0]["op"], "nope", "{r}");
        assert_eq!(state(&e).doc.entity_count(), 3);
    }

    /// attedit sets an attribute on every reference given (handles) or every reference of a block (block), in model space and
    /// every layout; blocks.delete erases a block's references everywhere and purges it, or refuses with nothing done.
    #[test]
    fn attedit_by_block_and_blocks_delete_are_commands() {
        let (mut e, c) = engine();
        let r = batch(
            &mut e,
            &c,
            json!({"commands": [
                {"command": "line", "params": {"points": [[0, 0], [10, 0]]}},
                {"command": "attdef", "params": {"tag": "NO", "prompt": "Number", "default": "1", "at": [0, 5], "height": 1}}
            ]}),
        )
        .unwrap();
        let (l, t) = (made(&r, 0), made(&r, 1));
        let r = batch(
            &mut e,
            &c,
            json!({"commands": [
                {"command": "block", "params": {"name": "B", "base": [0, 0], "handles": [l, t], "keep": "delete"}},
                {"command": "insert", "params": {"name": "B", "at": [100, 0]}},
                {"command": "insert", "params": {"name": "B", "at": [0, 50]}},
                {"command": "layout.set", "params": {"name": "Layout1"}},
                {"command": "insert", "params": {"name": "B", "at": [5, 5]}},
                {"command": "layout.set", "params": {"name": "Model"}}
            ]}),
        )
        .unwrap();
        let (a, b) = (made(&r, 1), made(&r, 2));
        let values = |e: &Engine| -> Vec<String> {
            let d = e.docs.list[0].session.doc().unwrap();
            let mut v: Vec<String> = d
                .model
                .iter()
                .chain(d.layouts.iter().flat_map(|l| l.entities.iter()))
                .filter_map(|x| match &x.kind {
                    EntityKind::Insert(i) => Some(i.attribs.iter().map(|a| a.text.value.clone()).collect::<Vec<_>>().join(",")),
                    _ => None,
                })
                .collect();
            v.sort();
            v
        };
        let r = e.call("execute", &json!({"command": "attedit", "params": {"block": "b", "values": {"no": "7"}}}), &c).unwrap().value;
        assert_eq!((r["result"]["changed"].as_u64(), r["result"]["references"].as_u64()), (Some(3), Some(3)), "{r}");
        assert_eq!(values(&e), ["7", "7", "7"]);
        let r = e.call("execute", &json!({"command": "attedit", "params": {"handles": [a, b], "values": {"NO": "8", "X": "1"}}}), &c).unwrap().value;
        assert_eq!((r["result"]["changed"].as_u64(), r["result"]["unknownTags"].clone()), (Some(2), json!(["X"])), "{r}");
        assert_eq!(values(&e), ["7", "8", "8"]);
        let err = e.call("execute", &json!({"command": "attedit", "params": {"block": "B", "handle": a, "values": {}}}), &c).map(|_| ()).unwrap_err();
        assert!(err.reason.contains("not both"), "{}", err.reason);
        let err = e.call("execute", &json!({"command": "attedit", "params": {"block": "Nope", "values": {}}}), &c).map(|_| ()).unwrap_err();
        assert!(err.reason.contains("no reference of block `Nope`"), "{}", err.reason);
        // a reference on a locked layer: refused, nothing done
        let before = state(&e).doc.clone();
        batch(&mut e, &c, json!({"commands": [{"command": "layer.new", "params": {"name": "L"}}, {"command": "properties.set", "params": {"handles": [a], "layer": "L"}}, {"command": "layer.set", "params": {"name": "L", "locked": true}}]})).unwrap();
        let err = e.call("execute", &json!({"command": "blocks.delete", "params": {"name": "B"}}), &c).map(|_| ()).unwrap_err();
        assert!(err.reason.contains("locked layers (L)"), "{}", err.reason);
        batch(&mut e, &c, json!({"commands": [{"command": "layer.set", "params": {"name": "L", "locked": false}}]})).unwrap();
        let r = e.call("execute", &json!({"command": "blocks.delete", "params": {"name": "b"}}), &c).unwrap().value;
        assert_eq!((r["result"]["erased"].as_u64(), r["result"]["purged"].clone()), (Some(3), json!(["B"])), "{r}");
        let d = e.docs.list[0].session.doc().unwrap();
        assert!(d.block("B").is_none() && values(&e).is_empty());
        let _ = before;
        // still used inside another block: refused, the references stay
        let (mut e, c) = engine();
        let r = batch(&mut e, &c, json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [1, 0]]}}]})).unwrap();
        let l = made(&r, 0);
        let r = batch(
            &mut e,
            &c,
            json!({"commands": [
                {"command": "block", "params": {"name": "Inner", "base": [0, 0], "handles": [l], "keep": "delete"}},
                {"command": "insert", "params": {"name": "Inner", "at": [0, 0]}},
                {"command": "insert", "params": {"name": "Inner", "at": [5, 0]}}
            ]}),
        )
        .unwrap();
        let i1 = made(&r, 1);
        batch(
            &mut e,
            &c,
            json!({"commands": [{"command": "block", "params": {"name": "Outer", "base": [0, 0], "handles": [i1], "keep": "retain"}}]}),
        )
        .unwrap();
        let n = state(&e).doc.entity_count();
        let err = e.call("execute", &json!({"command": "blocks.delete", "params": {"name": "Inner"}}), &c).map(|_| ()).unwrap_err();
        assert!(err.reason.contains("still used inside block `Outer`"), "{}", err.reason);
        assert_eq!(state(&e).doc.entity_count(), n, "the references stay");
        assert!(state(&e).doc.block("Inner").is_some());
        // PURGE leaves a block named inside a block that stays, and purges the outer one first when both go (AutoCAD's nested purge)
        let hs: Vec<String> = state(&e).doc.model.iter().map(|x| x.handle.hex()).collect();
        batch(&mut e, &c, json!({"commands": [{"command": "erase", "params": {"handles": hs}}]})).unwrap();
        e.call("execute", &json!({"command": "purge", "params": {"type": "blocks", "names": "Inner"}}), &c).unwrap();
        assert!(state(&e).doc.block("Inner").is_some(), "Outer still names it");
        e.call("execute", &json!({"command": "purge", "params": {"type": "blocks", "names": "Inner,Outer"}}), &c).unwrap();
        assert!(state(&e).doc.block("Inner").is_none() && state(&e).doc.block("Outer").is_none());
    }

    /// save: dwg / dxf / dwt save the drawing there (it is on that file after, a save counted); pdf / svg / png write a copy and
    /// the drawing stays on its file; what only the other kind reads is refused; another format is refused.
    #[test]
    fn save_saves_the_drawing_or_writes_a_copy() {
        let dir = scratch("save");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        batch(&mut e, &c, json!({"commands": [{"command": "circle", "params": {"center": [0, 0], "radius": 2}}]})).unwrap();
        let r = e.call("save", &json!({"path": "a.svg"}), &c).unwrap().value;
        assert!(r["note"].as_str().unwrap().contains("a copy") && dir.join("a.svg").exists(), "{r}");
        assert!(e.docs.list[0].source.is_none() && e.docs.list[0].dirty() && e.docs.list[0].saves == 0);
        let r = e.call("save", &json!({"path": "a.dxf"}), &c).unwrap().value;
        assert_eq!(r["format"], "dxf", "{r}");
        let d = &e.docs.list[0];
        assert!(!d.dirty() && d.saves == 1 && d.source.as_deref() == Some(std::fs::canonicalize(dir.join("a.dxf")).unwrap().as_path()));
        // no path: its own file (kept as OLD_ first); `format` changes the extension
        e.call("save", &json!({}), &c).unwrap();
        assert!(
            dir.join("OLD_a.dxf").exists() || std::fs::read_dir(&dir).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().starts_with("OLD_"))
        );
        e.call("save", &json!({"format": "dwg"}), &c).unwrap();
        assert!(dir.join("a.dwg").exists() && e.docs.list[0].format == "dwg" && e.docs.list[0].saves == 3);
        for (args, says) in [
            (json!({"path": "b.dxf", "layers_off": ["0"]}), "`layers_off` is for a pdf, svg or png"),
            (json!({"path": "b.dwg", "binary": true}), "`binary` is for DXF only"),
            (json!({"path": "b.pdf", "version": 2018}), "`version` is for a dwg or dxf save"),
            (json!({"path": "b.docx"}), "CADCraft does not save `docx`"),
            (json!({"path": "b"}), "has no drawing extension"),
        ] {
            let err = e.call("save", &args, &c).map(|_| ()).unwrap_err();
            assert!(err.reason.contains(says), "{args}: {}", err.reason);
        }
        assert!(!dir.join("b.dxf").exists() && !dir.join("b.pdf").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every answer can say what the call did to the open drawings (`documents_touched`): opened (with its file), closed, saved,
    /// changed, and the active drawing when it moved; a read, a copy written as a picture or a refused call touches nothing.
    #[test]
    fn documents_touched_says_what_a_call_did() {
        install_io();
        let dir = scratch("touched");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        let step = |e: &mut Engine, tool: &str, a: Value| -> (bool, Option<Value>) {
            let (m, act) = (e.marks(), e.active_handle());
            let r = e.call(tool, &a, &c);
            (r.is_ok(), super::super::docs::touched(&m, &e.marks(), act.as_deref(), e.active_handle().as_deref()))
        };
        assert_eq!(step(&mut e, "new", json!({})), (true, Some(json!({"opened": [{"document": "doc-1", "path": null}], "active": "doc-1"}))));
        assert_eq!(step(&mut e, "inspect", json!({})), (true, None));
        let circle = json!({"command": "circle", "params": {"center": [0, 0], "radius": 1}});
        assert_eq!(step(&mut e, "execute", circle.clone()), (true, Some(json!({"changed": ["doc-1"]}))));
        assert_eq!(step(&mut e, "batch", json!({"commands": [circle, {"command": "nope"}]})), (false, None));
        assert_eq!(step(&mut e, "render", json!({})), (true, None));
        assert_eq!(step(&mut e, "save", json!({"path": "t.svg"})), (true, None));
        let (ok, t) = step(&mut e, "save", json!({"path": "t.dxf"}));
        let file = std::fs::canonicalize(dir.join("t.dxf")).unwrap().to_string_lossy().into_owned();
        assert!(
            ok && t.as_ref().unwrap()["saved"] == json!([{"document": "doc-1", "path": file}]) && t.as_ref().unwrap().get("opened").is_none(),
            "{t:?}"
        );
        assert_eq!(step(&mut e, "execute", json!({"command": "undo"})), (true, Some(json!({"changed": ["doc-1"]}))));
        // a second drawing opened from the file, then closed: the first is active again
        let (ok, t) = step(&mut e, "open", json!({"path": "t.dxf"}));
        assert!(ok && t == Some(json!({"opened": [{"document": "doc-2", "path": file}], "active": "doc-2"})), "{t:?}");
        assert_eq!(step(&mut e, "close", json!({"document": "doc-2"})), (true, Some(json!({"closed": ["doc-2"], "active": "doc-1"}))));
        assert_eq!(step(&mut e, "close", json!({})), (false, None), "unsaved changes: refused");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The command line, a script and AutoLISP reach files only inside the roots, and do not open, save or close drawings behind
    /// the tools' backs; a drawing a command opens (COMPAREEXPORT) is a document of its own (WHIQ item 29.9).
    #[test]
    fn the_command_line_stays_inside_the_roots() {
        install_io();
        let dir = scratch("cmdline-roots");
        for d in ["in", "out", "elsewhere"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let outside = std::fs::canonicalize(dir.join("elsewhere")).unwrap();
        std::fs::write(outside.join("secret.txt"), "not yours").unwrap();
        let c =
            Ctx::new(Settings { roots: Roots { read: Some(dir.join("in")), write: Some(dir.join("out")), write_as: None }, ..Settings::default() });
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        let text = |e: &mut Engine, t: &str| e.call("execute", &json!({"text": t}), &c).map(|r| r.value);
        let o = outside.display().to_string();
        // AutoLISP: a file outside the roots is not there to read, and is not written
        let r = text(&mut e, &format!("(princ (open \"{o}/secret.txt\" \"r\"))")).unwrap();
        assert_eq!(r["result"]["output"].as_array().and_then(|l| l.last()).and_then(Value::as_str), Some("nil"), "{r}");
        text(&mut e, &format!("(setq f (open \"{o}/planted.lsp\" \"w\")) (if f (progn (write-line \"x\" f) (close f)))")).unwrap();
        assert!(!outside.join("planted.lsp").exists());
        let r = text(&mut e, &format!("(princ (findfile \"{o}/secret.txt\"))")).unwrap();
        assert_eq!(r["result"]["output"].as_array().and_then(|l| l.last()).and_then(Value::as_str), Some("nil"), "{r}");
        // a command with JSON on the command line: refused outside, written inside (a relative name in the write root)
        text(&mut e, "line 0,0 10,10").unwrap();
        let err = text(&mut e, &format!("wblock {{\"path\": \"{o}/w.dxf\", \"handles\": []}}")).unwrap_err();
        assert!(err.reason.contains("outside the folders"), "{}", err.reason);
        assert!(!outside.join("w.dxf").exists());
        let r = text(&mut e, "wblock {\"path\": \"w.dxf\"}");
        assert!(r.is_ok() && dir.join("out/w.dxf").is_file(), "{r:?}");
        // a script file outside the roots is not run
        std::fs::write(outside.join("s.scr"), "circle 0,0 1\n").unwrap();
        assert!(text(&mut e, &format!("script {{\"path\": \"{o}/s.scr\"}}")).is_err());
        // open, save and close: the tools' work, however the command is reached
        for t in [format!("saveas {{\"path\": \"{o}/x.dxf\"}}"), "saveas".into(), "_.close".into(), format!("open {{\"path\": \"{o}/a.dxf\"}}")] {
            let err = text(&mut e, &t).unwrap_err();
            assert!(err.reason.contains("not run as a command here"), "{t}: {}", err.reason);
        }
        // AutoLISP's command answers nil and prints why, as it does for any command that does not run
        let r = text(&mut e, "(command \"_.qsave\")").unwrap();
        assert!(r["result"]["output"].to_string().contains("not run as a command here"), "{r}");
        assert!(!outside.join("x.dxf").exists());
        // the tools' own save still runs SAVEAS
        e.call("save", &json!({"path": "kept.dxf"}), &c).unwrap();
        assert!(dir.join("out/kept.dxf").is_file());
        // COMPAREEXPORT opens the comparison as a new document; the first keeps its drawing
        let entities = |e: &mut Engine, d: &str| e.call("inspect", &json!({"document": d}), &c).unwrap().value["entities"].clone();
        let before = entities(&mut e, "doc-1");
        e.call("execute", &json!({"command": "circle", "params": {"center": [50, 50], "radius": 3}}), &c).unwrap();
        e.call("execute", &json!({"command": "compare", "params": {"path": "kept.dxf"}}), &c).unwrap();
        let (m, act) = (e.marks(), e.active_handle());
        e.call("execute", &json!({"command": "compareexport"}), &c).unwrap();
        let t = super::super::docs::touched(&m, &e.marks(), act.as_deref(), e.active_handle().as_deref()).unwrap();
        assert_eq!(t["opened"][0]["document"], "doc-2", "{t}");
        assert_eq!(t["active"], "doc-2", "{t}");
        assert_eq!(e.docs.list[0].session.docs.len(), 1);
        assert_ne!(entities(&mut e, "doc-1"), before, "doc-1 still has its own drawing (with the circle)");
        assert!(e.docs.list[1].name().starts_with("compare_"), "{}", e.docs.list[1].name());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An open stopped while it checks what a save would drop keeps nothing: the drawing it opened is closed again and the document
    /// that was active stays active (item 29.9, blind review).
    #[test]
    fn a_stopped_open_closes_the_drawing_it_opened() {
        install_io();
        let dir = scratch("stopped-open");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        e.call("execute", &json!({"command": "circle", "params": {"center": [0, 0], "radius": 1}}), &c).unwrap();
        e.call("save", &json!({"path": "a.dxf"}), &c).unwrap();
        e.call("new", &json!({}), &c).unwrap();
        let before = (e.docs.list.len(), e.docs.active.clone());
        STOP_IN_SAVE_CHECK.with(|x| x.set(true));
        let r = e.call("open", &json!({"path": "a.dxf"}), &c);
        STOP_IN_SAVE_CHECK.with(|x| x.set(false));
        assert_eq!(r.err().map(|e| e.code), Some(code::CANCELLED.to_string()));
        assert_eq!((e.docs.list.len(), e.docs.active.clone()), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// open says what a save in the drawing's own format would drop (owner D2 A): nothing when nothing would be.
    #[test]
    fn open_says_what_a_save_would_drop() {
        install_io();
        let dir = scratch("open");
        let c = ctx(Some(dir.clone()), true);
        let mut e = Engine::default();
        e.call("new", &json!({}), &c).unwrap();
        batch(&mut e, &c, json!({"commands": [{"command": "text", "params": {"at": [0, 0], "text": "A", "height": 2}}]})).unwrap();
        e.call("save", &json!({"path": "k.dxf"}), &c).unwrap();
        let r = e.call("open", &json!({"path": "k.dxf"}), &c).unwrap().value;
        assert!(r.get("would_drop").is_none() && r.get("save_check").is_none(), "{r}");
        assert!(r["next_step"].as_str().unwrap().contains("inspect"), "{r}");
        // the check itself: a drawing whose texts a save would not keep names them
        let d = &e.docs.list[1];
        assert_eq!(save_check(d, &c).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_blocks_constant_attribute_is_read_in_each_reference() {
        // WHIQ item 30: a constant attribute (ATTDEF flag 2) has no attribute of its own in a
        // reference, so `inspect text`, `find` and the title block left its value out.
        use cadcraft_engine::doc::{Attrib, Block, Drawing, Entity, EntityKind, HAlign, Handle, Insert, Text, VAlign};
        use cadcraft_engine::geom::Vec3;
        let text = |value: &str| Text {
            insert: Vec3::new(1.0, 1.0, 0.0),
            align_pt: None,
            height: 2.5,
            value: value.into(),
            rotation: 0.0,
            width_factor: 1.0,
            oblique: 0.0,
            style: "Standard".into(),
            halign: HAlign::Left,
            valign: VAlign::Baseline,
        };
        let attdef = |tag: &str, value: &str, constant: bool| Attrib {
            tag: tag.into(),
            text: text(value),
            invisible: false,
            constant,
            prompt: String::new(),
            props: Default::default(),
            multiline: None,
            modes: Default::default(),
        };
        let mut d = Drawing::new_imperial();
        let mut b = Block::new("TB");
        b.entities.push(Entity::new(Handle(0x50), EntityKind::AttDef(attdef("COMPANY", "ACME BUILD", true))));
        b.entities.push(Entity::new(Handle(0x51), EntityKind::AttDef(attdef("DWGNO", "", false))));
        d.blocks.insert("TB".into(), std::sync::Arc::new(b));
        let ins = Insert {
            block: "TB".into(),
            insert: Vec3::ZERO,
            scale: Vec3::new(1.0, 1.0, 1.0),
            rotation: 0.0,
            attribs: vec![attdef("DWGNO", "A-101", false)],
            cols: 1,
            rows: 1,
            col_spacing: 0.0,
            row_spacing: 0.0,
        };
        // A second reference carries an attribute of the constant's tag: that is drawn, not the constant.
        let other = Insert { insert: Vec3::new(100.0, 0.0, 0.0), attribs: vec![attdef("COMPANY", "OTHER CO", false)], ..ins.clone() };
        d.add(&cadcraft_engine::doc::Space::Model, Default::default(), EntityKind::Insert(ins)).unwrap();
        d.add(&cadcraft_engine::doc::Space::Model, Default::default(), EntityKind::Insert(other)).unwrap();
        let dir = std::env::temp_dir().join(format!("cadcraft-const-attr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tb.dxf");
        std::fs::write(&path, cadcraft_io::write_dxf(&d)).unwrap();
        let (mut e, c) = engine();
        e.call("open", &json!({"path": path.to_str().unwrap()}), &c).unwrap();
        let r = e.call("inspect", &json!({"section": "text"}), &c).unwrap().value;
        let texts: Vec<(String, String)> = r["texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["tag"].as_str().unwrap_or("").into(), t["text"].as_str().unwrap_or("").into()))
            .collect();
        let company: Vec<&str> = texts.iter().filter(|t| t.0 == "COMPANY").map(|t| t.1.as_str()).collect();
        assert_eq!(company.len(), 2, "one COMPANY per reference: {r}");
        assert!(company.contains(&"ACME BUILD") && company.contains(&"OTHER CO"), "{r}");
        assert!(texts.contains(&("DWGNO".into(), "A-101".into())), "{r}");
        let r = e.call("inspect", &json!({"section": "find", "query": "acme"}), &c).unwrap().value;
        assert_eq!(r["hits"].as_array().map(Vec::len), Some(1), "the constant shows in the first reference only: {r}");
        // Blocks not expanded: each reference still lists what it shows, its constants included.
        let r = e.call("inspect", &json!({"section": "text", "expand_blocks": false}), &c).unwrap().value;
        let shown: Vec<&str> = r["texts"].as_array().unwrap().iter().filter(|t| t["tag"] == "COMPANY").filter_map(|t| t["text"].as_str()).collect();
        assert_eq!(shown.len(), 2, "{r}");
        assert!(shown.contains(&"ACME BUILD") && shown.contains(&"OTHER CO"), "{r}");
        let r = e.call("inspect", &json!({"section": "title_block"}), &c).unwrap().value;
        assert!(r.to_string().contains("\"COMPANY\":\"ACME BUILD\""), "{r}");
    }

    /// inspect section find is the CAD viewer's Find (the search tool it replaces): query is required, hits are paged.
    #[test]
    fn inspect_find_finds_text() {
        let (mut e, c) = engine();
        batch(&mut e, &c, json!({"commands": [{"command": "text", "params": {"at": [0, 0], "text": "FIRE EXIT", "height": 2}}, {"command": "text", "params": {"at": [0, 9], "text": "Stair", "height": 2}}]})).unwrap();
        let r = e.call("inspect", &json!({"section": "find", "query": "fire"}), &c).unwrap().value;
        assert_eq!((r["section"].as_str(), r["hits"].as_array().map(Vec::len)), (Some("find"), Some(1)), "{r}");
        let err = e.call("inspect", &json!({"section": "find"}), &c).map(|_| ()).unwrap_err();
        assert!(err.reason.contains("`query` is required") && err.next_step.contains("section: \"find\""), "{}", err.text());
        let err = e.call("inspect", &json!({"section": "nope"}), &c).map(|_| ()).unwrap_err();
        assert!(err.next_step.contains("find") && err.next_step.contains("takeoff"), "{}", err.text());
    }

    /// (WHIQ item 53, point 54) An xref attached from a staged file was saved as the full path of this server's own folder (the
    /// file opened elsewhere found nothing, and the folder's layout was in the customer's file). It is saved as the path from the
    /// drawing to it; the open drawing keeps the full path, and the saved drawing finds its reference when it is opened again.
    #[test]
    fn a_saved_xref_path_is_the_path_from_the_drawing() {
        let d = scratch("xrefpath");
        let roots = || Roots { read: Some(d.join("in")), write: Some(d.join("out")), write_as: None };
        let ctx = || Ctx::new(Settings { roots: roots(), old_copies: false, ..Settings::default() });
        for f in ["in/refs", "in/plans", "out/refs", "out/plans"] {
            std::fs::create_dir_all(d.join(f)).unwrap();
        }
        // The referenced drawing, staged as the platform stages it (the read root, in the project's folders).
        install_io();
        let (mut e, c) = (Engine::default(), ctx());
        e.call("new", &json!({}), &c).unwrap();
        let r = batch(&mut e, &c, json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [10, 0]]}}]})).unwrap();
        // (a block of its own: the host gets it as `site|GRID` when the reference loads)
        e.call("execute", &json!({"command": "block", "params": {"name": "GRID", "base": [0, 0], "handles": [made(&r, 0)]}}), &c).unwrap();
        e.call("save", &json!({"path": "site.dxf"}), &c).unwrap();
        std::fs::rename(d.join("out/site.dxf"), d.join("in/refs/site.dxf")).unwrap();
        // The host: the platform hands xattach the staged file's full path.
        let (mut e, c) = (Engine::default(), ctx());
        e.call("new", &json!({}), &c).unwrap();
        let staged = d.join("in/refs/site.dxf").to_string_lossy().into_owned();
        e.call("execute", &json!({"command": "xattach", "params": {"path": staged}}), &c).unwrap();
        let kept = |e: &Engine| state(e).doc.blocks.values().find_map(|b| b.xref_path.clone()).unwrap();
        let before = kept(&e);
        assert!(Path::new(&before).is_absolute(), "{before}");
        for (to, path) in [("plans/host.dxf", r"..\refs\site.dxf"), ("host.dxf", r"refs\site.dxf"), ("refs/host.dxf", "site.dxf")] {
            e.call("save", &json!({"path": to}), &c).unwrap();
            let text = std::fs::read_to_string(d.join("out").join(to)).unwrap();
            assert!(!text.contains("cadcraft-whiq-xrefpath"), "{to}: the server's folder is in the saved file");
            assert!(text.lines().any(|l| l.trim() == path), "{to}: no line `{path}`");
            assert_eq!(kept(&e), before, "{to}: the open drawing keeps the full path");
        }
        // Opened again in another process, laid out as the project is: the reference is found.
        std::fs::copy(d.join("out/plans/host.dxf"), d.join("in/plans/host.dxf")).unwrap();
        let (mut e, c) = (Engine::default(), ctx());
        let opened = e.call("open", &json!({"path": "plans/host.dxf"}), &c).unwrap().value;
        let r = e.call("execute", &json!({"command": "xref"}), &c).unwrap().value.to_string();
        assert!(r.contains("\"status\":\"Loaded\""), "{r}");
        // What the reference brought (its block GRID) is not something a save of the host drops.
        assert!(state(&e).doc.blocks.keys().any(|k| k.contains('|')), "the reference's own block is loaded");
        assert!(opened.get("would_drop").is_none() && opened.get("save_check").is_none(), "{opened}");
        // (WHIQ item 53, owner 2026-12-05) No answer names this server's folders: the attach, the reference list, a refusal.
        let (mut e, c) = (Engine::default(), ctx());
        e.call("new", &json!({}), &c).unwrap();
        let root = d.to_string_lossy().into_owned();
        let a = e.call("execute", &json!({"command": "xattach", "params": {"path": staged}}), &c).unwrap().value.to_string();
        let l = e.call("execute", &json!({"command": "xref"}), &c).unwrap().value.to_string();
        let b = batch(
            &mut e,
            &c,
            json!({"keepGoing": true, "commands": [{"command": "xref"}, {"command": "xattach", "params": {"path": "refs/none.dxf"}}]}),
        )
        .unwrap()
        .to_string();
        for (what, text) in [("xattach", &a), ("xref", &l), ("batch", &b)] {
            assert!(!text.contains(&root) && !text.contains("cadcraft-whiq-xrefpath"), "{what} names the server's folder: {text}");
        }
        assert!(l.contains("\"status\":\"Loaded\""), "the reference is still listed, as loaded: {l}");
        let err = e.call("execute", &json!({"command": "xattach", "params": {"path": "refs/none.dxf"}}), &c).map(|_| ()).unwrap_err();
        assert!(!err.text().contains(&root), "{}", err.text());
        let r = roots();
        assert_eq!(r.hide(&format!("loaded from {}/refs/site.dxf", d.join("in").display())), "loaded from refs/site.dxf");
        // A path outside the folders (the user's own) is kept as it is.
        assert_eq!(r.from_saved(r"C:\Users\someone\site.dwg", &d.join("out/host.dxf")), None);
        assert_eq!(r.from_saved("site.dwg", &d.join("out/host.dxf")), None);

        // (H3) The platform's own layout: a file of its chat's outputs that it reads again is staged at in/outputs/…, a save
        // lands at out/…, and the chat calls both outputs/… (the engine is told so: write_as "outputs"); a project file is
        // staged at in/<its path>. The saved paths are the ones between the chat's names, and the host opened again as the
        // platform opens it (staged at in/outputs/plans/) finds both.
        let d2 = scratch("xreflayout");
        let roots2 = || Roots { read: Some(d2.join("in")), write: Some(d2.join("out")), write_as: Some("outputs".into()) };
        let ctx2 = || Ctx::new(Settings { roots: roots2(), old_copies: false, ..Settings::default() });
        for f in ["in/outputs/refs", "in/outputs/plans", "in/refs", "out/plans"] {
            std::fs::create_dir_all(d2.join(f)).unwrap();
        }
        std::fs::copy(d.join("in/refs/site.dxf"), d2.join("in/outputs/refs/site.dxf")).unwrap();
        std::fs::copy(d.join("in/refs/site.dxf"), d2.join("in/refs/base.dxf")).unwrap();
        let (mut e, c) = (Engine::default(), ctx2());
        e.call("new", &json!({}), &c).unwrap();
        for f in ["in/outputs/refs/site.dxf", "in/refs/base.dxf"] {
            let staged = d2.join(f).to_string_lossy().into_owned();
            e.call("execute", &json!({"command": "xattach", "params": {"path": staged}}), &c).unwrap();
        }
        e.call("save", &json!({"path": "plans/host.dxf"}), &c).unwrap();
        let text = std::fs::read_to_string(d2.join("out/plans/host.dxf")).unwrap();
        for path in [r"..\refs\site.dxf", r"..\..\refs\base.dxf"] {
            assert!(text.lines().any(|l| l.trim() == path), "no line `{path}` in the saved host");
        }
        assert!(!text.contains("cadcraft-whiq-xreflayout") && !text.contains(r"outputs\refs"), "the server's folders in the saved host");
        // (H3) the save leaves the drawing saved: its full paths are put back, and close does not ask to save it again
        assert!(!state(&e).is_dirty(), "a save that wrote the drawing left it unsaved");
        e.call("close", &json!({}), &c).unwrap();
        std::fs::copy(d2.join("out/plans/host.dxf"), d2.join("in/outputs/plans/host.dxf")).unwrap();
        let (mut e, c) = (Engine::default(), ctx2());
        e.call("open", &json!({"path": d2.join("in/outputs/plans/host.dxf").to_string_lossy()}), &c).unwrap();
        let l = e.call("execute", &json!({"command": "xref"}), &c).unwrap().value.to_string();
        assert_eq!(l.matches("\"status\":\"Loaded\"").count(), 2, "both references found where the platform staged them: {l}");
        // (H3) -XREF Path takes a path from the drawing's own folder, as AutoCAD reads it (it was read from the roots: outside_root)
        let r = e.call("execute", &json!({"command": "-xref", "params": {"option": "path", "names": "site", "path": r"..\refs\site.dxf"}}), &c);
        assert!(r.is_ok(), "{:?}", r.err().map(|e| e.text()));
        let l = e.call("execute", &json!({"command": "xref"}), &c).unwrap().value.to_string();
        assert_eq!(l.matches("\"status\":\"Loaded\"").count(), 2, "{l}");
        let _ = std::fs::remove_dir_all(&d2);
        let _ = std::fs::remove_dir_all(&d);
    }
}
#[cfg(test)]
mod file_reading {
    /// execute and batch name the commands that read a file their params name, so the platform stages it (item 29.9, blind review);
    /// a path that is a drawing object, an answer's field or a file a command writes is not one.
    #[test]
    fn the_commands_that_read_a_file_are_named() {
        let m = super::file_reading_commands();
        for (id, key) in [
            ("xattach", "path"),
            ("xa", "path"),
            ("insert", "file"),
            ("import", "path"),
            ("compare", "path"),
            ("script", "path"),
            ("appload", "path"),
            ("hatch", "patternFile"),
            ("linetype", "file"),
            ("datalink", "path"),
        ] {
            assert!(m[id].as_array().is_some_and(|k| k.iter().any(|x| x == key)), "{id} {key}: {}", m[id]);
        }
        for id in ["array", "arraypath", "xref", "dataextraction", "eattext", "wblock", "saveas", "open", "export"] {
            assert!(m.get(id).is_none(), "{id}: {}", m[id]);
        }
        let defs = super::definitions();
        for tool in ["execute", "batch"] {
            let d = defs.iter().find(|d| d["name"] == tool).unwrap();
            assert_eq!(d["_meta"]["whiq/files"]["commands"], m, "{tool}");
        }
    }
}
