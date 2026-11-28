use std::collections::HashSet;
use super::count::{COUNT_SATURATED, ClampedArray, LargestRef, Pass, Stats, WIDE_SATURATED};
#[cfg(not(target_arch = "wasm32"))]
use super::display::append;
use super::display::{DisplayList, Kind, NO_LAYER, PlotText, VIEWPORT_CONTENT};
use super::draw::entity;
use super::viewports::{MAX_VIEWPORTS, viewport};
use super::{Bounds2, Builder, Color, Ctx, Drawing, Entity, EntityKind, Handle, Lineweight, Mat3, Space, Vec2, paper, pen, plotstyle, point};

/// Build options.
#[derive(Clone, Debug)]
pub struct Options {
    /// Chord tolerance in world units (about half a pixel at the current zoom).
    pub tolerance: f64,
    /// Two pixels in world units: shorter dashes are continuous and filled font text uses
    /// screen-size detail. Zero keeps full detail (plots and image/vector exports).
    pub min_dash: f64,
    /// Draw text (off for very coarse previews).
    pub text: bool,
    /// Highlighted (selected) handles are not special here; the canvas overlays them.
    pub fill: bool,
    pub lineweights: bool,
    /// Height of the visible area in world units of the space being built. Relative point
    /// sizes (`PDSIZE` <= 0) are a percentage of it; 0 = the height of the space's extents.
    pub view_height: f64,
    /// Plot style table to draw with. When `None`, [`build`] of a layout whose page setup has
    /// "Display plot styles" on uses the layout's table; [`build_plot`] uses none.
    pub plot_style_table: Option<std::sync::Arc<cadcraft_doc::PlotStyleTable>>,
    /// The area being looked at (world units of the space being built), for on-screen builds:
    /// hatch patterns are only generated inside it. `None` = everywhere (plots, exports, picks).
    pub view: Option<Bounds2>,
    /// Draw objects with their transparency ([`DPrim::transparency`]). Off by default: the screen
    /// follows TRANSPARENCYDISPLAY, plots the page setup's "Plot transparency".
    pub transparency: bool,
    /// A layout viewport whose model-space contents are left out (its border is still drawn):
    /// the canvas draws the active viewport's contents itself, see [`viewport_content`].
    pub skip_viewport: Option<Handle>,
    /// Set from another thread to stop the build early (the canvas cancels a background
    /// rebuild the view no longer needs). A cancelled build returns a partial list, which the
    /// caller must discard; see [`Options::cancelled`].
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Block contents expanded before the rest are not drawn: [`MAX_BLOCK_EXPANSION`] (only
    /// tests give another value). A build that went past it has [`DisplayList::expanded`] above
    /// this ([`Options::blocks_truncated`]) and is incomplete: a caller that must not show an
    /// incomplete picture counts first ([`census_space`], [`census_entities`]) and discards it.
    pub max_block_expansion: usize,
    /// Blocks drawn as one outline box per reference instead of their contents (see
    /// [`BoxBlocks`]). The block extents in it were taken from the drawing the build is given.
    pub blocks_as_boxes: Option<std::sync::Arc<super::BoxBlocks>>,
}

impl Options {
    /// Whether [`Options::cancel`] has been set.
    pub fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Whether a list built with these options left block contents out because of the cap
    /// (`expanded` counts every expansion asked for, drawn or not).
    pub fn blocks_truncated(&self, expanded: usize) -> bool {
        expanded > self.max_block_expansion
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tolerance: 0.001,
            min_dash: 0.0,
            text: true,
            fill: true,
            lineweights: false,
            view_height: 0.0,
            plot_style_table: None,
            view: None,
            skip_viewport: None,
            transparency: false,
            cancel: None,
            max_block_expansion: super::MAX_BLOCK_EXPANSION,
            blocks_as_boxes: None,
        }
    }
}

/// Build the display list for a space. For a layout (paper space) this includes the model-space
/// geometry seen through each viewport, clipped to the viewport, and [`DisplayList::sheet`].
pub fn build(d: &Drawing, space: &Space, opts: &Options) -> DisplayList {
    build_space(d, space, opts, false)
}

/// Like [`build`] but for plotting: layers marked "do not plot" (such as `Defpoints`) are left out.
pub fn build_plot(d: &Drawing, space: &Space, opts: &Options) -> DisplayList {
    build_space(d, space, opts, true)
}

pub(crate) fn top_ctx<'a>(d: &'a Drawing, xf: Mat3, top: Handle, frozen: &'a [String], vp_colors: &'a [(String, Color)]) -> Ctx<'a> {
    Ctx {
        d,
        xf,
        block_color: Color::Index(7),
        block_layer: None,
        block_lw: Lineweight::Default,
        block_ltype: "Continuous".into(),
        depth: 0,
        top,
        frozen,
        vp_colors,
        lt_factor: 1.0,
        block_pstyle: None,
        block_transparency: 0,
    }
}

fn build_space(d: &Drawing, space: &Space, opts: &Options, plotting: bool) -> DisplayList {
    let opts = &with_point_view(d, space, opts);
    let styler = style_table(d, space, opts, plotting).map(|t| plotstyle::Styler::new(d, t));
    let mut b = Builder { list: DisplayList::default(), opts, plotting, styles: styler.as_ref(), named: None, shared_budget: None, transparency: 0 };
    if let Space::Paper(name) = space {
        b.list.sheet = paper::sheet(d, name);
    }
    if let Some(store) = d.space(space) {
        let paper = matches!(space, Space::Paper(_));
        #[cfg(not(target_arch = "wasm32"))]
        if !paper && !plotting && b.styles.is_none() && store.len() >= 2 * PARALLEL_CHUNK {
            let ents: Vec<&Entity> = store.iter().map(|e| e.as_ref()).collect();
            build_parallel(&mut b, d, &ents);
            return b.list;
        }
        let mut viewports = 0usize;
        for e in store.iter() {
            if paper && let EntityKind::Viewport(vp) = &e.kind {
                if viewports >= MAX_VIEWPORTS {
                    super::viewports::viewports_hit();
                }
                if viewports < MAX_VIEWPORTS {
                    viewports += 1;
                    viewport(&mut b, d, e, vp);
                    if plotting {
                        take_viewport_layers(&mut b.list);
                    }
                }
                continue;
            }
            entity(&mut b, &top_ctx(d, Mat3::IDENTITY, e.handle, &[], &[]), e);
        }
    }
    // A layout is drawn in paper units, so its pens become geometry now.
    if let Some(sheet) = b.list.sheet {
        pen::apply(&mut b.list, sheet.unit_mm);
    }
    b.list
}

/// Top-level entities per task when a display list is built on all cores.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const PARALLEL_CHUNK: usize = 256;

/// Build model space for the screen on all cores: the entities are split into chunks built
/// side by side, then joined in drawing order, so the list is the same as a one-thread build.
/// The canvas rebuilds the whole list at every 2x zoom step (in the background since zooming
/// stopped blocking the UI) and after every edit; one core made both slow on real drawings. Plots, layouts and plot styles keep the one-thread
/// path (they run once, and their pens and per-primitive layers are built along the way).
#[cfg(not(target_arch = "wasm32"))]
fn build_parallel(b: &mut Builder, d: &Drawing, ents: &[&Entity]) {
    use rayon::prelude::*;
    // The block-expansion count starts where the builder's is (0, or the earlier slices' in
    // [`build_slice`]).
    let budget = std::sync::atomic::AtomicUsize::new(b.list.expanded);
    let (opts, plotting) = (b.opts, b.plotting);
    let parts: Vec<DisplayList> = ents
        .par_chunks(PARALLEL_CHUNK)
        .map(|chunk| {
            let mut part =
                Builder { list: DisplayList::default(), opts, plotting, styles: None, named: None, shared_budget: Some(&budget), transparency: 0 };
            for e in chunk {
                entity(&mut part, &top_ctx(d, Mat3::IDENTITY, e.handle, &[], &[]), e);
            }
            part.list
        })
        .collect();
    // Chunks racing for the budget drop block contents by thread timing once it runs out. Then
    // the parallel result is thrown away and the entities are built in draw order on this thread,
    // where the first contents in draw order take the budget: the same list every run, and the
    // one a one-thread build makes. Below the cap nothing is dropped, so the chunks' list is
    // already that list.
    if budget.load(std::sync::atomic::Ordering::Relaxed) > opts.max_block_expansion {
        for e in ents {
            entity(b, &top_ctx(d, Mat3::IDENTITY, e.handle, &[], &[]), e);
        }
        return;
    }
    // One allocation per array for the joined list.
    b.list.prims.reserve(parts.iter().map(|p| p.prims.len()).sum());
    b.list.verts.reserve(parts.iter().map(|p| p.verts.len()).sum());
    b.list.tris.reserve(parts.iter().map(|p| p.tris.len()).sum());
    for part in parts {
        append(&mut b.list, part);
    }
}

/// The plot style table a build draws with: the one in `opts`, else (on screen) the layout's
/// when its page setup has "Display plot styles" on.
pub(crate) fn style_table(d: &Drawing, space: &Space, opts: &Options, plotting: bool) -> Option<std::sync::Arc<cadcraft_doc::PlotStyleTable>> {
    opts.plot_style_table.clone().or_else(|| match space {
        Space::Paper(n) if !plotting => d
            .layout(n)
            .filter(|l| l.page.show_plot_styles)
            .and_then(|l| cadcraft_doc::plot_style_table(d, &l.page.plot_style_table))
            .map(std::sync::Arc::new),
        _ => None,
    })
}

/// `opts` with a view height for relative point sizes: the extents height when none is given
/// and points draw as figures sized relative to the view.
pub(crate) fn with_point_view(d: &Drawing, space: &Space, opts: &Options) -> Options {
    let mut o = opts.clone();
    let relative = d.header.f64("PDSIZE", 0.0) <= 0.0 && point::sized(d.header.i64("PDMODE", 0));
    if !(o.view_height.is_finite() && o.view_height > 0.0) && relative {
        let ext = d.extents(space);
        o.view_height = if ext.is_empty() { 0.0 } else { ext.height().max(ext.width() * 1e-3) };
    }
    o
}

/// Build the display list for a set of loose entities (previews, rubber bands).
pub fn build_entities<'a, I: IntoIterator<Item = &'a Entity>>(d: &Drawing, ents: I, opts: &Options) -> DisplayList {
    let ents: Vec<&Entity> = ents.into_iter().collect();
    // Only previews holding points need the model extents for relative point sizes.
    let with_view;
    let opts = if ents.iter().any(|e| matches!(e.kind, EntityKind::Point(_))) {
        with_view = with_point_view(d, &Space::Model, opts);
        &with_view
    } else {
        opts
    };
    let mut b = Builder { list: DisplayList::default(), opts, plotting: false, styles: None, named: None, shared_budget: None, transparency: 0 };
    for e in ents {
        entity(&mut b, &top_ctx(d, Mat3::IDENTITY, e.handle, &[], &[]), e);
    }
    b.list
}

/// Build one slice of model-space entities for an export written slice by slice. The entities
/// are in stored draw order and the slices follow each other, so the lists drawn one after the
/// other are the list [`build`] makes of all of them at once (same primitives, same order); a big
/// slice is built on all cores like [`build`] does. `expanded` is the block-expansion count of the
/// earlier slices ([`DisplayList::expanded`] of the previous one), so [`MAX_BLOCK_EXPANSION`] caps
/// the whole drawing, not each slice.
pub fn build_slice(d: &Drawing, ents: &[&Entity], opts: &Options, expanded: usize) -> DisplayList {
    let opts = &with_point_view(d, &Space::Model, opts);
    let styler = style_table(d, &Space::Model, opts, false).map(|t| plotstyle::Styler::new(d, t));
    let list = DisplayList { expanded, ..DisplayList::default() };
    let mut b = Builder { list, opts, plotting: false, styles: styler.as_ref(), named: None, shared_budget: None, transparency: 0 };
    #[cfg(not(target_arch = "wasm32"))]
    if ents.len() >= 2 * PARALLEL_CHUNK && b.styles.is_none() {
        build_parallel(&mut b, d, ents);
        return b.list;
    }
    for e in ents {
        entity(&mut b, &top_ctx(d, Mat3::IDENTITY, e.handle, &[], &[]), e);
    }
    b.list
}

/// A layer whose switching off makes the count smaller (see [`BlockCensus::layers_off`]).
#[derive(Clone, Debug, PartialEq)]
pub struct LayerOff {
    pub layer: String,
    /// What the count falls by ([`COUNT_SATURATED`] when more than can be counted).
    pub saving: u64,
    /// The expansions asked for with that layer off; `None` when the count itself is more than can be
    /// counted (then only the saving is known).
    pub total_if_off: Option<u64>,
}

/// A block that, drawn as outline boxes, makes the count smaller (see [`BlockCensus::heaviest`]).
#[derive(Clone, Debug, PartialEq)]
pub struct BlockSaving {
    /// The block's name.
    pub block: String,
    /// What the count falls by when every reference to this block (and nothing else changed) is drawn as
    /// one box ([`COUNT_SATURATED`]: more than can be counted).
    pub saving: u64,
    /// What is left; `None` when the count itself is more than can be counted (then only the saving is known).
    pub total_if_boxed: Option<u64>,
}

/// The outlines a picture draws for a block it is asked to draw as boxes.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxedRefs {
    /// The block's name as the drawing spells it.
    pub block: String,
    /// The outlines drawn for it: every reference to it that is drawn and has something to outline, nested
    /// ones once per copy of the block holding them, an array once ([`COUNT_SATURATED`] when more than
    /// can be counted).
    pub outlines: u64,
}

/// What counting the block expansions of a build finds, from the block table without building:
/// the number, and what an answer needs when the build is too big or draws an array short.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockCensus {
    /// The expansions the build asks for ([`COUNT_SATURATED`], `u64::MAX`, when more than can be
    /// counted: nested references multiply past 1.8e19).
    pub total: u64,
    /// The largest single top-level object: the build expands one whole, so windows cannot split it.
    pub largest: Option<LargestRef>,
    /// The layers the drawn references (block references, multileader blocks, dimension blocks)
    /// sit on. The build takes one expansion for every entity of a block before it looks at the
    /// entity's layer, so only the layer the *references* are on can reduce a count, not the
    /// layers of their contents.
    pub reference_layers: Vec<String>,
    /// A drawn reference sits on a layer missing from the layer table: no layer switch reaches it,
    /// so the reference layers do not say where every reference is.
    pub references_off_table: bool,
    /// Only when `total` is past [`Options::max_block_expansion`]: each reference layer that
    /// makes the count smaller when switched off, the smallest count first.
    pub layers_off: Vec<LayerOff>,
    /// Arrays with more columns or rows than the 10,000 the build draws.
    pub clamped: Vec<ClampedArray>,
    /// Only when `total` is past [`Options::max_block_expansion`]: the blocks that make the count
    /// smallest when drawn as boxes, each with what is left if that block alone is a box, the
    /// biggest saving first, down to the one at which boxing all of them fits (the list ends
    /// there; when boxing every block still does not fit, it holds every block that saves any).
    pub heaviest: Vec<BlockSaving>,
    /// Only when `total` is past the limit: how many blocks the drawn references refer to that are
    /// still drawn with their contents (the candidates for `heaviest`).
    pub blocks_referenced: usize,
    /// With `heaviest` not empty: the count with every block in it drawn as a box.
    pub total_if_listed_boxed: u64,
    /// The blocks the picture is asked to draw as boxes, with the references of each that are drawn.
    pub boxed: Vec<BoxedRefs>,
    /// When the largest object is a dimension that is past the limit: the blocks of `heaviest` that its block
    /// refers to, at any depth (drawing those as boxes reduces the dimension; the dimension's own block is
    /// never drawn as a box).
    pub largest_holds: Vec<String>,
}

/// The blocks of `c.heaviest` that the dimension block `c.largest` refers to at any depth.
fn dimension_holds(d: &Drawing, mut c: BlockCensus, opts: &Options) -> BlockCensus {
    let Some(l) = c.largest.as_ref().filter(|l| l.kind == "dimension" && l.count > opts.max_block_expansion as u64) else { return c };
    if c.heaviest.is_empty() {
        return c;
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut found: HashSet<String> = HashSet::new();
    let mut todo: Vec<&str> = vec![l.block.as_str()];
    while let Some(name) = todo.pop() {
        let Some(blk) = d.block(name) else { continue };
        if !seen.insert(blk.name.as_str()) {
            continue;
        }
        for e in blk.entities.iter() {
            let inner = match &e.kind {
                EntityKind::Insert(i) => Some(i.block.as_str()),
                EntityKind::MLeader(m) => m.block.as_ref().map(|i| i.block.as_str()),
                EntityKind::Dimension(dm) => dm.block.as_deref(),
                _ => None,
            };
            if let Some(n) = inner {
                if let Some(b) = d.block(n) {
                    found.insert(b.name.clone());
                }
                todo.push(n);
            }
        }
    }
    c.largest_holds = c.heaviest.iter().filter(|b| found.contains(&b.block)).map(|b| b.block.clone()).collect();
    c
}

/// Count with `run` (the walk of the build's top-level objects under a [`Pass`]: the count and what it
/// noted). Past the limit, or when blocks are drawn as boxes, one more walk records the references and
/// everything per block and per layer comes from it by arithmetic (what each layer switched off and each
/// block drawn as boxes leaves, the outlines drawn). The only counts besides those two are the few that
/// find how many of the heaviest blocks, boxed together, make the picture fit.
fn census_of(opts: &Options, tables: bool, run: impl Fn(Pass) -> (u64, Stats)) -> BlockCensus {
    let (total, stats) = run(Pass::default());
    let mut c = BlockCensus {
        total,
        largest: stats.largest,
        reference_layers: stats.layers.values().cloned().collect(),
        references_off_table: stats.off_table,
        layers_off: Vec::new(),
        clamped: stats.clamped.into_values().collect(),
        heaviest: Vec::new(),
        blocks_referenced: 0,
        total_if_listed_boxed: 0,
        boxed: Vec::new(),
        largest_holds: Vec::new(),
    };
    let cap = opts.max_block_expansion as u64;
    let boxes = opts.blocks_as_boxes.as_deref().filter(|b| !b.is_empty());
    if (total <= cap || !tables) && boxes.is_none() {
        return c;
    }
    let noted = run(Pass { record: true, ..Pass::default() }).1;
    // A wide figure as the `u64` the answers carry ("more than can be counted" past it, and when not even the
    // wide arithmetic held).
    let narrow = |v: u128| u64::try_from(v).unwrap_or(COUNT_SATURATED);
    // What is left after a saving: exact in the wide arithmetic (so also where the `u64` total overflowed);
    // `None` only when not even that could be counted, never a guess.
    let wide_left = |saving: u128| (noted.wide_total != WIDE_SATURATED && saving != WIDE_SATURATED).then(|| narrow(noted.wide_total.saturating_sub(saving)));
    if let Some(b) = boxes {
        c.boxed = b.names().map(|n| BoxedRefs { block: n.to_string(), outlines: narrow(noted.outlines.get(n).copied().unwrap_or(0)) }).collect();
    }
    if total <= cap || !tables {
        return c;
    }
    let mut layers: Vec<(u128, LayerOff)> = Vec::new();
    for (key, saving) in &noted.layer_savings {
        if *saving > 0
            && let Some(name) = stats.layers.get(key)
        {
            layers.push((*saving, LayerOff { layer: name.clone(), saving: narrow(*saving), total_if_off: wide_left(*saving) }));
        }
    }
    layers.sort_by(|a, b| b.1.saving.cmp(&a.1.saving).then_with(|| b.0.cmp(&a.0)).then_with(|| a.1.layer.cmp(&b.1.layer)));
    c.layers_off = layers.into_iter().map(|(_, l)| l).collect();
    c.blocks_referenced = noted.savings.len();
    let mut each: Vec<(u128, BlockSaving)> = noted
        .savings
        .iter()
        .filter(|(_, saving)| **saving > 0)
        .map(|(name, saving)| (*saving, BlockSaving { block: name.clone(), saving: narrow(*saving), total_if_boxed: wide_left(*saving) }))
        .collect();
    // The biggest saving first (a saving that overflowed, "more than can be counted", first, the wider first).
    each.sort_by(|a, b| b.1.saving.cmp(&a.1.saving).then_with(|| b.0.cmp(&a.0)).then_with(|| a.1.block.cmp(&b.1.block)));
    let mut each: Vec<BlockSaving> = each.into_iter().map(|(_, b)| b).collect();
    // Boxing more blocks never costs more (a box is one unit, a copy at least one), so the list ends at
    // the first prefix whose blocks together fit, found by halving; when even all of them do not fit,
    // every one is listed.
    let names: Vec<String> = each.iter().map(|b| b.block.clone()).collect();
    let together = |k: usize| run(Pass { extra_boxes: names.get(..k).unwrap_or(&names), ..Pass::default() }).0;
    let (mut lo, mut hi) = (0usize, names.len());
    let mut listed = names.len();
    let mut total_listed = if names.is_empty() { total } else { together(names.len()) };
    if total_listed <= cap {
        while lo < hi && !opts.cancelled() {
            let mid = lo + (hi - lo) / 2;
            let t = together(mid + 1);
            if t <= cap {
                hi = mid;
                listed = mid + 1;
                total_listed = t;
            } else {
                lo = mid + 1;
            }
        }
    }
    each.truncate(listed);
    c.heaviest = each;
    c.total_if_listed_boxed = total_listed;
    c
}

/// The block expansions building the loose entities `ents` asks for ([`DisplayList::expanded`] of
/// a build with no limit), counted from the block table without building: what [`build_entities`]
/// and [`build_slice`] (`plotting` false) or the plot's top-level objects (`plotting` true) will
/// take from [`Options::max_block_expansion`], with the largest object, the layers the references
/// are on and the arrays drawn short. Stops early, with a count to discard, when `opts.cancel` is
/// set.
pub fn census_entities(d: &Drawing, ents: &[&Entity], plotting: bool, opts: &Options) -> BlockCensus {
    let table = super::count::LayerTable::new(d);
    dimension_holds(d, census_of(opts, true, |pass| {
        let mut counter = super::count::Counter::new(d, plotting, &[], pass, opts.blocks_as_boxes.as_deref(), &table, opts.cancel.as_deref());
        let n = ents.iter().map(|e| counter.top(e, d.anno_draw(e))).fold(0, u64::saturating_add);
        (n, counter.into_stats())
    }), opts)
}

/// [`count_expansions`] with the notes: for [`build`] (`plotting` false) or [`build_plot`]
/// (`plotting` true) of `space`, the entities' own and, for a layout, each viewport's model-space
/// contents. Counted from the block table without building.
pub fn census_space(d: &Drawing, space: &Space, plotting: bool, opts: &Options) -> BlockCensus {
    let table = super::count::LayerTable::new(d);
    dimension_holds(d, census_of(opts, true, |pass| walk_space(d, space, plotting, opts, &table, pass)), opts)
}

/// [`census_space`] without the tables past the limit (which layers to switch off, which blocks to draw as
/// boxes): the total, the largest object, the layers, the arrays drawn short and the references drawn as
/// boxes only, for a caller that never shows the tables.
pub fn census_space_total(d: &Drawing, space: &Space, plotting: bool, opts: &Options) -> BlockCensus {
    let table = super::count::LayerTable::new(d);
    census_of(opts, false, |pass| walk_space(d, space, plotting, opts, &table, pass))
}

/// The block expansions of a build of `space` with `opts` (its limit, blocks drawn as boxes, its
/// stop flag), the number only: one walk, no tables. A stopped count is a number to discard
/// ([`Options::cancelled`]).
pub fn count_space_with(d: &Drawing, space: &Space, plotting: bool, opts: &Options) -> u64 {
    walk_space(d, space, plotting, opts, &super::count::LayerTable::new(d), Pass::default()).0
}

fn walk_space(d: &Drawing, space: &Space, plotting: bool, opts: &Options, table: &super::count::LayerTable, pass: Pass) -> (u64, Stats) {
    let Some(store) = d.space(space) else { return (0, Stats::default()) };
    let cancel = opts.cancel.as_deref();
    let boxes = opts.blocks_as_boxes.as_deref();
    let mut counter = super::count::Counter::new(d, plotting, &[], pass, boxes, table, cancel);
    let mut stats = Stats::default();
    let mut n = 0u64;
    if !matches!(space, Space::Paper(_)) {
        n = store.iter().map(|e| counter.top(e, d.anno_draw(e))).fold(0, u64::saturating_add);
    } else {
        let mut viewports = 0usize;
        for e in store.iter() {
            let more = if let EntityKind::Viewport(vp) = &e.kind {
                if viewports >= MAX_VIEWPORTS {
                    super::viewports::viewports_hit();
                    continue;
                }
                viewports += 1;
                let (more, s) = super::viewports::count_viewport(d, e, vp, plotting, pass, boxes, table, cancel);
                stats.absorb(s);
                more
            } else {
                counter.top(e, d.anno_draw(e))
            };
            n = n.saturating_add(more);
        }
    }
    stats.absorb(counter.into_stats());
    (n, stats)
}

/// The block expansions of [`census_entities`] (the number only).
pub fn count_expansions<'a, I: IntoIterator<Item = &'a Entity>>(d: &Drawing, ents: I, plotting: bool) -> u64 {
    let ents: Vec<&Entity> = ents.into_iter().collect();
    census_entities(d, &ents, plotting, &Options::default()).total
}

/// The block expansions of [`census_space`] (the number only). Saturates at `u64::MAX`.
pub fn count_space(d: &Drawing, space: &Space, plotting: bool) -> u64 {
    census_space(d, space, plotting, &Options::default()).total
}

/// After a viewport is appended to a plot: the layers its contents carry in their handles
/// (see [`entity`]) go to [`DisplayList::prim_layers`], and the handles back to
/// [`VIEWPORT_CONTENT`]. The viewport's border was tagged when it was drawn.
///
/// Text glyphs seen through the viewport (marked in the handles' high half) keep their outline
/// primitive when it came through the clip whole; a glyph cut by the viewport edge stays
/// geometry.
fn take_viewport_layers(list: &mut DisplayList) {
    let start = list.prim_layers.len();
    for i in start..list.prims.len() {
        let Some(p) = list.prims.get(i).copied() else { break };
        list.prim_layers.push(u32::try_from(p.handle.0 & 0xFFFF_FFFF).unwrap_or(NO_LAYER));
        let bounds = Bounds2::from_points(list.points(&p).iter().copied());
        if let Some(t) = (p.handle.0 >> 32).checked_sub(1).and_then(|k| list.texts.get_mut(k as usize)) {
            let same = |a: Vec2, b: Vec2| a.dist(b) <= 1e-9 * (1.0 + a.len());
            let whole = t.prim == PlotText::NONE
                && p.kind == Kind::Tris
                && p.len == t.verts
                && same(bounds.min, t.bounds.min)
                && same(bounds.max, t.bounds.max);
            // A second piece (or a cut one) means the clip changed the glyph.
            t.prim = if whole { u32::try_from(i).unwrap_or(PlotText::NONE) } else { PlotText::CLIPPED };
        }
        if let Some(p) = list.prims.get_mut(i) {
            p.handle = VIEWPORT_CONTENT;
        }
    }
}
