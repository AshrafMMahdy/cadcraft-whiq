//! WHIQ: the server `cadcraft-cli mcp` runs — nothing hangs, work is never lost (the shared
//! "no dead stops" contract of the craft forks, CONTRACT-PARITY.md there).
//!
//! - **One worker thread** owns the drawings. The stdio loop never waits for it: a call that
//!   arrives while another runs waits `--busy-after-ms`, then is answered `busy` with
//!   `retry_after_ms` and the running job's id.
//! - **Jobs.** A call still running after `--job-after-ms` answers `{job_id, status: "running"}`
//!   and carries on; `async: true` (or opening a file of `--open-job-mb` or more) is a job from
//!   the start. `job_status` reports progress and keeps the result.
//! - `server_status`, `job_status` and `cancel` are answered by the stdio loop itself, even
//!   mid-call. `cancel` stops the running call at its next safe point; an `execute` or `batch` is
//!   rolled back whole.
//! - **Auto-save.** Unsaved drawings are written to `<name>.recovered-<stamp>.dxf` in the write
//!   root on eviction (`evict`, idle, memory), a panic, SIGTERM/SIGINT/SIGHUP, the client hanging
//!   up, and as checkpoints (`--checkpoint-edits`, `--checkpoint-secs`); the next answer names
//!   the file, and files found at start are announced.
#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::contract::{self, CLOSEST, ToolError, code};
use super::docs::{Ctx, Evicted, Progress, Settings, lock, rfc3339_now, stamp};
use super::tools::{Engine, PICTURE_LIMIT, Reply, definitions};

/// How the server behaves (the contract's flags).
#[derive(Clone, Debug)]
pub struct Config {
    pub settings: Settings,
    /// `--busy-after-ms`.
    pub busy_after: Duration,
    /// `--job-after-ms`.
    pub job_after: Duration,
    /// `--open-job-mb` in bytes.
    pub open_job_bytes: u64,
    /// `--idle-evict-secs`.
    pub idle_evict: Option<Duration>,
    /// `--checkpoint-edits` (0: off).
    pub checkpoint_edits: u64,
    /// `--checkpoint-secs` (`None`: off).
    pub checkpoint_interval: Option<Duration>,
    pub handle_signals: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            settings: Settings::default(),
            // AGREED LIMIT (owner, 2026-11-28): 300 ms — a call arriving while another runs waits this long, then answers `busy` with a retry time —
            // why: item 26 rule 5, "Timers, memory, and safety - agreed" — arbitrary by agreement.
            busy_after: Duration::from_millis(300),
            // AGREED LIMIT (owner, 2026-11-28): 15 s — a call still running then answers its job id and goes on as a job (--job-after-ms sets another)
            // — why: item 26 rule 5 — arbitrary by agreement; the answer says it is a job.
            job_after: Duration::from_millis(15_000),
            // AGREED LIMIT (owner, 2026-11-28): a file of 20 MB or more opens as a job at once (--open-job-mb sets another) — why: item 26 rule 7,
            // "agreed as long as it is visible" (the answer is a job id and says why) — arbitrary by agreement.
            open_job_bytes: 20 * 1024 * 1024,
            idle_evict: None,
            // AGREED LIMIT (owner, 2026-11-28): every 20 edits or 60 s of unsaved work it is written to its recovered file (server_status lists them)
            // — why: item 26 rule 5 — arbitrary by agreement.
            checkpoint_edits: 20,
            checkpoint_interval: Some(Duration::from_secs(60)),
            handle_signals: true,
        }
    }
}

const CONTROL_TOOLS: &[&str] = &["server_status", "job_status", "cancel"];
/// Readers whose answer is not paged by size (no continue_from): the control tools, and open (a reader since point 144, but called
/// again it opens the file again).
const UNPAGED: &[&str] = &["server_status", "job_status", "cancel", "open"];

/// The contract's tools beside the domain ones.
fn control_definitions() -> Vec<Value> {
    let ro = json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false});
    let ctl = json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false});
    vec![
        json!({"name": "server_status", "description": "The server: version, memory, fonts, roots, open drawings, the call running, jobs, recovered files, limits.", "inputSchema": {"type": "object", "properties": {}}, "annotations": ro}),
        json!({"name": "job_status", "description": "A job's status, progress and (when done) result. Without job_id: every job.", "inputSchema": {"type": "object", "properties": {"job_id": {"type": ["string", "integer"]}}}, "annotations": ro}),
        json!({"name": "cancel", "description": "Stop the running call (or the job named) at its next safe point; nothing it started is kept (an execute or batch is rolled back whole).", "inputSchema": {"type": "object", "properties": {"job_id": {"type": ["string", "integer"]}, "queued": {"type": "boolean"}}}, "annotations": ctl}),
        // (item 29.9, S2) the platform's: listed with `_meta["whiq/audience"] = "platform"`, which a supervisor reads to keep it off an
        // agent's list; it answers any client that calls it
        json!({"name": "evict", "description": "Auto-save every drawing with unsaved changes to its recovered file, then close them all (for a supervisor releasing memory). Answers the recovered and original paths.", "inputSchema": {"type": "object", "properties": {"reason": {"type": "string"}}}, "annotations": ctl, "_meta": {"whiq/audience": "platform"}}),
    ]
}

/// Every tool definition, with the common arguments added to each schema. `continue_from` only on a reading tool (WHIQ item 26,
/// rule 2: a tool that changes the drawing is never called again for the rest of its answer — it would repeat its changes).
pub fn all_definitions() -> Vec<Value> {
    let mut v = control_definitions();
    v.extend(definitions());
    for d in &mut v {
        let reads = d["annotations"]["readOnlyHint"].as_bool() == Some(true) && !UNPAGED.contains(&d["name"].as_str().unwrap_or(""));
        if let Some(props) = d.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) {
            props.entry("caller").or_insert(json!({"type": "string", "description": "Who is asking (stamped on saves)"}));
            props.entry("async").or_insert(json!({"type": "boolean", "description": "Run as a job at once (job_status for the result)"}));
            if reads {
                props
                    .entry("continue_from")
                    .or_insert(json!({"type": "integer", "minimum": 0, "description": "Resume a list here: the continue_from an answer gave"}));
            }
        }
    }
    v
}

/// Whether `tool` only reads (its answer pages by size; anything else's answer is listed and cut, never paged).
fn reads(tool: &str) -> bool {
    !UNPAGED.contains(&tool) && definitions().iter().any(|d| d["name"] == tool && d["annotations"]["readOnlyHint"].as_bool() == Some(true))
}

#[derive(Clone, Debug, PartialEq)]
enum JobState {
    Running,
    Done,
    Failed,
    Cancelled,
}

fn state_name(s: &JobState) -> &'static str {
    match s {
        JobState::Running => "running",
        JobState::Done => "done",
        JobState::Failed => "failed",
        JobState::Cancelled => "cancelled",
    }
}

struct Job {
    tool: String,
    state: JobState,
    started: Instant,
    finished: Option<Instant>,
    result: Option<Value>,
    handed_off: bool,
    client_cancelled: bool,
    progress: Progress,
}

#[derive(Clone)]
struct Running {
    tool: String,
    job: u64,
    started: Instant,
    id: Value,
    token: Option<Value>,
}

enum Work {
    Call { tool: String, args: Value, job: u64, done: mpsc::Sender<Value> },
    Evict { reason: String, done: Option<mpsc::Sender<Value>> },
}

/// What the stdio side knows of each open drawing (after every call).
#[derive(Clone)]
struct DocSnap {
    handle: String,
    uid: u64,
    name: String,
    path: Option<String>,
    dirty: bool,
    active: bool,
    entities: usize,
    format: String,
    drawing: Arc<cadcraft_engine::doc::Drawing>,
}

#[derive(Default)]
struct Checkpoint {
    path: Option<PathBuf>,
    seen: usize,
    written: usize,
    edits: u64,
    since: Option<Instant>,
}

struct Shared {
    out: Mutex<Box<dyn Write + Send>>,
    jobs: Mutex<(u64, BTreeMap<u64, Job>)>,
    busy: Mutex<Option<Running>>,
    snapshot: Mutex<Vec<DocSnap>>,
    recovered: Mutex<Vec<Value>>,
    unannounced: Mutex<Vec<Value>>,
    evicted: Mutex<Vec<Evicted>>,
    checkpoints: Mutex<HashMap<u64, Checkpoint>>,
    checkpoint_writes: AtomicU64,
    calls: AtomicU64,
    busy_replies: AtomicU64,
    last_activity: Mutex<Instant>,
    idle_done: AtomicBool,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Progress>>,
    note: Mutex<(u64, f64, Option<Instant>)>,
    config: Config,
    started: Instant,
}

/// Why a job id may be unknown (the 200 kept are marked where they are dropped): item 76, the words said "once 200 newer ones have
/// run", but a call answered within `--job-after-ms` is never kept, and the 200 counts only the jobs kept.
const FORGOTTEN: &str = "a call answered directly is not kept as a job, and a finished job is forgotten once 200 newer jobs are kept";

fn job_name(n: u64) -> String {
    format!("job-{n}")
}
fn parse_job(s: &str) -> Option<u64> {
    let t = s.trim().to_ascii_lowercase();
    t.trim_start_matches("job").trim_start_matches(['-', '_', ' ']).parse().ok()
}
fn retry_after(elapsed_ms: u64) -> u64 {
    // AGREED LIMIT (owner, 2026-11-28): a quarter of the time the call has run, from 250 ms to 5 s — the retry time a busy answer gives — why: item 26
    // rule 5 — arbitrary by agreement.
    (elapsed_ms / 4).clamp(250, 5000)
}

/// `{content, structuredContent, isError}` of a control tool's result (never cut) or an error.
fn tool_value(r: Result<Reply, ToolError>) -> Value {
    answer(r, None)
}

/// `{content, structuredContent, isError}` of a tool's result under the answer rule (WHIQ item 26, rule 2: the platform's own, held
/// here too, `answer_cap`): `rule` is (the tool, whether it only reads, the `continue_from` asked, the write root). A reading tool
/// pages by size and a page that still does not fit is cut by structure, the whole answer in the write root; any other tool's
/// answer lists 25 of a long list (the total and the file) and is cut the same way. A markdown answer is written from what is kept.
/// The write root, for answers cut outside a call (a control tool's, an argument refusal): saved there too, never in the temp folder.
static WRITE_ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

fn answer(r: Result<Reply, ToolError>, rule: Option<(&str, bool, usize, Option<&Path>)>) -> Value {
    let cap = super::answer_cap::cap;
    let max = super::answer_cap::MAX_ANSWER_CHARS;
    let root = WRITE_ROOT.get().and_then(|r| r.as_deref());
    let (tool, dir) = rule.map_or(("answer", root), |(t, _, _, d)| (t, d.or(root)));
    match r {
        Ok(reply) => {
            let mut sc = reply.value;
            // (a page with its Markdown beside it is sized for both: the Markdown is written from the page kept)
            // AGREED LIMIT (owner, 2026-11-28): half the answer rule (65,536 characters) — a reading page that carries its Markdown
            // beside it; `continue_from` gives the next page — why: item 26 rule 6, "Necessary limits - agreed" (classified in item 76)
            // — necessary because the page and the Markdown written from it ride in one answer held to the rule.
            let page = if reply.markdown.is_some() { max / 2 } else { max };
            if let Some((tool, reads, from, dir)) = rule.filter(|_| reply.trim) {
                sc = if reads {
                    if from > 0 && sc.get("continue_from").is_none() && sc.get("offset").is_none() {
                        contract::trim_from(sc, from, page)
                    } else {
                        contract::trim_result(sc, page)
                    }
                } else {
                    super::answer_cap::listed(sc, tool, dir)
                };
            }
            if let (Some(section), Some(o)) = (reply.markdown.as_deref(), sc.clone().as_object()) {
                // The supervisor hands callers the structured result only: the markdown rides in it too.
                let md = super::read::markdown(section, &Value::Object(o.clone()));
                if let Some(o) = sc.as_object_mut() {
                    o.insert("markdown".into(), json!(md));
                }
            }
            // Every answer is held to the rule, whatever made it (a picture's own tiles, a control tool's lists too): over it, cut by
            // structure and saved whole (WHIQ item 26, rule 2; pictures travel as their own blocks, outside it).
            let sc = cap(sc, tool, dir, "");
            let text = match (&reply.markdown, sc.get("markdown").and_then(Value::as_str)) {
                (Some(_), Some(m)) => m.to_string(),
                _ => reply.text.unwrap_or_else(|| serde_json::to_string(&sc).unwrap_or_default()),
            };
            let mut content = vec![json!({"type": "text", "text": text})];
            content.extend(reply.extra);
            let sc = if sc.is_object() { sc } else { json!({"result": sc}) };
            json!({"content": content, "structuredContent": sc, "isError": false})
        }
        Err(e) => {
            // (an error is held to the rule too: a message can echo what the caller sent; a changing tool's error lists as its answer
            // does — 25 of an atomic edit's 101 results, with the total — item 26 blind review)
            let ev = if rule.is_some_and(|(_, reads, _, _)| !reads) { super::answer_cap::listed(e.to_value(), tool, dir) } else { e.to_value() };
            let sc = cap(json!({"error": ev}), tool, dir, "");
            let text = if super::answer_cap::answer_chars(&sc) < max && !sc.to_string().contains("result_truncated") {
                e.text()
            } else {
                serde_json::to_string(&sc).unwrap_or_default()
            };
            json!({"content": [{"type": "text", "text": text}], "structuredContent": sc, "isError": true})
        }
    }
}

fn failure(e: &ToolError) -> Value {
    answer(Err(e.clone()), None)
}

/// The memory the process uses, from the OS.
fn memory() -> Value {
    match memory_stats::memory_stats() {
        Some(m) => {
            json!({"rss_bytes": m.physical_mem, "committed_bytes": m.virtual_mem, "measured": true, "source": if cfg!(windows) { "GetProcessMemoryInfo" } else if cfg!(target_os = "macos") { "task_info" } else { "/proc/self" }})
        }
        None => json!({"rss_bytes": null, "committed_bytes": null, "measured": false, "source": "unavailable"}),
    }
}
fn rss() -> Option<u64> {
    memory_stats::memory_stats().map(|m| m.physical_mem as u64)
}

/// The fonts the binary carries (craft-fonts at build time).
pub fn fonts() -> Value {
    let f = cadcraft_engine::fonts::CRAFT_FONTS;
    let mut families: Vec<String> = f.iter().map(|x| x.family.to_string()).collect();
    families.dedup();
    let arabic = f.iter().find(|x| x.scripts.contains(&"Arab")).map(|x| format!("{} {}", x.family, x.style).trim_end_matches(" Regular").to_string());
    json!({"source": "craft-fonts", "faces": f.len(), "families": families, "default": "CADCraft stroke font (built in)", "arabic": arabic})
}

impl Shared {
    fn write(&self, v: &Value) {
        let mut out = lock(&self.out);
        let _ = out.write_all(v.to_string().as_bytes());
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }
    fn touch(&self) {
        *lock(&self.last_activity) = Instant::now();
        self.idle_done.store(false, Ordering::SeqCst);
    }

    fn announce(&self, reply: &mut Value) {
        let news = std::mem::take(&mut *lock(&self.unannounced));
        if news.is_empty() {
            return;
        }
        let paths: Vec<String> = news.iter().filter_map(|e| e["path"].as_str().map(str::to_string)).collect();
        // (item 26, rule 3: 25 of them with the total; server_status lists every one)
        let total = news.len();
        if let Some(sc) = reply.pointer_mut("/result/structuredContent").and_then(Value::as_object_mut) {
            sc.insert("recovered_files".into(), Value::Array(news.into_iter().take(super::answer_cap::LISTED).collect()));
            if total > super::answer_cap::LISTED {
                sc.insert("recovered_files_total".into(), json!(total));
                sc.insert(
                    "recovered_files_note".into(),
                    json!(format!("the first {} of {total}; server_status lists every recovered file", super::answer_cap::LISTED)),
                );
            }
        }
        // (item 26 blind review: the answer with them is held to the rule again — 30 recovered files took a page to 136,661 characters)
        if let Some(sc) = reply.pointer_mut("/result/structuredContent") {
            let held = super::answer_cap::cap(sc.take(), "answer", self.config.settings.roots.write.as_deref(), "");
            *sc = held;
        }
        if let Some(c) = reply.pointer_mut("/result/content").and_then(Value::as_array_mut) {
            let shown: Vec<&str> = paths.iter().take(super::answer_cap::LISTED).map(String::as_str).collect();
            let more = if total > shown.len() { format!(" and {} more (server_status lists them)", total - shown.len()) } else { String::new() };
            c.push(json!({"type": "text", "text": format!("unsaved work was auto-saved to recovered files: {}{more} (open one to continue it)", shown.join(", "))}));
        }
    }

    /// Write `snap`'s drawing to its recovered file (the checkpoint file when it has one).
    fn autosave(&self, snap: &DocSnap, why: &str) -> Option<PathBuf> {
        let dir = self
            .config
            .settings
            .roots
            .write
            .clone()
            .or_else(|| snap.path.as_deref().and_then(|p| Path::new(p).parent().map(Path::to_path_buf)).filter(|d| !d.as_os_str().is_empty()))
            .or_else(|| std::env::current_dir().ok())?;
        let stem = Path::new(&snap.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Drawing".into());
        let stem: String = stem.chars().map(|c| if c.is_alphanumeric() || " -_.()".contains(c) { c } else { '_' }).collect();
        let existing = lock(&self.checkpoints).get(&snap.uid).and_then(|c| c.path.clone());
        let path = existing.unwrap_or_else(|| {
            let base = format!("{}.recovered-{}", stem.trim(), stamp());
            let mut p = dir.join(format!("{base}.dxf"));
            let mut n = 2;
            // (item 26, B25: no count — after 999 clashes the last name was overwritten)
            while p.exists() {
                p = dir.join(format!("{base}-{n}.dxf"));
                n += 1;
            }
            p
        });
        let bytes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cadcraft_io::write_with(&snap.drawing, "recovered.dxf", &cadcraft_io::SaveOptions::default())
        }));
        let Ok(Ok(bytes)) = bytes else {
            eprintln!("cadcraft-cli: {why}: the drawing could not be written for auto-save");
            return None;
        };
        match super::files::write_file(&path, &bytes, super::files::WritePolicy { old_copies: false, overwrite: true }) {
            Ok(_) => {
                eprintln!("cadcraft-cli: {why}: unsaved work auto-saved to {}", path.display());
                {
                    let mut m = lock(&self.checkpoints);
                    let c = m.entry(snap.uid).or_default();
                    c.path = Some(path.clone());
                    c.written = Arc::as_ptr(&snap.drawing) as usize;
                    c.seen = c.written;
                    c.edits = 0;
                    c.since = None;
                }
                if why != "checkpoint" {
                    let shown = self.config.settings.roots.show(&path);
                    let e = json!({"path": shown, "reason": why, "original": snap.path, "at": rfc3339_now(), "document": snap.handle});
                    let mut r = lock(&self.recovered);
                    r.retain(|x| x["path"] != e["path"]);
                    r.push(e.clone());
                    let mut u = lock(&self.unannounced);
                    u.retain(|x| x["path"] != e["path"]);
                    u.push(e);
                }
                Some(path)
            }
            Err(e) => {
                eprintln!("cadcraft-cli: {why}: auto-save to {} failed: {}", path.display(), e.reason);
                None
            }
        }
    }

    fn autosave_all(&self, why: &str) -> Vec<PathBuf> {
        let snap = lock(&self.snapshot).clone();
        snap.iter().filter(|d| d.dirty).filter_map(|d| self.autosave(d, why)).collect()
    }

    /// After each call: count changes per drawing, forget a checkpoint once its drawing is saved.
    fn note_call(&self) {
        let snap = lock(&self.snapshot).clone();
        let mut m = lock(&self.checkpoints);
        m.retain(|uid, _| snap.iter().any(|d| d.uid == *uid));
        for s in &snap {
            let ptr = Arc::as_ptr(&s.drawing) as usize;
            let c = m.entry(s.uid).or_insert_with(|| Checkpoint {
                seen: ptr,
                written: if s.dirty { 0 } else { ptr },
                edits: u64::from(s.dirty),
                since: s.dirty.then(Instant::now),
                path: None,
            });
            if ptr != c.seen {
                c.seen = ptr;
                if s.dirty {
                    c.edits += 1;
                    c.since.get_or_insert_with(Instant::now);
                }
            }
            if !s.dirty {
                if let Some(p) = c.path.take() {
                    let shown = self.config.settings.roots.show(&p);
                    if !lock(&self.recovered).iter().any(|r| r["path"] == shown.as_str()) {
                        let _ = std::fs::remove_file(&p);
                    }
                }
                c.edits = 0;
                c.since = None;
                c.written = ptr;
            }
        }
    }

    fn checkpoint_if_due(&self) {
        let snap = lock(&self.snapshot).clone();
        for d in snap.iter().filter(|d| d.dirty) {
            let due = {
                let m = lock(&self.checkpoints);
                let n = self.config.checkpoint_edits;
                m.get(&d.uid).is_some_and(|c| {
                    Arc::as_ptr(&d.drawing) as usize != c.written
                        && c.edits > 0
                        && ((n > 0 && c.edits >= n) || self.config.checkpoint_interval.is_some_and(|i| c.since.is_some_and(|t| t.elapsed() >= i)))
                })
            };
            if due && self.autosave(d, "checkpoint").is_some() {
                self.checkpoint_writes.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn progress_fields(p: &Progress, tool: &str, done: bool) -> Value {
        let stage = if p.stage.is_empty() { tool.to_string() } else { p.stage.clone() };
        let mut stages = p.stages.clone();
        if stages.is_empty() {
            stages.push(stage.clone());
        }
        let frac = if done {
            1.0
        } else if p.total > 0 {
            ((p.done as f64 / p.total as f64).min(0.99) * 1000.0).round() / 1000.0
        } else {
            0.0
        };
        json!({"progress": frac, "stage": stage, "steps": {"done": p.done, "total": p.total}, "stages": stages})
    }

    fn job_summary(&self, n: u64, j: &Job) -> Value {
        let elapsed = j.finished.unwrap_or_else(Instant::now).duration_since(j.started).as_millis() as u64;
        let p = if j.state == JobState::Running { lock(&self.progress).clone() } else { j.progress.clone() };
        let mut v = json!({"job_id": job_name(n), "tool": j.tool, "status": state_name(&j.state), "elapsed_ms": elapsed});
        if let (Some(o), Value::Object(f)) = (v.as_object_mut(), Self::progress_fields(&p, &j.tool, j.state == JobState::Done)) {
            o.extend(f);
        }
        v
    }

    fn status(&self) -> Value {
        let snap = lock(&self.snapshot).clone();
        let busy = lock(&self.busy).clone();
        let jobs: Vec<Value> = {
            lock(&self.jobs).1.iter().filter(|(_, j)| j.handed_off || j.state == JobState::Running).map(|(n, j)| self.job_summary(*n, j)).collect()
        };
        let current = busy.map(|b| {
            let mut v = json!({"tool": b.tool, "job_id": job_name(b.job), "elapsed_ms": b.started.elapsed().as_millis() as u64, "cancelling": self.cancel.load(Ordering::Relaxed)});
            if let (Some(o), Value::Object(f)) = (v.as_object_mut(), Self::progress_fields(&lock(&self.progress), &b.tool, false)) {
                o.extend(f);
            }
            v
        });
        let cps = {
            let m = lock(&self.checkpoints);
            json!({
                "every_edits": self.config.checkpoint_edits, "every_secs": self.config.checkpoint_interval.map(|d| d.as_secs()).unwrap_or(0),
                "pending_edits": m.values().map(|c| c.edits).sum::<u64>(), "writes": self.checkpoint_writes.load(Ordering::Relaxed),
                "files": m.iter().filter_map(|(uid, c)| c.path.as_ref().map(|p| json!({"path": self.config.settings.roots.show(p), "document": format!("doc-{uid}")}))).collect::<Vec<_>>(),
            })
        };
        let s = &self.config.settings;
        let mut mem = memory();
        mem["limit_bytes"] = json!(s.max_memory_bytes);
        json!({
            "server": "cadcraft", "version": env!("CARGO_PKG_VERSION"), "protocol": crate::PROTOCOL_VERSION, "pid": std::process::id(),
            "uptime_ms": self.started.elapsed().as_millis() as u64, "backend": "headless CADCraft engine (DWG via the acadrust bridge, DXF native)", "author": s.author,
            "memory": mem, "fonts": fonts(),
            "roots": {"read": s.roots.read.as_ref().map(|p| p.display().to_string()), "write": s.roots.write.as_ref().map(|p| p.display().to_string())},
            "documents": snap.iter().map(|d| json!({"document": d.handle, "name": d.name, "path": d.path, "dirty": d.dirty, "active": d.active, "entities": d.entities, "format": d.format})).collect::<Vec<_>>(),
            "current_call": current, "jobs": jobs,
            "recovered_files": lock(&self.recovered).clone(),
            "evicted": lock(&self.evicted).iter().map(Evicted::to_value).collect::<Vec<_>>(),
            "checkpoints": cps,
            "idle_ms": lock(&self.last_activity).elapsed().as_millis() as u64,
            "calls": self.calls.load(Ordering::Relaxed), "busy_replies": self.busy_replies.load(Ordering::Relaxed),
            "formats": {"read": ["dwg (R13–2018+: AC1012–AC1032)", "dxf (R12–2018, ASCII and binary)"], "write": ["dwg (2000–2018)", "dxf (2000–2018)", "pdf", "svg", "png"]},
            "limits": {
                "max_answer_chars": super::answer_cap::MAX_ANSWER_CHARS, "max_memory_mb": s.max_memory_bytes.map(|b| b / (1024 * 1024)),
                "busy_after_ms": self.config.busy_after.as_millis() as u64, "job_after_ms": self.config.job_after.as_millis() as u64,
                "open_job_bytes": self.config.open_job_bytes, "idle_evict_secs": self.config.idle_evict.map(|d| d.as_secs()), "old_copies": s.old_copies,
                "file_size": "none (DWG/DXF read as a whole; the DXF rendition of a DWG is bounded by a share of the memory budget)",
            },
        })
    }

    fn cancel_call(&self, args: &Value) -> Value {
        let asked = args.get("job_id").or(args.get("id")).or(args.get("job")).map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });
        let busy = lock(&self.busy).clone();
        let target = match (&asked, busy.as_ref()) {
            (None, Some(b)) => Some(b.clone()),
            (Some(t), Some(b)) if parse_job(t) == Some(b.job) => Some(b.clone()),
            _ => None,
        };
        if let Some(b) = target {
            self.cancel.store(true, Ordering::SeqCst);
            if let Some(j) = lock(&self.jobs).1.get_mut(&b.job) {
                j.handed_off = true;
            }
            return tool_value(Ok(Reply::json(json!({"cancelled": true, "status": "cancelling", "job_id": job_name(b.job), "tool": b.tool,
                // AGREED LIMIT (owner, 2026-11-28): 500 ms — the retry time a cancel answers — why: item 26 rule 5 — arbitrary by agreement.
                "retry_after_ms": 500,
                "next_step": format!("it stops at its next safe point and keeps nothing; job_status with job_id \"{}\" then says cancelled", job_name(b.job))}))));
        }
        let jobs = lock(&self.jobs);
        match asked {
            None => {
                tool_value(Ok(Reply::json(json!({"cancelled": false, "status": "not_running", "next_step": "no call is running: nothing to stop"}))))
            }
            Some(t) => match parse_job(&t).and_then(|n| jobs.1.get(&n).map(|j| (n, j))) {
                Some((n, j)) => tool_value(Ok(Reply::json(
                    json!({"cancelled": false, "status": state_name(&j.state), "job_id": job_name(n), "tool": j.tool, "next_step": format!("the job had ended; job_status with job_id \"{}\" has its result", job_name(n))}),
                ))),
                None => {
                    let ids: Vec<String> = jobs.1.keys().map(|n| job_name(*n)).collect();
                    failure(
                        &ToolError::new(
                            code::NOT_FOUND,
                            format!("there is no job `{t}` ({})", FORGOTTEN),
                            "use a job_id a call returned; job_status without job_id lists the jobs",
                        )
                        .with("closest", json!(contract::closest(&t, ids.iter().map(String::as_str), CLOSEST))),
                    )
                }
            },
        }
    }

    fn all_jobs(&self) -> Value {
        let jobs = lock(&self.jobs);
        let list: Vec<Value> =
            jobs.1.iter().filter(|(_, j)| j.handed_off || j.state == JobState::Running).map(|(n, j)| self.job_summary(*n, j)).collect();
        tool_value(Ok(Reply::json(json!({"jobs": list}))))
    }

    fn job_status(&self, args: &Value) -> Value {
        let Some(asked) = args.get("job_id").or(args.get("id")).or(args.get("job")).filter(|v| !v.is_null()) else { return self.all_jobs() };
        let text = match asked {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let jobs = lock(&self.jobs);
        let Some((n, j)) = parse_job(&text).and_then(|n| jobs.1.get(&n).map(|j| (n, j))) else {
            let ids: Vec<String> = jobs.1.keys().map(|n| job_name(*n)).collect();
            return failure(
                &ToolError::new(
                    code::NOT_FOUND,
                    format!("there is no job `{text}` ({})", FORGOTTEN),
                    "use a job_id a call returned; job_status without job_id lists the jobs",
                )
                .with("closest", json!(contract::closest(&text, ids.iter().map(String::as_str), CLOSEST))),
            );
        };
        let mut v = self.job_summary(n, j);
        let mut pictures = Vec::new();
        match (&j.state, &j.result) {
            (JobState::Running, _) => {
                v["retry_after_ms"] = json!(retry_after(j.started.elapsed().as_millis() as u64));
                v["cancelling"] = json!(self.cancel.load(Ordering::Relaxed));
                v["next_step"] = json!(format!("the job is still running; call job_status with job_id \"{}\" again", job_name(n)));
            }
            (state, Some(r)) => {
                if r["isError"] == true {
                    v["error"] = r["structuredContent"]["error"].clone();
                    v["next_step"] = json!(if *state == JobState::Cancelled {
                        "the job was cancelled; the drawing is as it was before it"
                    } else {
                        "the job failed; see error.next_step"
                    });
                } else {
                    v["result"] = r["structuredContent"].clone();
                    v["next_step"] = json!("the job is finished; its result is in `result`");
                }
                pictures = r["content"].as_array().map(|c| c.iter().filter(|b| b["type"] != "text").cloned().collect()).unwrap_or_default();
            }
            _ => {}
        }
        let mut out = tool_value(Ok(Reply::json(v)));
        if let Some(c) = out["content"].as_array_mut() {
            c.extend(pictures);
        }
        out
    }

    fn progress_notification(&self) -> Option<Value> {
        let (job, token, tool, started) = {
            let b = lock(&self.busy);
            let r = b.as_ref()?;
            (r.job, r.token.clone()?, r.tool.clone(), r.started)
        };
        let p = lock(&self.progress).clone();
        let mut note = lock(&self.note);
        if note.0 != job {
            *note = (job, 0.0, None);
        }
        let now = Instant::now();
        let counted = p.total > 0 && (p.done as f64) > note.1;
        // AGREED LIMIT (owner, 2026-11-28): 1 s — a progress notification beats at least this often while the count does not move — why:
        // item 26 rule 5, "Timers, memory, and safety - agreed" (classified in item 76) — arbitrary by agreement.
        let beat = note.2.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1));
        if !counted && !beat {
            return None;
        }
        let value = if counted { p.done as f64 } else { note.1 + 0.001 };
        note.1 = value;
        note.2 = Some(now);
        let stage = if p.stage.is_empty() { tool } else { p.stage };
        let secs = started.elapsed().as_secs();
        let mut params = json!({"progressToken": token, "progress": value, "message": if p.total > 0 { format!("{stage}: {} of {} ({secs} s)", p.done, p.total) } else { format!("{stage} ({secs} s)") }});
        if p.total > 0 {
            params["total"] = json!(p.total);
        }
        Some(json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": params}))
    }
}

/// Recovered files already in `dir` (an earlier process's), reason `found`.
fn find_recovered(roots: &super::files::Roots) -> Vec<Value> {
    let Some(dir) = roots.write.as_deref() else { return Vec::new() };
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|it| {
            it.filter_map(Result::ok)
                // WHIQ (item 68): only CadCraft's own (it writes a recovered drawing as .dxf; not an atomic write's .cctmp) —
                // another engine's in the same folder (a schedule, a workbook) is not this server's unsaved work, and it cannot
                // open them; nor a kept OLD_ copy of a recovered file a save replaced (as GridCraft, WordCraft and DeckCraft skip it)
                .filter(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let n = name.to_ascii_lowercase();
                    n.contains(".recovered-") && n.ends_with(".dxf") && !name.starts_with("OLD_") && e.path().is_file()
                })
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v.into_iter().map(|p| json!({"path": roots.show(&p), "reason": "found", "original": null, "at": null})).collect()
}

const INSTRUCTIONS: &str = "CADCraft reads and writes AutoCAD drawings (DWG R13–2018+, DXF R12–2018). The tools: open {path} / new \
make a drawing active and answer its `document` handle — pass it as `document` to act on that drawing while others are open (default: \
the active one); open also says what a save would drop (`would_drop`). inspect reads it: the summary (units, layouts, layers, blocks, \
title blocks) and, by section, every text, dimension value, title-block attribute, entity, layer, block and layout, a take-off of \
quantities, or find for text and names. render draws a space as SVG (tiles, windows, layers on/off) or a PNG to look at. Every change \
is a command, run with execute or many in one call with batch (all or nothing unless keepGoing): list_commands {query: \"dim\"} \
gives a command's params. The common ones: line {points} · pline {points, closed} · circle {center, radius} · arc · text {at, text, \
height} · mtext · hatch · dimlinear · insert {name, at, attribs} · move / copy / rotate / scale / mirror {handles, …} · erase \
{handles} · textedit {handle, text} · properties.set {handles, layer, color, …} · layer.new / layer.set / layer.delete / \
layer.current {name, …} · rename {table, from, to} · block {name, base, handles} · attedit {handle | block, values} · blocks.delete \
{name} · purge · layout.set {name} · undo; {text} types a command line. save writes the drawing: dwg, dxf or dwt save it (it is on that \
file after), pdf, svg or png write a copy; close frees one. Paths are inside the read and write roots (relative names are looked up \
there); a save never replaces an existing file silently: it becomes OLD_<name> (overwrite: true replaces it). Answers: a failure says \
what to do next (`next_step`); `busy` means retry after `retry_after_ms`; a long call answers with a `job_id` to poll with job_status \
(cancel stops it, nothing of it kept); server_status always answers. A long answer is paged (`continue_from`) or kept whole in a \
file it names. `documents_touched` in an answer says which drawings the call opened, closed, saved or changed.";

/// Serve MCP on `input` / `output` until `input` closes.
pub fn serve(config: Config, input: impl BufRead + Send + 'static, output: impl Write + Send + 'static) -> std::io::Result<()> {
    let _ = WRITE_ROOT.set(config.settings.roots.write.clone());
    let found = find_recovered(&config.settings.roots);
    let shared = Arc::new(Shared {
        out: Mutex::new(Box::new(output)),
        jobs: Mutex::new((0, BTreeMap::new())),
        busy: Mutex::new(None),
        snapshot: Mutex::new(Vec::new()),
        recovered: Mutex::new(found.clone()),
        unannounced: Mutex::new(found.clone()),
        evicted: Mutex::new(Vec::new()),
        checkpoints: Mutex::new(HashMap::new()),
        checkpoint_writes: AtomicU64::new(0),
        calls: AtomicU64::new(0),
        busy_replies: AtomicU64::new(0),
        last_activity: Mutex::new(Instant::now()),
        idle_done: AtomicBool::new(false),
        cancel: Arc::new(AtomicBool::new(false)),
        progress: Arc::new(Mutex::new(Progress::default())),
        note: Mutex::new((0, 0.0, None)),
        config: config.clone(),
        started: Instant::now(),
    });
    if config.handle_signals {
        let s = shared.clone();
        if let Err(e) = ctrlc::set_handler(move || {
            s.autosave_all("signal");
            std::process::exit(143);
        }) {
            eprintln!("cadcraft-cli: signals are not handled ({e}); unsaved work is still auto-saved on eviction and hang-up");
        }
    }

    let (work_tx, work_rx) = mpsc::channel::<Work>();
    let ws = shared.clone();
    // AGREED LIMIT (owner, 2026-11-28): 64 MiB — the drawing worker's stack (a thread's stack has a fixed size); the deep work it runs
    // has its own depth bounds, said when hit (block nesting, AutoLISP, SVG groups, MTEXT and GD&T braces) — why: item 26 rule 5,
    // "Timers, memory, and safety - agreed" (classified in item 76) — necessary because a thread is given its stack when it starts.
    let worker = std::thread::Builder::new().name("cadcraft-worker".into()).stack_size(64 << 20).spawn(move || worker_loop(&ws, work_rx))?;

    // AGREED LIMIT (owner, 2026-11-28): the background polls — idle every 200 ms, checkpoint every 250 ms, progress every 100 ms; the
    // hang-up wait 50 ms and a call's busy wait 5 ms — they only time the checks — why: item 26 rule 5, "Timers, memory, and safety -
    // agreed" (classified in item 76) — arbitrary by agreement.
    if let Some(idle) = config.idle_evict {
        let s = shared.clone();
        let tx = work_tx.clone();
        let _ = std::thread::Builder::new().name("cadcraft-idle".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(200));
                if lock(&s.last_activity).elapsed() < idle
                    || lock(&s.busy).is_some()
                    || s.idle_done.load(Ordering::SeqCst)
                    || lock(&s.snapshot).is_empty()
                {
                    continue;
                }
                s.idle_done.store(true, Ordering::SeqCst);
                if tx.send(Work::Evict { reason: "idle".into(), done: None }).is_err() {
                    return;
                }
            }
        });
    }
    if config.checkpoint_edits > 0 || config.checkpoint_interval.is_some() {
        let s = shared.clone();
        let _ = std::thread::Builder::new().name("cadcraft-checkpoint".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                if lock(&s.busy).is_none() {
                    s.checkpoint_if_due();
                }
            }
        });
    }
    {
        let s = shared.clone();
        let _ = std::thread::Builder::new().name("cadcraft-progress".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(100));
                if let Some(n) = s.progress_notification() {
                    s.write(&n);
                }
            }
        });
    }

    let (line_tx, line_rx) = mpsc::channel::<Option<Vec<u8>>>();
    let _ = std::thread::Builder::new().name("cadcraft-stdin".into()).spawn(move || {
        let mut input = input;
        loop {
            let mut buf = Vec::new();
            match input.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => {
                    let _ = line_tx.send(None);
                    return;
                }
                Ok(_) => {
                    if line_tx.send(Some(buf)).is_err() {
                        return;
                    }
                }
            }
        }
    });

    let defs = all_definitions();
    let names: Vec<String> = defs.iter().filter_map(|d| d["name"].as_str().map(str::to_string)).collect();
    while let Ok(Some(raw)) = line_rx.recv() {
        let Ok(line) = String::from_utf8(raw) else {
            shared.write(&rpc_error(
                Value::Null,
                -32700,
                &ToolError::new(code::INVALID_REQUEST, "the message is not valid UTF-8", "send UTF-8 JSON, one message per line"),
            ));
            continue;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(m) => m,
            Err(e) => {
                shared.write(&rpc_error(
                    Value::Null,
                    -32700,
                    &ToolError::new(code::INVALID_REQUEST, format!("not JSON: {e}"), "send one JSON-RPC message per line"),
                ));
                continue;
            }
        };
        if msg.is_array() {
            shared.write(&rpc_error(
                Value::Null,
                -32600,
                &ToolError::new(code::INVALID_REQUEST, "batches are not supported", "send one message per line"),
            ));
            continue;
        }
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let id = msg.get("id").cloned();
        match (method.as_str(), id) {
            ("initialize", Some(id)) => {
                let asked = msg.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or(crate::PROTOCOL_VERSION);
                let version = if ["2025-06-18", "2025-03-26", "2024-11-05"].contains(&asked) { asked } else { crate::PROTOCOL_VERSION };
                let rec = lock(&shared.recovered).iter().filter_map(|r| r["path"].as_str().map(str::to_string)).collect::<Vec<_>>();
                let extra = if rec.is_empty() { String::new() } else { format!(" Recovered files from an earlier session: {}.", rec.join(", ")) };
                shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": {
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "cadcraft", "title": "CADCraft", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": format!("{INSTRUCTIONS} {PICTURE_LIMIT} Backend: headless CADCraft engine.{extra}"),
                }}));
            }
            ("ping", Some(id)) => shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": {}})),
            ("tools/list", Some(id)) => shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"tools": defs}})),
            ("resources/list", Some(id)) => shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"resources": []}})),
            ("prompts/list", Some(id)) => shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"prompts": []}})),
            ("tools/call", Some(id)) => {
                let Some(asked) = msg.pointer("/params/name").and_then(Value::as_str).map(str::to_string) else {
                    shared.write(&rpc_error(
                        id,
                        -32602,
                        &ToolError::new(code::INVALID_REQUEST, "tools/call without a tool `name`", "send params: {name, arguments}"),
                    ));
                    continue;
                };
                let args = msg.pointer("/params/arguments").cloned().unwrap_or(json!({}));
                if !args.is_object() {
                    shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": failure(&ToolError::new(code::INVALID_ARGUMENT, "`arguments` must be an object", "send arguments: {…}"))}));
                    continue;
                }
                match contract::normalize_tool_name(&asked, &names) {
                    // (item 64.1: a control tool's arguments are checked as every tool's: one it does not take is refused)
                    Some(name)
                        if CONTROL_TOOLS.contains(&name.as_str())
                            && let Some(Err((reason, next))) = defs
                                .iter()
                                .find(|d| d["name"] == name.as_str())
                                .map(|d| contract::normalize_args(&d["inputSchema"], args.as_object().unwrap_or(&serde_json::Map::new()))) =>
                    {
                        shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": failure(&ToolError::new(code::INVALID_ARGUMENT, format!("{name}: {reason}"), next))}));
                    }
                    Some(name) if CONTROL_TOOLS.contains(&name.as_str()) => {
                        let r = match name.as_str() {
                            "server_status" => tool_value(Ok(Reply::json(shared.status()))),
                            "cancel" => {
                                let mut r = shared.cancel_call(&args);
                                if args.get("queued").is_some_and(|q| q == true) {
                                    r["structuredContent"]["dropped_from_queue"] = json!(0);
                                }
                                r
                            }
                            _ => shared.job_status(&args),
                        };
                        shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": r}));
                    }
                    Some(name) => {
                        let schema = defs.iter().find(|d| d["name"] == name.as_str()).map(|d| d["inputSchema"].clone()).unwrap_or(json!({}));
                        let obj = args.as_object().cloned().unwrap_or_default();
                        let (mut fitted, warnings) = match contract::normalize_args(&schema, &obj) {
                            Ok(fit) => fit,
                            Err((reason, next)) => {
                                shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": failure(&ToolError::new(code::INVALID_ARGUMENT, format!("{name}: {reason}"), next))}));
                                continue;
                            }
                        };
                        for k in contract::GLOBAL_ARGS {
                            if let Some(v) = obj.get(*k) {
                                fitted.insert((*k).to_string(), v.clone());
                            }
                        }
                        // (item 26, rule 1: a wrong input is refused in words before anything runs)
                        if let Err(m) = contract::check_arguments(&name, &schema, &fitted) {
                            let mut e = ToolError::new(code::INVALID_ARGUMENT, m, "send the argument as the tool's schema (tools/list) describes it");
                            if !warnings.is_empty() {
                                e = e.with("warnings", json!(warnings));
                            }
                            shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": failure(&e)}));
                            continue;
                        }
                        let token = msg.pointer("/params/_meta/progressToken").filter(|t| t.is_string() || t.is_number()).cloned();
                        submit(&shared, &work_tx, id, &name, Value::Object(fitted), warnings, token);
                    }
                    None => {
                        let near = contract::closest(&asked, names.iter().map(String::as_str), CLOSEST);
                        let e =
                            ToolError::new(code::NOT_FOUND, format!("unknown tool `{asked}`"), "call tools/list; the closest tools are in `closest`")
                                .with("closest", json!(near));
                        shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": failure(&e)}));
                    }
                }
            }
            ("notifications/cancelled", None) => {
                let asked = msg.pointer("/params/requestId").cloned().unwrap_or(Value::Null);
                let busy = lock(&shared.busy).clone();
                if let Some(b) = busy.filter(|b| !asked.is_null() && b.id == asked)
                    && let Some(j) = lock(&shared.jobs).1.get_mut(&b.job)
                {
                    j.handed_off = true;
                    j.client_cancelled = true;
                }
            }
            (_, None) => {}
            (m, Some(id)) => {
                shared.write(&rpc_error(
                    id,
                    -32601,
                    &ToolError::new(code::NOT_FOUND, format!("method `{m}` not found"), "use initialize, tools/list, tools/call or ping"),
                ));
            }
        }
    }
    // The client hung up: let the running call finish (for a while), then keep unsaved work.
    // AGREED LIMIT (owner, 2026-11-28): 60 s — after the client hangs up, a running call gets this long before the server saves the last state and
    // exits — why: item 26 rule 5 — arbitrary by agreement.
    let deadline = Instant::now() + Duration::from_secs(60);
    while lock(&shared.busy).is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(work_tx);
    if lock(&shared.busy).is_none() {
        let _ = worker.join();
    }
    shared.autosave_all("disconnect");
    Ok(())
}

fn rpc_error(id: Value, c: i64, e: &ToolError) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": c, "message": e.text(), "data": e.to_value()}})
}

fn starts_as_job(shared: &Shared, name: &str, args: &Value) -> bool {
    match args.get("async") {
        Some(Value::Bool(b)) => return *b,
        _ => {}
    }
    let key = match name {
        "open" => "path",
        "inspect" | "render" if args.get("document").is_none() => "path",
        "save" if args.get("document").is_none() => "source",
        _ => return false,
    };
    let Some(p) = args.get(key).and_then(Value::as_str) else { return false };
    shared
        .config
        .settings
        .roots
        .resolve(p, super::files::Access::Read)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .is_some_and(|m| m.len() >= shared.config.open_job_bytes)
}

fn submit(shared: &Arc<Shared>, work_tx: &mpsc::Sender<Work>, id: Value, name: &str, args: Value, warnings: Vec<String>, token: Option<Value>) {
    shared.touch();
    let grace = Instant::now() + shared.config.busy_after;
    while lock(&shared.busy).is_some() && Instant::now() < grace {
        std::thread::sleep(Duration::from_millis(5));
    }
    let job = {
        let mut busy = lock(&shared.busy);
        if let Some(r) = busy.as_ref() {
            let elapsed = r.started.elapsed().as_millis() as u64;
            let e = ToolError::new(
                code::BUSY,
                format!("another call is running ({} for {elapsed} ms, {})", r.tool, job_name(r.job)),
                format!("retry after {} ms; server_status and job_status answer meanwhile", retry_after(elapsed)),
            )
            .with("retry_after_ms", json!(retry_after(elapsed)))
            .with("job_id", json!(job_name(r.job)))
            .with("running", json!(r.tool));
            drop(busy);
            shared.busy_replies.fetch_add(1, Ordering::Relaxed);
            shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": failure(&e)}));
            return;
        }
        let mut jobs = lock(&shared.jobs);
        jobs.0 += 1;
        let n = jobs.0;
        jobs.1.insert(
            n,
            Job {
                tool: name.to_string(),
                state: JobState::Running,
                started: Instant::now(),
                finished: None,
                result: None,
                handed_off: false,
                client_cancelled: false,
                progress: Progress::default(),
            },
        );
        // AGREED LIMIT (owner, 2026-11-28): 200 jobs kept — an older finished one is forgotten, and job_status says so — why: item 26 rule 5 —
        // arbitrary by agreement.
        while jobs.1.len() > 200 {
            let Some(old) = jobs.1.iter().find(|(_, j)| j.state != JobState::Running).map(|(k, _)| *k) else { break };
            jobs.1.remove(&old);
        }
        *busy = Some(Running { tool: name.to_string(), job: n, started: Instant::now(), id: id.clone(), token });
        shared.calls.fetch_add(1, Ordering::Relaxed);
        n
    };
    let as_job = starts_as_job(shared, name, &args);
    let (done_tx, done_rx) = mpsc::channel::<Value>();
    let mut args = args;
    if !warnings.is_empty() {
        args["__warnings"] = json!(warnings);
    }
    let work = if name == "evict" {
        Work::Evict { reason: args.get("reason").and_then(Value::as_str).unwrap_or("evict").to_string(), done: Some(done_tx) }
    } else {
        Work::Call { tool: name.to_string(), args, job, done: done_tx }
    };
    if work_tx.send(work).is_err() {
        *lock(&shared.busy) = None;
        let saved = shared.autosave_all("panic");
        let mut e = ToolError::new(code::INTERNAL, "the drawing worker stopped", "restart the server and open the recovered file");
        if let Some(p) = saved.first() {
            e = e.with("recovered_path", json!(shared.config.settings.roots.show(p)));
        }
        shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": failure(&e)}));
        return;
    }
    if as_job {
        if let Some(j) = lock(&shared.jobs).1.get_mut(&job) {
            j.handed_off = true;
        }
        handoff(shared, id, job, name, "long work runs as a job");
        return;
    }
    let s = shared.clone();
    let tool = name.to_string();
    // AGREED LIMIT (owner, 2026-11-28): an evict waits up to an hour before it answers as a job (saving every drawing can take that long) —
    // why: item 26 rule 5 — arbitrary by agreement.
    let timeout = if name == "evict" { Duration::from_secs(3600) } else { shared.config.job_after };
    let _ = std::thread::Builder::new().name("cadcraft-wait".into()).spawn(move || match done_rx.recv_timeout(timeout) {
        Ok(result) => {
            let mut jobs = lock(&s.jobs);
            let quiet = jobs.1.get(&job).is_some_and(|j| j.client_cancelled);
            if !jobs.1.get(&job).is_some_and(|j| j.handed_off) {
                jobs.1.remove(&job);
            }
            drop(jobs);
            if !quiet {
                let mut reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
                s.announce(&mut reply);
                s.write(&reply);
            }
        }
        Err(_) => {
            let mut jobs = lock(&s.jobs);
            match jobs.1.get(&job).and_then(|j| j.result.clone()) {
                Some(r) => {
                    jobs.1.remove(&job);
                    drop(jobs);
                    let mut reply = json!({"jsonrpc": "2.0", "id": id, "result": r});
                    s.announce(&mut reply);
                    s.write(&reply);
                }
                None => {
                    let quiet = jobs.1.get(&job).is_some_and(|j| j.client_cancelled);
                    if let Some(j) = jobs.1.get_mut(&job) {
                        j.handed_off = true;
                    }
                    drop(jobs);
                    if !quiet {
                        handoff(&s, id, job, &tool, "the call is taking longer than --job-after-ms; it carries on as a job");
                    }
                }
            }
        }
    });
}

fn handoff(shared: &Shared, id: Value, job: u64, name: &str, why: &str) {
    // AGREED LIMIT (owner, 2026-11-28): 1,000 ms — the retry time a hand-off to a job answers — why: item 26 rule 5 — arbitrary by agreement.
    let v = json!({"job_id": job_name(job), "status": "running", "tool": name, "reason": why, "retry_after_ms": 1000,
        "next_step": format!("poll job_status with job_id \"{}\" until status is not \"running\"; the result will be there", job_name(job))});
    shared.write(&json!({"jsonrpc": "2.0", "id": id, "result": tool_value(Ok(Reply::json(v)))}));
}

/// Publish the drawings' state for the stdio side.
fn publish(shared: &Shared, engine: &Engine) {
    let active = engine.docs.active.clone();
    let snap: Vec<DocSnap> = engine
        .docs
        .list
        .iter()
        .filter_map(|d| {
            let st = d.session.state().ok()?;
            Some(DocSnap {
                handle: d.handle.clone(),
                uid: d.uid,
                name: d.name(),
                path: d.source.as_ref().map(|p| shared.config.settings.roots.show(p)),
                dirty: d.dirty(),
                active: active.as_deref() == Some(d.handle.as_str()),
                entities: st.doc.entity_count(),
                format: d.format.clone(),
                drawing: st.doc.clone(),
            })
        })
        .collect();
    *lock(&shared.snapshot) = snap;
    shared.note_call();
}

/// Auto-save the dirty drawings, then close them all; what each was is remembered for the
/// calls that name it.
fn evict(shared: &Shared, engine: &mut Engine, reason: &str) -> Vec<Evicted> {
    publish(shared, engine);
    let snap = lock(&shared.snapshot).clone();
    let mut out = Vec::new();
    for d in &snap {
        let recovered = if d.dirty { shared.autosave(d, if reason == "idle" || reason == "memory" { reason } else { "evict" }) } else { None };
        out.push(Evicted {
            handle: d.handle.clone(),
            name: d.name.clone(),
            reason: reason.to_string(),
            recovered_path: recovered.map(|p| shared.config.settings.roots.show(&p)),
            original_path: d.path.clone(),
        });
    }
    engine.docs.list.clear();
    engine.docs.active = None;
    engine.docs.evicted = out.clone();
    *lock(&shared.evicted) = out.clone();
    publish(shared, engine);
    out
}

fn worker_loop(shared: &Shared, rx: mpsc::Receiver<Work>) {
    let mut engine = Engine::default();
    while let Ok(work) = rx.recv() {
        match work {
            Work::Evict { reason, done } => {
                let list = evict(shared, &mut engine, &reason);
                *lock(&shared.busy) = None;
                if let Some(d) = done {
                    let _ = d.send(tool_value(Ok(Reply::json(json!({"evicted": list.iter().map(Evicted::to_value).collect::<Vec<_>>()})))));
                }
            }
            Work::Call { tool, args, job, done } => {
                shared.cancel.store(false, Ordering::SeqCst);
                *lock(&shared.progress) = Progress { stage: tool.clone(), ..Progress::default() };
                let ctx = Ctx {
                    settings: Arc::new(shared.config.settings.clone()),
                    cancel: shared.cancel.clone(),
                    progress: shared.progress.clone(),
                    caller: args.get("caller").and_then(Value::as_str).map(str::to_string),
                };
                // (continue_from is an integer of 0 or more by the schema check: only reading tools take it — item 26, B36)
                let from = args.get("continue_from").and_then(Value::as_u64).unwrap_or(0);
                let mut a = args.clone();
                if reads(&tool) {
                    a["continue_from"] = json!(from);
                }
                let warnings = a.as_object_mut().and_then(|o| o.remove("__warnings"));
                // (item 76: the calls run one after another on this thread and each takes its own bounds when it ends; what is left
                // here was hit by the background checkpoint's save, and is said with this call rather than lost)
                // (item 29.9, S9) what the call does to the open drawings, from them before and after it
                let marks = engine.marks();
                let active = engine.active_handle();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.call(&tool, &a, &ctx)));
                let r = match r {
                    Ok(r) => r,
                    Err(_) => {
                        // An edit the panic stopped part way is undone first: the live drawing and
                        // the recovered file are the drawing as it was before the call.
                        let undone = engine.undo_interrupted_call();
                        publish(shared, &engine);
                        let saved = shared.autosave_all("panic");
                        let mut e = ToolError::new(
                            code::INTERNAL,
                            format!("{tool} failed inside the engine"),
                            if undone {
                                "nothing of this call was applied: the drawing is as it was before it (also auto-saved as the recovered file) — send it again (fixed), or with other arguments"
                            } else {
                                "the drawing may hold part of this call (it is auto-saved as the recovered file): inspect it before going on, then send what is missing (fixed), or with other arguments"
                            },
                        )
                        .with("rolled_back", json!(undone));
                        if let Some(p) = saved.first() {
                            e = e.with("recovered_path", json!(shared.config.settings.roots.show(p)));
                        }
                        Err(e)
                    }
                };
                // (the marks hold the drawings as they were: let them go before anything else, a release for memory included)
                // (WHIQ item 53, H3) named by the paths in this server's folders, as the rest of the answer
                let docs_touched =
                    super::docs::touched(&marks, &engine.marks(), active.as_deref(), engine.active_handle().as_deref()).map(|mut t| {
                        shared.config.settings.roots.hide_value(&mut t);
                        t
                    });
                drop(marks);
                let r = match (r, docs_touched) {
                    (Ok(mut reply), Some(t)) => {
                        if !reply.value.is_object() {
                            reply.value = json!({"result": reply.value});
                        }
                        reply.value["documents_touched"] = t;
                        Ok(reply)
                    }
                    // a failed call names what it did all the same (a batch with keepGoing past a failure, a read that opened its file)
                    (Err(e), Some(t)) => Err(e.with("documents_touched", t)),
                    (r, None) => r,
                };
                let state = match &r {
                    Ok(_) => JobState::Done,
                    Err(e) if e.code == code::CANCELLED => JobState::Cancelled,
                    Err(_) => JobState::Failed,
                };
                let dir = shared.config.settings.roots.write.clone();
                // the argument warnings go into the answer before the answer rule is applied (item 26: a list added after it could
                // take the answer past the rule)
                let mut w = match warnings {
                    Some(Value::Array(w)) => w,
                    _ => Vec::new(),
                };
                // (item 26 rule 5: the bounds this call hit are said in its answer)
                w.extend(cadcraft_geom::limits::take().into_iter().map(Value::String));
                let r = match r {
                    _ if w.is_empty() => r,
                    Ok(mut reply) => {
                        if !reply.value.is_object() {
                            reply.value = json!({"result": reply.value});
                        }
                        // (the tool's own warnings are kept: the argument warnings and the bounds come after them)
                        match reply.value.get_mut("warnings") {
                            Some(Value::Array(own)) => own.extend(w),
                            _ => reply.value["warnings"] = Value::Array(w),
                        }
                        Ok(reply)
                    }
                    // (item 26 blind review: an error keeps the argument warnings too — "unknown argument `opps` (did you mean `ops`?)" was lost)
                    Err(e) => Err(e.with("warnings", Value::Array(w))),
                };
                let result = answer(r, Some((&tool, reads(&tool), usize::try_from(from).unwrap_or(0), dir.as_deref())));
                publish(shared, &engine);
                {
                    let mut jobs = lock(&shared.jobs);
                    if let Some(j) = jobs.1.get_mut(&job) {
                        j.state = state;
                        j.finished = Some(Instant::now());
                        j.result = Some(result.clone());
                        j.progress = lock(&shared.progress).clone();
                    }
                }
                *lock(&shared.busy) = None;
                let _ = done.send(result);
                // Memory over the budget after a call: release (auto-save, close) while idle.
                if let (Some(limit), Some(now)) = (shared.config.settings.max_memory_bytes, rss())
                    && now > limit
                    && !engine.docs.list.is_empty()
                {
                    evict(shared, &mut engine, "memory");
                }
            }
        }
    }
    publish(shared, &engine);
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_cadcrafts_own_recovered_files_are_found() {
        // WHIQ (item 68): another engine's recovered file in the same folder (the P6 clone's schedule, GridCraft's workbook) is
        // not this server's unsaved work
        let dir = std::env::temp_dir().join(format!("cadcraft-recover-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            "plan.recovered-20261212-101010.dxf",
            "zone2.recovered-20261212-101012.xer",
            "rates.recovered-20261212-101013.xlsx",
            "plan.recovered-20261212-101014.dxf.cctmp",
            "OLD_plan.recovered-20261212-101010.dxf",
        ] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let roots = super::super::files::Roots { read: None, write: Some(dir.clone()), write_as: None };
        let found = super::find_recovered(&roots);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0]["path"].as_str().is_some_and(|p| p.ends_with("plan.recovered-20261212-101010.dxf")), "{found:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
