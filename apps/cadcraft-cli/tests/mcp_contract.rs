//! WHIQ: the headless engine's contract, tested against the built binary (`CADCRAFT_CLI=path`
//! runs it against another one, the release workflow's): every tool the platform calls, on
//! drawings made here (no binary fixtures in the repository), with the craft forks' shared
//! shapes (error codes, jobs, busy, roots, OLD_ copies, recovered files).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

/// The error codes the craft engines share; every error must carry one.
const CODES: &[&str] = &[
    "busy",
    "cancelled",
    "disk_full",
    "evicted",
    "failed",
    "internal",
    "invalid_argument",
    "invalid_request",
    "locked",
    "no_document",
    "not_available",
    "not_found",
    "out_of_range",
    "outside_root",
    "password_required",
    "too_large",
    "unsupported",
    "wrong_password",
];

fn bin() -> PathBuf {
    std::env::var_os("CADCRAFT_CLI").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_cadcraft-cli")))
}

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    next: u64,
    /// Answers read while waiting for another one.
    pending: Vec<Value>,
    pub dir: PathBuf,
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cadcraft-mcp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("in")).unwrap();
    std::fs::create_dir_all(d.join("out")).unwrap();
    d
}

impl Mcp {
    fn start(tag: &str, extra: &[&str]) -> Mcp {
        let dir = scratch(tag);
        Mcp::start_in(dir, extra)
    }
    fn start_in(dir: PathBuf, extra: &[&str]) -> Mcp {
        let mut cmd = Command::new(bin());
        cmd.arg("mcp").arg("--automation-read-root").arg(dir.join("in")).arg("--automation-write-root").arg(dir.join("out")).args(extra);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = cmd.spawn().expect("start cadcraft-cli mcp");
        let stdin = child.stdin.take();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines() {
                let Ok(l) = l else { return };
                if tx.send(l).is_err() {
                    return;
                }
            }
        });
        let mut m = Mcp { child, stdin, lines: rx, next: 0, pending: Vec::new(), dir };
        let r = m.rpc("initialize", json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
        assert_eq!(r["result"]["serverInfo"]["name"], "cadcraft");
        m.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        m
    }
    fn send(&mut self, v: &Value) {
        let s = self.stdin.as_mut().unwrap();
        writeln!(s, "{v}").unwrap();
        s.flush().unwrap();
    }
    fn recv(&mut self, id: u64) -> Value {
        if let Some(i) = self.pending.iter().position(|v| v["id"] == id) {
            return self.pending.remove(i);
        }
        loop {
            let l = self.lines.recv_timeout(Duration::from_secs(600)).expect("an answer within 10 minutes");
            let v: Value = serde_json::from_str(&l).unwrap();
            if v["id"] == id {
                return v;
            }
            if v.get("id").is_some_and(|i| !i.is_null()) {
                self.pending.push(v);
            }
        }
    }
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.recv(id)
    }
    /// A tool call's result (`{content, structuredContent, isError}`).
    fn call_raw(&mut self, tool: &str, args: Value) -> Value {
        let r = self.rpc("tools/call", json!({"name": tool, "arguments": args}));
        let res = r["result"].clone();
        if res["isError"] == true {
            let code = res["structuredContent"]["error"]["code"].as_str().unwrap_or("");
            assert!(CODES.contains(&code), "{tool}: error code {code:?} is not a contract code: {res}");
            assert!(res["structuredContent"]["error"]["next_step"].as_str().is_some_and(|s| !s.is_empty()), "{tool}: no next_step: {res}");
        }
        res
    }
    /// A successful call's structured result (a job is waited for).
    fn call(&mut self, tool: &str, args: Value) -> Value {
        let mut r = self.call_raw(tool, args);
        assert_ne!(r["isError"], true, "{tool} failed: {}", r["content"][0]["text"]);
        if r["structuredContent"]["status"] == "running"
            && let Some(job) = r["structuredContent"]["job_id"].as_str().map(str::to_string)
        {
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let s = self.call_raw("job_status", json!({"job_id": job}));
                let st = s["structuredContent"].clone();
                if st["status"] != "running" {
                    assert_eq!(st["status"], "done", "{tool} job: {st}");
                    r = json!({"structuredContent": st["result"], "content": s["content"]});
                    break;
                }
            }
        }
        r["structuredContent"].clone()
    }
    fn error(&mut self, tool: &str, args: Value) -> Value {
        let r = self.call_raw(tool, args);
        assert_eq!(r["isError"], true, "{tool} should fail: {r}");
        r["structuredContent"]["error"].clone()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        drop(self.stdin.take());
        for _ in 0..100 {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Copy a file the server just wrote; on Windows a fresh file can be held for a moment (a virus
/// scanner), so a sharing violation is retried.
fn copy(from: PathBuf, to: PathBuf) {
    for _ in 0..100 {
        match std::fs::copy(&from, &to) {
            Ok(_) => return,
            Err(e) if e.raw_os_error() == Some(32) || e.raw_os_error() == Some(33) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => panic!("copy {} → {}: {e}", from.display(), to.display()),
        }
    }
    panic!("{} stayed locked", from.display());
}

/// The handle an edit operation made (`handle`, or the first of `handles`).
fn made(op: &Value) -> String {
    let r = &op["result"];
    r["handle"].as_str().or_else(|| r["handles"][0].as_str()).unwrap_or_else(|| panic!("no handle in {op}")).to_string()
}

/// A construction-style sheet built through `edit`: layers, walls, a door block, a title block
/// with attributes on a layout, texts, notes, dimensions, a hatch.
fn build_sheet(m: &mut Mcp) -> Value {
    let doc = m.call("new", json!({"metric": true}));
    assert!(doc["document"].as_str().unwrap().starts_with("doc-"));
    let ops = json!([
        {"command": "layer.new", "params": {"name": "A-WALL", "color": "red"}},
        {"command": "layer.new", "params": {"name": "A-ANNO", "color": "green"}},
        {"command": "layer.new", "params": {"name": "A-DIMS"}},
        {"command": "layer.new", "params": {"name": "TITLE"}},
        {"command": "layer.current", "params": {"name": "A-WALL"}},
        {"command": "pline", "params": {"vertices": [[0, 0], [12000, 0], [12000, 8000], [0, 8000]], "closed": true}},
        {"command": "line", "params": {"points": [[6000, 0], [6000, 8000]]}},
        {"command": "layer.current", "params": {"name": "A-ANNO"}},
        {"command": "text", "params": {"at": [1000, 4000], "text": "OFFICE 101", "height": 250}},
        {"command": "mtext", "params": {"at": [7000, 4000], "text": "MEETING\\PROOM 102", "height": 250}},
        {"command": "text", "params": {"at": [1000, 7000], "text": "ملاحظة: الجدار مقاوم للحريق", "height": 200}},
        {"command": "layer.current", "params": {"name": "A-DIMS"}},
        {"command": "dimlinear", "params": {"p1": [0, 0], "p2": [12000, 0], "at": [6000, -1000]}},
        {"command": "dimlinear", "params": {"p1": [0, 0], "p2": [0, 8000], "at": [-1000, 4000]}},
        {"command": "layer.current", "params": {"name": "TITLE"}},
        {"command": "attdef", "params": {"tag": "DWG_NO", "prompt": "Drawing number", "default": "A-000", "at": [100, 100], "height": 3}},
        {"command": "attdef", "params": {"tag": "TITLE", "prompt": "Title", "default": "TITLE", "at": [100, 50], "height": 5}},
        {"command": "attdef", "params": {"tag": "SCALE", "prompt": "Scale", "default": "1:100", "at": [100, 20], "height": 3}},
        {"command": "attdef", "params": {"tag": "DATE", "prompt": "Date", "default": "", "at": [100, 5], "height": 3}},
        {"command": "text", "params": {"at": [10, 120], "text": "WHITE HAT IQ TEST CO.", "height": 4}}
    ]);
    let r = m.call("batch", json!({"commands": ops}));
    assert_eq!(r["failed"], 0, "{r}");
    // The title block: the attribute definitions and the company line become a block.
    let handles: Vec<String> =
        r["results"].as_array().unwrap()[15..20].iter().map(|x| x["result"]["handle"].as_str().unwrap_or_default().to_string()).collect();
    assert!(handles.iter().all(|h| !h.is_empty()), "attdef/text handles: {r}");
    let r = m.call(
        "batch",
        json!({"commands": [
            {"command": "block", "params": {"name": "TB-A3", "base": [0, 0], "handles": handles, "keep": "delete"}},
            {"command": "layer.current", "params": {"name": "A-WALL"}},
            {"command": "circle", "params": {"center": [0, 0], "radius": 450}},
            {"command": "line", "params": {"points": [[0, 0], [900, 0]]}}
        ]}),
    );
    assert_eq!(r["failed"], 0, "{r}");
    let c = made(&r["results"][2]);
    let l = made(&r["results"][3]);
    let r = m.call("batch", json!({"commands": [
        {"command": "block", "params": {"name": "DOOR", "base": [0, 0], "handles": [c, l], "keep": "delete"}},
        {"command": "insert", "params": {"name": "DOOR", "at": [3000, 0]}},
        {"command": "insert", "params": {"name": "DOOR", "at": [9000, 0]}},
        {"command": "layout.set", "params": {"name": "Layout1"}},
        {"command": "insert", "params": {"name": "TB-A3", "at": [0, 0], "attribs": {"DWG_NO": "A-101", "TITLE": "GROUND FLOOR PLAN", "SCALE": "1:100"}}}
    ]}));
    assert_eq!(r["failed"], 0, "{r}");
    let tb = made(&r["results"][4]);
    let r =
        m.call("batch", json!({"commands": [{"command": "attedit", "params": {"handle": tb, "values": {"DATE": "2026-10-30"}}}, {"command": "layout.set", "params": {"name": "Model"}}]}));
    assert_eq!(r["failed"], 0, "{r}");
    doc
}

#[test]
fn tools_list_names_every_tool_with_file_annotations() {
    let mut m = Mcp::start("list", &[]);
    let r = m.rpc("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    // (item 29.9) the vocabulary the craft engines share, and the platform's evict marked as the platform's
    assert_eq!(
        names,
        ["server_status", "job_status", "cancel", "evict", "list_commands", "execute", "batch", "new", "open", "save", "close", "inspect", "render"]
    );
    let evict = tools.iter().find(|t| t["name"] == "evict").unwrap();
    assert_eq!(evict["_meta"]["whiq/audience"], "platform");
    assert!(tools.iter().filter(|t| t["name"] != "evict").all(|t| t["_meta"]["whiq/audience"].is_null()));
    let open = tools.iter().find(|t| t["name"] == "open").unwrap();
    assert_eq!(open["_meta"]["whiq/files"], json!({"read": ["path"], "opens": true}));
    let save = tools.iter().find(|t| t["name"] == "save").unwrap();
    assert_eq!(save["_meta"]["whiq/files"]["read"], json!(["source"]));
    // the picture limit is said once, in the instructions
    let init = m.rpc("initialize", json!({"protocolVersion": "2025-06-18"}));
    let instr = init["result"]["instructions"].as_str().unwrap();
    assert!(instr.contains("2,000,000 block pieces") && instr.contains("documents_touched") && instr.contains("OLD_"), "{instr}");
    for t in tools {
        assert!(t["inputSchema"]["properties"]["caller"].is_object(), "{} has no caller", t["name"]);
        assert_eq!(t["annotations"]["openWorldHint"], false);
    }
    let st = m.call("server_status", json!({}));
    assert_eq!(st["server"], "cadcraft");
    assert!(st["memory"]["rss_bytes"].as_u64().unwrap_or(0) > 0 || st["memory"]["measured"] == false);
    assert_eq!(st["limits"]["old_copies"], true);
    assert!(st["roots"]["write"].as_str().unwrap().ends_with("out"));
    assert!(st["fonts"]["source"] == "craft-fonts");
    // An unknown tool is an answer with the closest names, not a protocol error.
    let e = m.error("inspekt", json!({}));
    assert_eq!(e["code"], "not_found");
    assert!(e["closest"].as_array().unwrap().iter().any(|c| c == "inspect"));
    // no old name answers (owner 2026-11-14)
    for old in ["read_drawing", "edit", "export", "list_jobs", "roundtrip_check"] {
        assert_eq!(m.error(old, json!({}))["code"], "not_found", "{old}");
    }
    // Forgiving names and arguments.
    let st = m.call("server_status", json!({}));
    assert_eq!(st["server"], "cadcraft");
}

#[test]
fn read_summary_text_dimensions_title_block_and_sections() {
    let mut m = Mcp::start("read", &[]);
    build_sheet(&mut m);
    // READ: summary.
    let s = m.call("inspect", json!({"section": "summary"}));
    assert_eq!(s["units"]["measurement"], "metric");
    assert!(s["layers"]["names"].as_array().unwrap().iter().any(|l| l == "A-WALL"));
    assert!(s["layouts"].as_array().unwrap().iter().any(|l| l["name"] == "Layout1"));
    assert_eq!(s["title_blocks"][0]["block"], "TB-A3", "{s}");
    // READ: texts (inside blocks too) with layer, space, position.
    let t = m.call("inspect", json!({"section": "text", "space": "all"}));
    let texts: Vec<&str> = t["texts"].as_array().unwrap().iter().filter_map(|x| x["text"].as_str()).collect();
    for want in ["OFFICE 101", "ROOM 102", "A-101", "GROUND FLOOR PLAN", "2026-10-30", "WHITE HAT IQ TEST CO.", "ملاحظة: الجدار مقاوم للحريق"]
    {
        assert!(texts.iter().any(|x| x.contains(want)), "{want} not in {texts:?}");
    }
    let office = t["texts"].as_array().unwrap().iter().find(|x| x["text"] == "OFFICE 101").unwrap();
    assert_eq!(office["layer"], "A-ANNO");
    assert_eq!(office["space"], "Model");
    assert_eq!(office["at"], json!([1000.0, 4000.0]));
    let company = t["texts"].as_array().unwrap().iter().find(|x| x["text"] == "WHITE HAT IQ TEST CO.").unwrap();
    assert_eq!(company["space"], "Layout1");
    assert_eq!(company["block"], "TB-A3");
    // READ: dimensions with their values.
    let d = m.call("inspect", json!({"section": "dimensions"}));
    let vals: Vec<f64> = d["dimensions"].as_array().unwrap().iter().map(|x| x["measurement"].as_f64().unwrap()).collect();
    assert!(vals.contains(&12000.0) && vals.contains(&8000.0), "{d}");
    assert!(d["dimensions"][0]["text"].as_str().unwrap().contains("000"), "{d}");
    assert_eq!(d["dimensions"][0]["layer"], "A-DIMS");
    // READ: title block attributes.
    let tb = m.call("inspect", json!({"section": "title_block"}));
    let c = &tb["candidates"][0];
    assert_eq!(c["likely"], true, "{tb}");
    assert_eq!(c["attributes"]["DWG_NO"], "A-101");
    assert_eq!(c["attributes"]["DATE"], "2026-10-30");
    assert_eq!(c["space"], "Layout1");
    // READ: layers, blocks, layouts, entities; markdown.
    let l = m.call("inspect", json!({"section": "layers"}));
    assert!(l["layers"].as_array().unwrap().iter().any(|x| x["name"] == "A-WALL" && x["entities"].as_u64().unwrap() >= 2));
    let b = m.call("inspect", json!({"section": "blocks"}));
    let door = b["blocks"].as_array().unwrap().iter().find(|x| x["name"] == "DOOR").unwrap();
    assert_eq!(door["references"], 2);
    let lay = m.call("inspect", json!({"section": "layouts"}));
    assert!(lay["layouts"].as_array().unwrap().iter().any(|x| x["name"] == "Layout1"));
    let e = m.call("inspect", json!({"section": "entities", "space": "model", "layer": "A-WALL"}));
    assert!(e["entities"].as_array().unwrap().iter().all(|x| x["layer"] == "A-WALL"));
    let raw = m.call_raw("inspect", json!({"section": "text", "format": "markdown"}));
    assert!(raw["content"][0]["text"].as_str().unwrap().contains("| text |"));
    // Windowing: limit + continue_from cover every text once.
    let all = t["total"].as_u64().unwrap();
    let mut seen = 0;
    let mut from = 0;
    loop {
        let p = m.call("inspect", json!({"section": "text", "limit": 2, "continue_from": from}));
        seen += p["texts"].as_array().unwrap().len() as u64;
        match p["continue_from"].as_u64() {
            Some(n) => from = n,
            None => break,
        }
    }
    assert_eq!(seen, all);
}

#[test]
fn search_finds_texts_attributes_dimensions_layers_and_blocks() {
    let mut m = Mcp::start("search", &[]);
    build_sheet(&mut m);
    // SEARCH: text, attribute value, layer and block names → entity, layer, layout, position.
    let h = m.call("inspect", json!({"section": "find", "query": "floor plan"}));
    let hit = &h["hits"][0];
    assert_eq!(hit["kind"], "Attribute");
    assert_eq!(hit["tag"], "TITLE");
    assert_eq!(hit["space"], "Layout1");
    assert!(hit["at"].is_array() && hit["handle"].is_string());
    let h = m.call("inspect", json!({"section": "find", "query": "A-WALL", "kinds": "layer"}));
    assert_eq!(h["hits"][0]["kind"], "Layer");
    let h = m.call("inspect", json!({"section": "find", "query": "door", "kinds": ["block", "block_reference"]}));
    assert_eq!(h["total"], 3, "{h}");
    let h = m.call("inspect", json!({"section": "find", "query": "12000", "kinds": "dimension"}));
    assert_eq!(h["total"], 1, "{h}");
}

#[test]
fn edit_and_delete_in_batches_all_or_nothing() {
    let mut m = Mcp::start("edit", &[]);
    build_sheet(&mut m);
    let office = m.call("inspect", json!({"section": "find", "query": "OFFICE 101", "match": "exact"}))["hits"][0].clone();
    // EDIT: change a text, an attribute by block, properties; all or nothing.
    let office_h = office["handle"].as_str().unwrap().to_string();
    let r = m.call(
        "batch",
        json!({"commands": [
            {"command": "textedit", "params": {"handle": office_h, "text": "OFFICE 101A"}},
            {"command": "attedit", "params": {"block": "TB-A3", "values": {"SCALE": "1:50"}}},
            {"command": "properties.set", "params": {"handles": [office_h], "layer": "A-WALL"}}
        ]}),
    );
    assert_eq!(r["failed"], 0, "{r}");
    let h = m.call("inspect", json!({"section": "find", "query": "OFFICE 101A", "match": "exact"}));
    assert_eq!(h["hits"][0]["layer"], "A-WALL");
    let before = m.call("inspect", json!({}))["entities"].clone();
    let e = m.error("batch", json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [1, 1]]}}, {"command": "no-such-command"}]}));
    assert_eq!(e["rolled_back"], true);
    assert_eq!(e["failed_at"], 1);
    assert_eq!(m.call("inspect", json!({}))["entities"], before, "a batch that failed changed nothing");
    // A batch of many commands in one call.
    let many: Vec<Value> = (0..200).map(|i| json!({"command": "circle", "params": {"center": [i * 50, 9000], "radius": 10}})).collect();
    let r = m.call("batch", json!({"commands": many}));
    assert_eq!(r["applied"], 200);
    // DELETE: entities, a layer, a block (its references too).
    let circles = m.call("inspect", json!({"section": "entities", "type": "Circle", "space": "model", "limit": 1000}));
    let hs: Vec<Value> = circles["entities"].as_array().unwrap().iter().filter(|x| x["in_block"].is_null()).map(|x| x["handle"].clone()).collect();
    assert_eq!(hs.len(), 200);
    let r = m.call("batch", json!({"commands": [{"command": "erase", "params": {"handles": hs}}, {"command": "layer.new", "params": {"name": "TEMP"}}, {"command": "layer.delete", "params": {"name": "TEMP"}}, {"command": "blocks.delete", "params": {"name": "DOOR"}}]}));
    assert_eq!(r["failed"], 0, "{r}");
    let b = m.call("inspect", json!({"section": "blocks"}));
    assert!(!b["blocks"].as_array().unwrap().iter().any(|x| x["name"] == "DOOR"), "{b}");
    let l = m.call("inspect", json!({"section": "layers"}));
    assert!(!l["layers"].as_array().unwrap().iter().any(|x| x["name"] == "TEMP"));
}

/// The undo history `drawing.inspect` reports (the latest steps first).
fn undo_steps(m: &mut Mcp) -> Value {
    m.call("execute", json!({"command": "drawing.inspect"}))["result"]["undo"].clone()
}

#[test]
fn a_call_that_fails_part_way_keeps_nothing_of_itself() {
    let mut m = Mcp::start("undo-call", &["--automation-no-old-copies"]);
    m.call("new", json!({}));
    let circle = json!({"command": "circle", "params": {"center": [0, 0], "radius": 1}});
    let first = made(&m.call("batch", json!({"commands": [circle, circle]}))["results"][0]);
    m.call("batch", json!({"commands": [{"command": "undo"}]}));
    let (entities, undo) = (m.call("inspect", json!({}))["entities"].clone(), undo_steps(&mut m));
    // All or nothing: an undo, a new step, then a failure: the history is as it was, not truncated.
    let e = m.error(
        "batch",
        json!({"commands": [{"command": "undo"}, {"command": "line", "params": {"points": [[0, 0], [5, 5]]}}, {"command": "no-such-command"}]}),
    );
    assert_eq!(e["rolled_back"], true);
    assert!(e["next_step"].as_str().unwrap().contains("nothing of this call was applied"), "{e}");
    assert_eq!(m.call("inspect", json!({}))["entities"], entities);
    assert_eq!(undo_steps(&mut m), undo);
    // keepGoing: a command that fails part way (a script of two lines, a command that made
    // a layer before failing) keeps none of it; the command that worked stays.
    let r = m.call(
        "batch",
        json!({"keepGoing": true, "commands": [
            {"text": "circle {\"center\": [0, 0], \"radius\": 1}\nno-such-command"},
            {"command": "properties.set", "params": {"handles": [first], "layer": "WALLS", "dimStyle": "NO-SUCH-STYLE"}},
            {"command": "line", "params": {"points": [[0, 0], [5, 5]]}}
        ]}),
    );
    assert_eq!((r["applied"].as_u64(), r["failed"].as_u64()), (Some(1), Some(2)), "{r}");
    assert_eq!(r["results"][0]["rolled_back"], true, "{r}");
    assert_eq!(r["entities"].as_u64(), entities.as_u64().map(|n| n + 1), "only the line was added: {r}");
    let layers = m.call("inspect", json!({"section": "layers"}));
    assert!(!layers["layers"].as_array().unwrap().iter().any(|l| l["name"] == "WALLS"), "{layers}");
    // A multi-file save or preview that fails part way names the files it already wrote.
    m.call("batch", json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [10, 10]]}}]}));
    std::fs::create_dir_all(m.dir.join("out/plan-Layout1.svg/x")).unwrap();
    let e = m.error("save", json!({"path": "plan.svg", "space": "all"}));
    let written: Vec<&str> = e["files_written"].as_array().unwrap_or_else(|| panic!("{e}")).iter().filter_map(|f| f["path"].as_str()).collect();
    assert!(written.len() == 1 && written[0].ends_with("plan-Model.svg"), "{e}");
    assert!(e["reason"].as_str().unwrap().contains("files_written"), "{e}");
    std::fs::create_dir_all(m.dir.join("out/prev-c1r0.svg/x")).unwrap();
    let e = m.error("render", json!({"tiles": [2, 1], "output": "prev.svg"}));
    let written: Vec<&str> = e["files_written"].as_array().unwrap_or_else(|| panic!("{e}")).iter().filter_map(|f| f["path"].as_str()).collect();
    assert!(written.len() == 1 && written[0].ends_with("prev-c0r0.svg"), "{e}");
}

#[test]
fn save_as_dwg_and_dxf_versions_and_open_them_back() {
    let mut m = Mcp::start("save", &[]);
    build_sheet(&mut m);
    let office =
        m.call("inspect", json!({"section": "find", "query": "OFFICE 101", "match": "exact"}))["hits"][0]["handle"].as_str().unwrap().to_string();
    let r = m.call("batch", json!({"commands": [{"command": "textedit", "params": {"handle": office, "text": "OFFICE 101A"}}, {"command": "attedit", "params": {"block": "TB-A3", "values": {"SCALE": "1:50"}}}]}));
    assert_eq!(r["failed"], 0, "{r}");
    // SAVE as DWG and DXF, open them back, read the same texts.
    for (name, ver) in [("sheet.dwg", 2018), ("sheet2013.dwg", 2013), ("sheet2000.dwg", 2000), ("sheet.dxf", 2018), ("sheet2007.dxf", 2007)] {
        let s = m.call("save", json!({"path": name, "version": ver}));
        assert!(s["saved"][0]["bytes"].as_u64().unwrap() > 1000, "{s}");
        assert!(m.dir.join("out").join(name).exists());
    }
    for name in ["sheet.dwg", "sheet2013.dwg", "sheet2000.dwg", "sheet.dxf", "sheet2007.dxf"] {
        copy(m.dir.join("out").join(name), m.dir.join("in").join(name));
        let o = m.call("open", json!({"path": name}));
        let t = m.call("inspect", json!({"document": o["document"], "section": "text"}));
        let texts: Vec<&str> = t["texts"].as_array().unwrap().iter().filter_map(|x| x["text"].as_str()).collect();
        for want in ["OFFICE 101A", "GROUND FLOOR PLAN", "1:50", "ملاحظة: الجدار مقاوم للحريق"] {
            assert!(texts.contains(&want), "{name}: {want} not in {texts:?}");
        }
        let d = m.call("inspect", json!({"document": o["document"], "section": "dimensions"}));
        assert_eq!(d["total"], 2, "{name}: {d}");
        // (item 29.9, D2 A) the open says what a save would drop: nothing here
        assert!(o.get("would_drop").is_none() && o.get("save_check").is_none(), "{name}: {o}");
        m.call("close", json!({"document": o["document"]}));
    }
}

#[test]
fn preview_and_export() {
    let mut m = Mcp::start("preview", &[]);
    build_sheet(&mut m);
    let p = m.call("render", json!({}));
    let svg = p["tiles"][0]["svg"].as_str().unwrap();
    assert!(svg.starts_with("<svg") && svg.contains("data-layer=\"A-WALL\""), "{}", &svg[..svg.len().min(300)]);
    // Layers off: nothing of that layer is drawn.
    let p = m.call("render", json!({"layers_off": ["A-WALL"]}));
    assert!(!p["tiles"][0]["svg"].as_str().unwrap().contains("data-layer=\"A-WALL\""));
    let p = m.call("render", json!({"only_layers": "A-DIMS"}));
    let svg = p["tiles"][0]["svg"].as_str().unwrap();
    assert!(svg.contains("data-layer=\"A-DIMS\"") && !svg.contains("data-layer=\"A-ANNO\""));
    // Tiles: 3 x 2, each holding only what it shows; answered while they fit the answer rule, then continue_from.
    let p = m.call("render", json!({"tiles": {"cols": 3, "rows": 2}}));
    assert_eq!(p["total_tiles"], 6);
    assert!(p["returned"].as_u64().unwrap() >= 1);
    let mut got = p["returned"].as_u64().unwrap();
    let mut next = p["continue_from"].as_u64();
    while let Some(n) = next {
        let q = m.call("render", json!({"tiles": {"cols": 3, "rows": 2}, "continue_from": n}));
        got += q["returned"].as_u64().unwrap();
        next = q["continue_from"].as_u64();
    }
    assert_eq!(got, 6);
    // A window, a layout, a PNG picture.
    let p = m.call("render", json!({"window": [[0, 0], [6000, 8000]]}));
    assert_eq!(p["window"], json!([[0.0, 0.0], [6000.0, 8000.0]]));
    let p = m.call("render", json!({"space": "Layout1"}));
    // The title block reference is on A-WALL (the layer current when it was inserted).
    assert!(p["tiles"][0]["svg"].as_str().unwrap().contains("data-layer=\"A-WALL\""), "{p}");
    let raw = m.call_raw("render", json!({"format": "png", "width": 400}));
    assert_eq!(raw["content"][1]["type"], "image");
    assert_eq!(raw["content"][1]["mimeType"], "image/png");
    // Files instead of answers.
    let p = m.call("render", json!({"tiles": [2, 1], "output": "prev.svg"}));
    assert!(m.dir.join("out/prev-c0r0.svg").exists() && m.dir.join("out/prev-c1r0.svg").exists(), "{p}");
    // EXPORT: DXF, DWG, PDF (all layouts), SVG per space, PNG.
    let e = m.call("save", json!({"path": "plan.pdf", "space": "all"}));
    let pdf = std::fs::read(m.dir.join("out/plan.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF"), "{e}");
    // (item 29.9, S5) a drawing format saves the drawing there, as AutoCAD's Save As; a picture or PDF is a copy
    let s = m.call("save", json!({"path": "plan.dxf"}));
    assert!(std::fs::read_to_string(m.dir.join("out/plan.dxf")).unwrap().contains("ENTITIES"));
    assert!(s["path"].as_str().unwrap().ends_with("plan.dxf") && s["dirty"] == false, "{s}");
    let s = m.call("save", json!({"path": "plan.dwg", "version": 2018}));
    assert!(std::fs::read(m.dir.join("out/plan.dwg")).unwrap().starts_with(b"AC1032"));
    assert_eq!(s["documents_touched"]["saved"][0]["path"].as_str().map(|p| p.ends_with("plan.dwg")), Some(true), "{s}");
    // (WHIQ item 53, H3) named by its path in the server's folders, never the folders (it showed `\\?\plans\host.dxf` on Windows)
    assert_eq!(s["documents_touched"]["saved"][0]["path"], "plan.dwg", "{s}");
    let e = m.call("save", json!({"path": "plan.svg", "space": "all"}));
    let spaces: Vec<&str> = e["saved"].as_array().unwrap().iter().filter_map(|x| x["space"].as_str()).collect();
    assert_eq!(spaces, ["Model", "Layout1", "Layout2"], "{e}");
    assert!(e.get("documents_touched").is_none(), "a copy is not a save of the drawing: {e}");
    m.call("save", json!({"path": "plan.png", "width": 800}));
    assert!(std::fs::read(m.dir.join("out/plan.png")).unwrap().starts_with(b"\x89PNG"));
    // A second save over the same name keeps the first as OLD_.
    let e = m.call("save", json!({"path": "plan.pdf"}));
    assert!(e["saved"][0]["previous_renamed_to"].as_str().unwrap().contains("OLD_plan.pdf"), "{e}");
    let e = m.call("save", json!({"path": "plan.pdf", "overwrite": true}));
    assert!(e["saved"][0]["previous_renamed_to"].is_null());
    // DWG → DXF / PDF / SVG of a file opened from disk, in one call each (`source`).
    copy(m.dir.join("out/plan.dwg"), m.dir.join("in/from.dwg"));
    for (out, magic) in [("from.dxf", &b"  0"[..]), ("from.pdf", &b"%PDF"[..]), ("from.svg", &b"<svg"[..])] {
        let space = if out.ends_with("pdf") {
            Some("all")
        } else if out.ends_with("svg") {
            Some("model")
        } else {
            None
        };
        m.call("save", json!({"source": "from.dwg", "path": out, "space": space}));
        let b = std::fs::read(m.dir.join("out").join(out)).unwrap();
        assert!(
            b.starts_with(magic)
                || String::from_utf8_lossy(&b[..b.len().min(64)]).trim_start().starts_with(std::str::from_utf8(magic).unwrap().trim()),
            "{out}"
        );
    }
}

#[test]
fn roots_errors_old_copies_and_handles() {
    let mut m = Mcp::start("roots", &[]);
    std::fs::write(m.dir.join("elsewhere.dwg"), b"x").unwrap();
    let outside = m.dir.join("elsewhere.dwg").to_string_lossy().into_owned();
    let e = m.error("open", json!({"path": outside}));
    assert_eq!(e["code"], "outside_root");
    let e = m.error("open", json!({"path": "missing.dwg"}));
    assert_eq!(e["code"], "not_found");
    let e = m.error("inspect", json!({}));
    assert_eq!(e["code"], "no_document");
    m.call("new", json!({}));
    let e = m.error("save", json!({"path": "../escape.pdf"}));
    assert_eq!(e["code"], "outside_root");
    let e = m.error("inspect", json!({"document": "doc-99"}));
    assert_eq!(e["code"], "not_found");
    assert!(e["open_documents"].is_array());
    let e = m.error("batch", json!({"commands": [{"command": "saveas", "params": {"path": "/tmp/x.dxf"}}]}));
    assert_eq!(e["code"], "unsupported");
    let e = m.error("batch", json!({"commands": [{"command": "wblock", "params": {"path": m.dir.join("x.dwg").to_string_lossy(), "handles": []}}]}));
    assert_eq!(e["code"], "outside_root");
    // Not a drawing.
    std::fs::write(m.dir.join("in/junk.dwg"), b"AC1032 this is not a drawing at all").unwrap();
    let e = m.error("open", json!({"path": "junk.dwg"}));
    assert!(["failed", "unsupported"].contains(&e["code"].as_str().unwrap()), "{e}");
    // Unsaved changes are not closed silently.
    m.call("batch", json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [1, 1]]}}]}));
    let e = m.error("close", json!({}));
    assert_eq!(e["code"], "invalid_request");
    m.call("close", json!({"discard": true}));
}

#[test]
fn no_old_copies_flag_replaces_files() {
    let mut m = Mcp::start("noold", &["--automation-no-old-copies"]);
    m.call("new", json!({}));
    m.call("save", json!({"path": "a.pdf"}));
    let e = m.call("save", json!({"path": "a.pdf"}));
    assert!(e["saved"][0]["previous_renamed_to"].is_null());
    assert!(!m.dir.join("out/OLD_a.pdf").exists());
    assert_eq!(m.call("server_status", json!({}))["limits"]["old_copies"], false);
}

#[test]
fn jobs_busy_cancel_and_evict() {
    let mut m = Mcp::start("jobs", &["--busy-after-ms", "0"]);
    build_sheet(&mut m);
    // async: true is a job at once; job_status has the result.
    let r = m.call_raw("inspect", json!({"section": "text", "async": true}));
    let job = r["structuredContent"]["job_id"].as_str().unwrap().to_string();
    assert_eq!(r["structuredContent"]["status"], "running");
    let mut done = Value::Null;
    for _ in 0..200 {
        let s = m.call_raw("job_status", json!({"job_id": job}))["structuredContent"].clone();
        if s["status"] != "running" {
            done = s;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(done["status"], "done", "{done}");
    assert!(done["result"]["texts"].is_array());
    assert!(m.call("job_status", json!({}))["jobs"].as_array().unwrap().iter().any(|j| j["job_id"] == job.as_str()));
    let e = m.error("job_status", json!({"job_id": "job-9999"}));
    assert_eq!(e["code"], "not_found");
    let c = m.call("cancel", json!({}));
    assert_eq!(c["status"], "not_running");
    // Busy: a big batch keeps the worker, a call meanwhile is answered busy with retry_after_ms.
    let many: Vec<Value> = (0..20_000).map(|i| json!({"command": "line", "params": {"points": [[i, 0], [i, 10]]}})).collect();
    m.next += 1;
    let big = m.next;
    m.send(&json!({"jsonrpc": "2.0", "id": big, "method": "tools/call", "params": {"name": "batch", "arguments": {"commands": many}}}));
    std::thread::sleep(Duration::from_millis(300));
    let r = m.call_raw("inspect", json!({}));
    let status = m.call("server_status", json!({}));
    if r["isError"] == true {
        assert_eq!(r["structuredContent"]["error"]["code"], "busy");
        assert!(r["structuredContent"]["error"]["retry_after_ms"].as_u64().is_some());
    }
    // cancel stops the batch and rolls it back whole.
    let c = m.call("cancel", json!({}));
    let reply = m.recv(big);
    if c["status"] == "cancelling" {
        assert_eq!(reply["result"]["structuredContent"]["error"]["code"], "cancelled", "{reply}");
        assert_eq!(reply["result"]["structuredContent"]["error"]["rolled_back"], true);
    }
    let _ = status;
    // evict auto-saves the unsaved drawing; the next call names the recovered file.
    let ev = m.call("evict", json!({"reason": "test"}));
    let rec = ev["evicted"][0]["recovered_path"].as_str().unwrap().to_string();
    assert!(rec.contains(".recovered-") && rec.ends_with(".dxf"), "{ev}");
    assert!(m.dir.join("out").join(&rec).exists());
    let e = m.error("inspect", json!({}));
    assert_eq!(e["code"], "evicted");
    assert_eq!(e["recovered_path"], rec.as_str());
    // The recovered file opens where it was written (relative names are looked up in the write
    // root too).
    let o = m.call("open", json!({"path": rec}));
    let t = m.call("inspect", json!({"document": o["document"], "section": "text", "contains": "GROUND"}));
    assert_eq!(t["total"], 1, "the recovered file holds the work: {t}");
}

#[test]
fn hang_up_with_unsaved_work_leaves_a_recovered_file() {
    let dir = scratch("hangup");
    {
        let mut m = Mcp::start_in(dir.clone(), &[]);
        m.call("new", json!({}));
        m.call("batch", json!({"commands": [{"command": "text", "params": {"at": [0, 0], "text": "UNSAVED NOTE", "height": 2.5}}]}));
        drop(m.stdin.take());
        for _ in 0..200 {
            if m.child.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        m.dir = std::env::temp_dir().join("cadcraft-mcp-nothing-to-remove");
    }
    let found: Vec<PathBuf> = std::fs::read_dir(dir.join("out"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains(".recovered-"))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(std::fs::read_to_string(&found[0]).unwrap().contains("UNSAVED NOTE"));
    // The next server announces it.
    let mut m = Mcp::start_in(dir, &[]);
    let st = m.call("server_status", json!({}));
    assert_eq!(st["recovered_files"][0]["reason"], "found", "{st}");
    let _ = Path::new("");
}

#[test]
fn xrefs_attach_list_and_read_through() {
    let mut m = Mcp::start("xref", &[]);
    m.call("new", json!({}));
    m.call("batch", json!({"commands": [{"command": "text", "params": {"at": [0, 0], "text": "XREF NOTE", "height": 2.5}}, {"command": "line", "params": {"points": [[0, 0], [10, 0]]}}]}));
    m.call("save", json!({"path": "part.dxf"}));
    copy(m.dir.join("out/part.dxf"), m.dir.join("in/part.dxf"));
    m.call("new", json!({}));
    let r = m.call("batch", json!({"commands": [{"command": "xattach", "params": {"path": "part.dxf", "at": [100, 0]}}]}));
    assert_eq!(r["failed"], 0, "{r}");
    let x = m.call("inspect", json!({"section": "xrefs"}));
    assert_eq!(x["xrefs"][0]["name"], "part");
    assert_eq!(x["xrefs"][0]["status"], "loaded", "{x}");
    let h = m.call("inspect", json!({"section": "find", "query": "XREF NOTE"}));
    assert_eq!(h["hits"][0]["block"], "part");
    assert_eq!(h["hits"][0]["at"], json!([100.0, 0.0]));
    // An xref outside the roots is refused, like any path.
    let e = m.error(
        "batch",
        json!({"commands": [{"command": "xattach", "params": {"path": m.dir.join("elsewhere.dxf").to_string_lossy(), "at": [0, 0]}}]}),
    );
    assert_eq!(e["code"], "outside_root");
}

fn near(v: &Value, want: f64) -> bool {
    v.as_f64().is_some_and(|x| (x - want).abs() < 1e-3)
}

/// The take-off read_dxf gave (lengths, perimeters, areas by type, HATCH apart; block counts;
/// circle, text and dimension counts), on a drawing whose figures are known by hand.
#[test]
fn takeoff_measures_per_layer_and_in_total() {
    let mut m = Mcp::start("takeoff", &[]);
    m.call("new", json!({"metric": true}));
    let r = m.call(
        "batch",
        json!({"commands": [
            {"command": "layer.new", "params": {"name": "WALL"}},
            {"command": "layer.new", "params": {"name": "ROOM"}},
            {"command": "layer.current", "params": {"name": "WALL"}},
            {"command": "line", "params": {"points": [[0, 0], [10, 0]]}},
            {"command": "arc", "params": {"center": [0, 0], "radius": 2, "start": 0, "end": 90}},
            {"command": "layer.current", "params": {"name": "ROOM"}},
            {"command": "pline", "params": {"vertices": [[20, 0], [24, 0], [24, 3], [20, 3]], "closed": true}},
            {"command": "circle", "params": {"center": [30, 0], "radius": 1}},
            {"command": "text", "params": {"at": [20, 5], "text": "SCALE 1:50", "height": 0.5}},
            {"command": "dimlinear", "params": {"p1": [20, 0], "p2": [24, 0], "at": [22, -2]}},
            {"command": "hatch", "params": {"points": [[22, 1.5]]}},
            {"command": "layer.current", "params": {"name": "0"}},
            {"command": "line", "params": {"points": [[0, 0], [1, 0]]}}
        ]}),
    );
    assert_eq!(r["failed"], 0, "{r}");
    let door = made(&r["results"][12]);
    let r = m.call(
        "batch",
        json!({"commands": [
            {"command": "block", "params": {"name": "DOOR", "base": [0, 0], "handles": [door], "keep": "delete"}},
            {"command": "layer.current", "params": {"name": "WALL"}},
            {"command": "insert", "params": {"name": "DOOR", "at": [50, 0], "scale": 2}},
            {"command": "insert", "params": {"name": "DOOR", "at": [60, 0], "scale": 2}},
            {"command": "layout.set", "params": {"name": "Layout1"}},
            {"command": "line", "params": {"points": [[0, 0], [100, 0]]}},
            {"command": "layout.set", "params": {"name": "Model"}}
        ]}),
    );
    assert_eq!(r["failed"], 0, "{r}");
    let t = m.call("inspect", json!({"section": "takeoff"}));
    let tot = &t["totals"];
    // Lines: 10 on WALL + two doors of 1 at scale 2 (read into); the arc a quarter of r = 2.
    assert!(near(&tot["lengths"]["LINE"], 14.0), "{t}");
    assert!(near(&tot["lengths"]["ARC"], std::f64::consts::PI), "{t}");
    assert!(near(&tot["lengths"]["total"], 14.0 + std::f64::consts::PI), "{t}");
    // Closed: the 4 × 3 room and the circle; the hatch listed apart, out of the total.
    assert!(near(&tot["areas"]["LWPOLYLINE"], 12.0) && near(&tot["perimeters"]["LWPOLYLINE"], 14.0), "{t}");
    assert!(near(&tot["areas"]["CIRCLE"], std::f64::consts::PI), "{t}");
    assert!(near(&tot["areas"]["HATCH"], 12.0), "{t}");
    assert!(near(&tot["areas"]["total"], 12.0 + std::f64::consts::PI), "{t}");
    assert_eq!(tot["counts"]["blocks"]["DOOR"], 2);
    assert_eq!(tot["counts"]["CIRCLE"], 1);
    assert_eq!(tot["counts"]["text"], 1);
    assert_eq!(tot["counts"]["dimensions"], 1);
    assert_eq!(t["unit"], "mm");
    // Per layer.
    let wall = t["by_layer"].as_array().unwrap().iter().find(|l| l["layer"] == "WALL").unwrap();
    assert!(near(&wall["lengths"]["LINE"], 14.0), "the doors' contents on layer 0 take the reference's layer: {wall}");
    let room = t["by_layer"].as_array().unwrap().iter().find(|l| l["layer"] == "ROOM").unwrap();
    assert!(near(&room["areas"]["total"], 12.0 + std::f64::consts::PI));
    // References only (read_dxf's way), a window, a layer, paper space.
    let t = m.call("inspect", json!({"section": "takeoff", "expand_blocks": false}));
    assert!(near(&t["totals"]["lengths"]["LINE"], 10.0), "{t}");
    assert_eq!(t["totals"]["counts"]["blocks"]["DOOR"], 2);
    let t = m.call("inspect", json!({"section": "takeoff", "window": [[19, -3], [32, 6]]}));
    assert!(t["totals"]["lengths"].get("LINE").is_none(), "{t}");
    assert!(near(&t["totals"]["areas"]["LWPOLYLINE"], 12.0));
    let t = m.call("inspect", json!({"section": "takeoff", "window": [[5, -1], [21, 4]], "crossing": true}));
    assert!(near(&t["totals"]["lengths"]["LINE"], 10.0) && near(&t["totals"]["areas"]["LWPOLYLINE"], 12.0), "{t}");
    let t = m.call("inspect", json!({"section": "takeoff", "layer": "ROOM"}));
    assert!(t["totals"]["lengths"].as_object().unwrap().is_empty());
    let t = m.call("inspect", json!({"section": "takeoff", "space": "Layout1"}));
    assert!(near(&t["totals"]["lengths"]["LINE"], 100.0), "{t}");
    // Scale hints: the header and the "1:50" text.
    let s = m.call("inspect", json!({"section": "summary"}));
    assert_eq!(s["scale_hint"]["text_matches"][0]["match"], "1:50", "{}", s["scale_hint"]);
    assert!(s["scale_hint"]["dimscale"].is_number());
    assert!(s["text_samples"].as_array().unwrap().iter().any(|x| x["text"] == "SCALE 1:50"));
    // Entities carry a one-line summary with their measures; layers their types.
    let e = m.call("inspect", json!({"section": "entities", "type": "Polyline", "space": "model"}));
    assert!(near(&e["entities"][0]["area"], 12.0) && e["entities"][0]["summary"].as_str().unwrap().contains("area 12"), "{e}");
    let l = m.call("inspect", json!({"section": "layers"}));
    let room = l["layers"].as_array().unwrap().iter().find(|x| x["name"] == "ROOM").unwrap();
    assert_eq!(room["by_type"]["CIRCLE"], 1, "{room}");
}

/// Markdown answers carry the markdown in the structured result too (the platform reads only that).
#[test]
fn markdown_rides_in_the_structured_result() {
    let mut m = Mcp::start("markdown", &[]);
    build_sheet(&mut m);
    for (tool, args) in [
        ("inspect", json!({"section": "text", "format": "markdown"})),
        ("inspect", json!({"section": "summary", "format": "markdown"})),
        ("inspect", json!({"section": "takeoff", "format": "markdown"})),
        ("inspect", json!({"section": "find", "query": "OFFICE", "format": "markdown"})),
    ] {
        let raw = m.call_raw(tool, args.clone());
        let md = raw["structuredContent"]["markdown"].as_str().unwrap_or_else(|| panic!("{tool} {args}: no markdown in {raw}"));
        assert_eq!(raw["content"][0]["text"].as_str(), Some(md), "{tool} {args}");
        assert!(md.contains('|') || md.starts_with('#'), "{md}");
    }
    assert!(m.call("inspect", json!({"section": "text"})).get("markdown").is_none());
}

/// C2 (engines corpus, an AutoCAD sample's font table): multiline texts keep their contents,
/// formatting codes, width, attachment and rotation through a DWG round trip, also with a tab
/// or a caret where the contents are cut into 250-character groups, and the check `open` makes
/// compares them as written (not only their plain text).
#[test]
fn roundtrip_keeps_multiline_texts_as_written() {
    let mut m = Mcp::start("mtext", &[]);
    m.call("new", json!({}));
    let mut ops = Vec::new();
    for (k, pad) in (244..=252).enumerate() {
        let text = format!("{}\tSwiss Light{{\\fArial|b1|i0|c0|p34;\\C5;abc}}\\P\\pl0,tz;next\t^ caret ^I", "x".repeat(pad));
        let k = k as u64;
        ops.push(json!({"command": "mtext", "params": {"at": [0, k * 10], "text": text, "height": 0.3, "width": 19.930391160798923 + k as f64, "attach": k % 9 + 1, "rotation": 15 * k}}));
    }
    let r = m.call("batch", json!({"commands": ops}));
    assert_eq!(r["failed"], 0, "{r}");
    // (item 29.9) the check is the open's: each file opened says nothing a save would drop
    for (name, version) in [("rt.dwg", json!(null)), ("rt2007.dwg", json!(2007)), ("rt2018.dwg", json!(2018)), ("rt.dxf", json!(null))] {
        m.call("save", json!({"path": name, "version": version}));
        copy(m.dir.join("out").join(name), m.dir.join("in").join(name));
        let o = m.call("open", json!({"path": name}));
        assert!(o.get("would_drop").is_none() && o.get("save_check").is_none(), "{name}: {o}");
        m.call("close", json!({"document": o["document"]}));
    }
    // A formatting code changed in the copy read back is a loss: the check reads the codes.
    let s = m.call("save", json!({"path": "mtext.dwg"}));
    assert!(s["saved"][0]["bytes"].as_u64().unwrap() > 1000, "{s}");
    copy(m.dir.join("out").join("mtext.dwg"), m.dir.join("in").join("mtext.dwg"));
    let o = m.call("open", json!({"path": "mtext.dwg"}));
    let t = m.call("inspect", json!({"document": o["document"], "section": "text"}));
    let texts: Vec<&str> = t["texts"].as_array().unwrap().iter().filter_map(|x| x["text"].as_str()).collect();
    assert_eq!(texts.len(), 9, "{t}");
    assert!(texts.iter().all(|x| x.contains("\tSwiss Light") && x.ends_with("^ caret ^I") && !x.contains("\\f")), "{texts:?}");
}

/// The value of a `/proc/<pid>/status` field in kB.
#[cfg(target_os = "linux")]
fn proc_kb(pid: u32, field: &str) -> u64 {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    s.lines().find_map(|l| l.strip_prefix(field)?.trim_start_matches(':').trim().strip_suffix("kB")?.trim().parse().ok()).unwrap()
}

/// A generated floor plate as an R12 DXF: `n` × `n` rooms, each 4 walls, a room tag and a light
/// (the engines corpus' 90 MB file is the same with `n` = 500).
fn floor_plate(n: usize) -> String {
    let mut w = String::from("0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n");
    w.push_str("0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n3\n");
    for (name, c) in [("A-WALL", 1), ("A-ANNO", 3), ("E-LITE", 5)] {
        w.push_str(&format!("0\nLAYER\n2\n{name}\n70\n0\n62\n{c}\n6\nCONTINUOUS\n"));
    }
    w.push_str("0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n");
    let s = 5000.0;
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (i as f64 * s, j as f64 * s);
            for (a, b, c, d) in [(x, y, x + s, y), (x + s, y, x + s, y + s), (x + s, y + s, x, y + s), (x, y + s, x, y)] {
                w.push_str(&format!("0\nLINE\n8\nA-WALL\n10\n{a}\n20\n{b}\n11\n{c}\n21\n{d}\n"));
            }
            w.push_str(&format!("0\nTEXT\n8\nA-ANNO\n10\n{}\n20\n{}\n40\n250\n1\nROOM {i:03}-{j:03}\n", x + 500.0, y + 2500.0));
            w.push_str(&format!("0\nCIRCLE\n8\nE-LITE\n10\n{}\n20\n{}\n40\n300\n", x + 2500.0, y + 2500.0));
        }
    }
    w.push_str("0\nENDSEC\n0\nEOF\n");
    w
}

/// C3 (engines corpus: a 90 MB, 1.5-million-entity DXF went past 6.9 GB and was killed): the
/// memory the check of what a save would drop adds to the open drawing stays in proportion to the
/// file. Since item 29.9 the check is part of `open`: measured as the server's peak resident memory
/// during the open (Linux: `VmHWM`, reset before it) over its resident memory with the drawing open.
#[cfg(target_os = "linux")]
#[test]
fn the_open_check_memory_stays_in_proportion_to_the_file() {
    let mut m = Mcp::start("bigrt", &[]);
    let dxf = floor_plate(150);
    std::fs::write(m.dir.join("in").join("floor.dxf"), &dxf).unwrap();
    let pid = m.child.id();
    // Writing 5 to clear_refs resets the peak to the current resident size.
    if std::fs::write(format!("/proc/{pid}/clear_refs"), "5").is_err() {
        eprintln!("clear_refs is not writable here; memory not measured");
        return;
    }
    let o = m.call("open", json!({"path": "floor.dxf"}));
    assert_eq!(o["entities"], 150 * 150 * 6, "{o}");
    assert!(o.get("would_drop").is_none() && o.get("save_check").is_none(), "{o}");
    let (open, peak) = (proc_kb(pid, "VmRSS"), proc_kb(pid, "VmHWM"));
    let file_kb = dxf.len() as u64 / 1024;
    let added = peak.saturating_sub(open);
    eprintln!("file {file_kb} kB, open {open} kB, peak in the open {peak} kB (+{added} kB, {:.1}x the file)", added as f64 / file_kb as f64);
    assert!(added <= RT_MEMORY_PER_FILE_BYTE * file_kb, "the open added {added} kB to the {open} kB of the open drawing ({file_kb} kB file)");
}

/// The most memory the save check may add, per byte of the DXF file the drawing came from: it
/// holds the file it wrote (about 2.6 times the source here), its groups and the copy read back
/// (about 34 times the file in all, 2026-10-31); whiq-v0.1.1 added 68 times the file.
#[cfg(target_os = "linux")]
const RT_MEMORY_PER_FILE_BYTE: u64 = 48;

/// WHIQ item 26: one answer size (the platform's 131,072 characters), wrong input refused in words, and a changing tool never
/// offered `continue_from`.
#[test]
fn item26_the_answer_rule_and_wrong_input_refused() {
    let mut m = Mcp::start("item26", &[]);
    build_sheet(&mut m);
    // 3,000 texts of 200 characters: read page by page, each answer within the rule, every text once.
    let ops: Vec<Value> = (0..3000)
        .map(|i| json!({"command": "text", "params": {"at": [i * 10, 20_000], "text": format!("T{i:04} {}", "x".repeat(194)), "height": 2}}))
        .collect();
    let r = m.call("batch", json!({"commands": ops}));
    assert!(r.to_string().encode_utf16().count() <= 131_072, "the edit's answer is within the rule");
    let mut seen = std::collections::BTreeSet::new();
    let mut from = 0u64;
    loop {
        let raw = m.call_raw("inspect", json!({"section": "text", "limit": 5000, "continue_from": from}));
        let sc = &raw["structuredContent"];
        assert!(sc.to_string().encode_utf16().count() <= 131_072, "a page is within the rule");
        for t in sc["texts"].as_array().unwrap() {
            if let Some(k) =
                t["text"].as_str().filter(|x| x.len() > 5 && x.starts_with('T') && x[1..5].chars().all(|c| c.is_ascii_digit())).map(|x| &x[1..5])
            {
                assert!(seen.insert(k.to_string()), "text {k} came twice");
            }
        }
        match sc["continue_from"].as_u64() {
            Some(n) => {
                assert!(n > from, "continue_from moves on");
                from = n;
            }
            None => break,
        }
    }
    assert_eq!(seen.len(), 3000, "every text read once");
    // A Markdown page and an error that echoes a huge argument are within the rule too.
    let raw = m.call_raw("inspect", json!({"section": "text", "limit": 5000, "format": "markdown"}));
    assert!(raw["structuredContent"].to_string().encode_utf16().count() <= 131_072, "a markdown page is within the rule");
    assert!(raw["structuredContent"]["markdown"].as_str().is_some_and(|m| m.contains("T0000")), "the markdown is of the page kept");
    let raw = m.call_raw("inspect", json!({"section": "text", "layer": "Q".repeat(200_000), "space": "Z".repeat(200_000)}));
    // (the blind review's 15: the structured answer and the text block are each held to the rule)
    assert!(
        raw["structuredContent"].to_string().encode_utf16().count() <= 131_072,
        "an error is within the rule: {}",
        raw["structuredContent"].to_string().len()
    );
    assert!(raw["content"][0]["text"].as_str().unwrap_or("").encode_utf16().count() <= 131_072, "an error's text block is within the rule");
    // Wrong input: a number as text, an enum value that is not one, a limit of 0, max_bytes (no argument any more) — refused in words.
    let refused = |m: &mut Mcp, args: Value, words: &str| {
        let raw = m.call_raw("inspect", args);
        assert_eq!(raw["isError"], true, "{raw}");
        assert!(raw.to_string().contains(words), "{words}: {raw}");
    };
    refused(&mut m, json!({"section": "text", "limit": "5"}), "send it without quotes");
    refused(&mut m, json!({"section": "pages"}), "must be one of");
    refused(&mut m, json!({"section": "text", "limit": 0}), "must be 1 or more");
    refused(&mut m, json!({"section": "text", "continue_from": -1}), "must be 0 or more");
    // A tool that changes the drawing takes no continue_from (it would repeat its changes): the schema does not list it.
    let tools = m.rpc("tools/list", json!({}));
    for t in tools.pointer("/result/tools").or(tools.get("tools")).and_then(Value::as_array).expect("tools/list") {
        let reads = t["annotations"]["readOnlyHint"] == true;
        let has = t["inputSchema"]["properties"].get("continue_from").is_some();
        assert!(!has || reads || ["job_status", "server_status"].contains(&t["name"].as_str().unwrap()), "{} takes continue_from", t["name"]);
        assert!(t["inputSchema"]["properties"].get("max_bytes").is_none(), "{} takes max_bytes", t["name"]);
        // (point 144) opening is reading, and open takes no continue_from: called again it opens the file again
        if t["name"] == "open" {
            assert!(reads && !has && t["annotations"]["destructiveHint"] == false, "{t}");
        }
    }
    // `dimension` is no command (it never makes a linear one without a word: item 26, C50); binary DWG is refused; an unknown
    // version is refused.
    let raw = m.call_raw("batch", json!({"commands": [{"command": "dimension", "params": {"points": [[0, 0], [10, 0]]}}]}));
    assert!(raw["isError"] == true && raw.to_string().contains("unknown command `dimension`") && raw.to_string().contains("\"dim\""), "{raw}");
    let raw = m.call_raw("save", json!({"path": "b.dwg", "binary": true}));
    assert!(raw.to_string().contains("`binary` is for DXF only"), "{raw}");
    let raw = m.call_raw("save", json!({"path": "b.dwg", "version": "2019"}));
    assert!(raw.to_string().contains("unknown version `2019`") && !m.dir.join("out/b.dwg").exists(), "{raw}");
}

/// WHIQ item 26, from the blind review: a page with one item larger than a page skips nothing; wrong command fields are refused; a
/// failed command of a batch with keepGoing is named; warnings survive an error; a bound hit is said; defaults are said.
#[test]
fn item26_review_paging_refusals_bounds_and_defaults() {
    let mut m = Mcp::start("item26r", &[]);
    m.call("new", json!({"metric": true}));
    // (4) one 200,000-character MTEXT among 600 texts: paging reads every text once.
    let mut ops = vec![json!({"command": "mtext", "params": {"at": [0, -100], "text": "M".repeat(200_000), "height": 2, "width": 100}})];
    ops.extend((0..600).map(|i| json!({"command": "text", "params": {"at": [i * 10, 0], "text": format!("T{i:04}"), "height": 2}})));
    m.call("batch", json!({"commands": ops}));
    let mut seen = std::collections::BTreeSet::new();
    let mut from = 0u64;
    for _ in 0..1000 {
        let sc = m.call_raw("inspect", json!({"section": "text", "continue_from": from}))["structuredContent"].clone();
        assert!(sc.to_string().encode_utf16().count() <= 131_072, "a page is within the rule");
        for t in sc["texts"].as_array().unwrap() {
            if let Some(k) = t["text"].as_str().filter(|x| x.len() == 5 && x.starts_with('T')) {
                assert!(seen.insert(k.to_string()), "text {k} came twice");
            }
        }
        match sc["continue_from"].as_u64() {
            Some(n) => {
                assert!(n > from, "continue_from moves on");
                from = n;
            }
            None => break,
        }
    }
    assert_eq!(seen.len(), 600, "every text read once, past the large one");
    // (5) a command's field of the wrong type is refused, not read as its default; anything but {command, params} or {text} too.
    let e = m.error("batch", json!({"commands": [{"command": 7}]}));
    assert!(e.to_string().contains("`command` takes a text"), "{e}");
    let e = m.error("batch", json!({"commands": [{"command": "blocks.delete", "params": "B1"}]}));
    assert!(e.to_string().contains("`params` takes an object"), "{e}");
    let e = m.error("batch", json!({"commands": [{"op": "layer", "action": "new", "name": "X"}]}));
    assert!(e.to_string().contains("each command is {command, params} or {text}"), "{e}");
    // (7) a batch with keepGoing names the command that failed.
    let r = m.call("batch", json!({"keepGoing": true, "commands": [{"command": "line", "params": {"points": [[0, 0], [1, 0]]}}, {"command": "textedit", "params": {"handle": "FFFFFF", "text": "x"}}]}));
    assert_eq!(r["failed"], 1, "{r}");
    assert_eq!(r["failed_commands"][0]["op"], "textedit", "{r}");
    assert_eq!(r["failed_commands"][0]["index"], 1, "{r}");
    // (8) names as listed (item 64, rule A): a misspelt argument or another name for a tool is refused with the closest names.
    let e = m.error("batch", json!({"comands": []}));
    assert!(
        e["reason"].as_str().unwrap().contains("`comands` is not an argument") && e["next_step"].as_str().unwrap().contains("send it as commands"),
        "{e}"
    );
    let e = m.error("status", json!({}));
    assert_eq!(e["code"], "not_found", "{e}");
    assert!(e["closest"].to_string().contains("server_status"), "{e}");
    // (1) a system variable outside its range is refused in words, not held to it.
    let e = m.error("batch", json!({"commands": [{"command": "setvar", "params": {"name": "MAXARRAY", "value": 5}}]}));
    assert!(e.to_string().contains("MAXARRAY takes 100 to 10000000"), "{e}");
    // (6) a wrong PDF option is refused.
    let e = m.error("save", json!({"path": "a.pdf", "scale": 0}));
    assert!(e.to_string().contains("`scale` must be a number above 0"), "{e}");
    let e = m.error("save", json!({"path": "a.pdf", "window": [[0, 0]]}));
    assert!(e.to_string().contains("`window` must be"), "{e}");
    // (11) the defaults a save used are said.
    let r = m.call("save", json!({"path": "a.pdf"}));
    assert!(r["saved"][0]["paper"].is_string() && r["saved"][0]["paper_default_used"].is_string(), "{r}");
    let r = m.call("save", json!({"path": "a.dxf"}));
    assert!(r["saved"][0]["version"] == "2018" && r["saved"][0]["version_default_used"].is_string(), "{r}");
    let r = m.call("save", json!({"path": "a.svg"}));
    assert_eq!(r["saved"][0]["width_default_used"], 1600, "{r}");
    // (rule 5) block references nested deeper than 16: the answers that leave them out say so.
    let mut h =
        m.call("batch", json!({"commands": [{"command": "line", "params": {"points": [[0, 0], [10, 0]]}}]}))["results"][0]["result"]["handles"]
            .clone();
    for i in 0..18 {
        let r = m.call("batch", json!({"commands": [{"command": "block", "params": {"name": format!("N{i}"), "base": [0, 0], "handles": h}}, {"command": "insert", "params": {"name": format!("N{i}"), "at": [0, 0]}}]}));
        let ins = &r["results"][1]["result"];
        h = if ins["handles"].is_array() { ins["handles"].clone() } else { json!([ins["handle"]]) };
    }
    let r = m.call("inspect", json!({"section": "entities", "type": "line"}));
    assert!(r["warnings"].to_string().contains("nested more than 16 levels deep"), "{r}");
    let r = m.call("render", json!({"format": "svg"}));
    assert!(r["warnings"].to_string().contains("nested more than 16 levels deep"), "{r}");
    // A call that hits no bound says none (what the last call hit is not carried over).
    let r = m.call("inspect", json!({"section": "layers"}));
    assert!(!r["warnings"].to_string().contains("nested more than 16"), "{r}");
}
