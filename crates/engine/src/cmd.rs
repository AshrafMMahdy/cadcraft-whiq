//! The command registry. Ids are AutoCAD command names in lower case; menu paths follow
//! AutoCAD's menu bar so the catalog doubles as the parity metric.

pub(crate) mod annoscale;
mod annotate;
mod array;
mod audit;
pub(crate) mod blocks;
pub mod clipboard;
pub mod constraints;
mod draw;
mod draw2;
mod draworder;
mod edit;
mod exchange;
pub mod file;
mod gripcmds;
mod griphot;
pub(crate) mod groups;
pub(crate) mod hatch;
mod inquiry;
mod layer;
mod layout;
mod lisp;
mod mleader_content;
mod mleader_edit;
mod modify;
mod modify2;
mod mtext_opts;
mod overkill;
mod pline_opts;
pub mod plotters;
mod props;
pub use draw2::breakline::BreaklineOptions;
pub use props::MatchProps;
pub(crate) use props::UNIT_RANGES;
pub(crate) use props::{current_color_value, set_current_color_value};
mod qselect;
mod selecttools;
mod settings;
mod spline_opts;
mod table;
mod tolerance;
mod trimextend;
mod txt2mtxt;
pub use txt2mtxt::Txt2MtxtOptions;
mod utility;
mod view;

pub mod curves;
pub mod helpers;
pub mod machines;
pub mod options;

use cadcraft_doc::Handle;
use cadcraft_geom::Vec2;
use serde::Serialize;
use serde_json::Value;

use crate::{EngineError, Interactive, Result, Session};

pub type Run = fn(&mut Session, &Value) -> Result<Value>;
pub type Enabled = fn(&Session) -> std::result::Result<(), String>;
pub type Factory = fn(&Session) -> Result<Box<dyn Interactive>>;

pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Menu placement, e.g. `["Draw", "Circle", "Center, Radius"]`. Empty = not in menus.
    pub menu: &'static [&'static str],
    pub shortcut: Option<&'static str>,
    pub aliases: &'static [&'static str],
    pub params: &'static str,
    pub enabled: Enabled,
    pub run: Run,
    pub undoable: bool,
    pub interactive: Option<Factory>,
    /// Can run inside another command with a leading apostrophe.
    pub transparent: bool,
}

impl CommandSpec {
    pub const fn new(id: &'static str, label: &'static str, run: Run) -> Self {
        CommandSpec {
            id,
            label,
            menu: &[],
            shortcut: None,
            aliases: &[],
            params: "",
            enabled: has_doc,
            run,
            undoable: true,
            interactive: None,
            transparent: false,
        }
    }
    pub const fn menu(mut self, m: &'static [&'static str]) -> Self {
        self.menu = m;
        self
    }
    pub const fn key(mut self, k: &'static str) -> Self {
        self.shortcut = Some(k);
        self
    }
    pub const fn alias(mut self, a: &'static [&'static str]) -> Self {
        self.aliases = a;
        self
    }
    pub const fn params(mut self, p: &'static str) -> Self {
        self.params = p;
        self
    }
    pub const fn enabled(mut self, e: Enabled) -> Self {
        self.enabled = e;
        self
    }
    pub const fn noundo(mut self) -> Self {
        self.undoable = false;
        self
    }
    pub const fn interactive(mut self, f: Factory) -> Self {
        self.interactive = Some(f);
        self
    }
    pub const fn transparent(mut self) -> Self {
        self.transparent = true;
        self
    }
    pub fn info(&self, s: &Session) -> CommandInfo {
        let e = (self.enabled)(s);
        CommandInfo {
            id: self.id,
            label: self.label,
            menu: self.menu.to_vec(),
            shortcut: self.shortcut,
            aliases: self.aliases.to_vec(),
            params: self.params,
            interactive: self.interactive.is_some(),
            enabled: e.is_ok(),
            disabled_reason: e.err(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub menu: Vec<&'static str>,
    pub shortcut: Option<&'static str>,
    pub aliases: Vec<&'static str>,
    pub params: &'static str,
    pub interactive: bool,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
}

pub fn always(_: &Session) -> std::result::Result<(), String> {
    Ok(())
}
pub fn has_doc(s: &Session) -> std::result::Result<(), String> {
    s.state().map(|_| ()).map_err(|_| "no drawing open".into())
}
pub fn has_selection(s: &Session) -> std::result::Result<(), String> {
    has_doc(s)?;
    if s.selection().is_empty() { Err("nothing selected".into()) } else { Ok(()) }
}

pub fn command_specs() -> &'static [CommandSpec] {
    static SPECS: std::sync::OnceLock<Vec<CommandSpec>> = std::sync::OnceLock::new();
    SPECS.get_or_init(|| {
        let mut v = Vec::new();
        v.extend(file::specs());
        v.extend(file::alias_specs());
        v.extend(audit::specs());
        v.extend(edit::specs());
        v.extend(qselect::specs());
        v.extend(selecttools::specs());
        v.extend(view::specs());
        v.extend(draw::specs());
        v.extend(draw2::specs());
        v.extend(annotate::specs());
        v.extend(mleader_edit::specs());
        v.extend(annoscale::specs());
        v.extend(hatch::specs());
        v.extend(overkill::specs());
        v.extend(blocks::specs());
        v.extend(modify::specs());
        v.extend(draworder::specs());
        v.extend(array::specs());
        v.extend(modify2::specs());
        v.extend(groups::specs());
        v.extend(gripcmds::specs());
        v.extend(file::compare::specs());
        v.extend(layer::specs());
        v.extend(layout::specs());
        v.extend(exchange::specs());
        v.extend(props::specs());
        v.extend(inquiry::specs());
        v.extend(settings::specs());
        v.extend(options::specs());
        v.extend(utility::specs());
        v.extend(table::specs());
        v.extend(tolerance::specs());
        v.extend(txt2mtxt::specs());
        v.extend(constraints::specs());
        v.extend(lisp::specs());
        v
    })
}

/// WHIQ (item 64.1): the parameter names a command's params doc names: the keys of each input form (`{a} | {b}`, every form, the
/// answer after its `→` left out), a key being a name in key position of the form's object (followed by `?`, `:`, `,`, `}`, `|` or
/// `(`; `a+b` two keys together; `(+ b?)` one given with the one before). A value (after `:`, up to the next `,`) names no key, so
/// `option: new|copy|delete` takes `option` only, and `space?: model|<layout>` is a value. None for a doc that is not of that form
/// (empty, "as PROPERTIES.SET…", "interactive…") or whose object is open (`{mode, ...}`, `{<fields>: values}`): such a command's params
/// are not checked by name. (Review of item 64: the doc was cut at its first `→`, so a second form's keys were refused; a value's
/// alternatives were read as keys and taken in silence; a `<layout>` value left the command unchecked.)
pub fn param_keys(doc: &str) -> Option<Vec<String>> {
    if !doc.trim_start().starts_with('{') {
        return None;
    }
    let chars: Vec<char> = doc.chars().collect();
    let ident_at = |k: usize| -> Option<(String, usize)> {
        let mut e = k;
        while e < chars.len() && (chars[e].is_ascii_alphanumeric() || chars[e] == '_') {
            e += 1;
        }
        (e > k && (chars[k].is_ascii_alphabetic() || chars[k] == '_')).then(|| (chars[k..e].iter().collect(), e))
    };
    let next_solid = |mut k: usize| -> usize {
        while chars.get(k).is_some_and(|c| c.is_whitespace()) {
            k += 1;
        }
        k
    };
    let (mut keys, mut stack, mut prev, mut i, mut quoted, mut value) = (Vec::<String>::new(), Vec::<char>::new(), ',', 0, false, false);
    while i < chars.len() {
        let ch = chars[i];
        if quoted {
            quoted = ch != '"';
            i += 1;
            continue;
        }
        // where `:` starts a value and `,` ends it: the top of the doc and the level of its groups (a group in a remark's parentheses,
        // `(or {handles, mode?})`, too)
        let group = stack.last() == Some(&'{') && stack.iter().rev().skip(1).all(|c| *c == '(');
        let top = stack.is_empty() || group;
        match ch {
            '"' => quoted = true,
            // the answer: up to the next form (`| {`) or the end
            '→' if stack.is_empty() => {
                let mut depth = 0i32;
                i += 1;
                while i < chars.len() {
                    match chars[i] {
                        '{' | '[' | '(' => depth += 1,
                        '}' | ']' | ')' => depth -= 1,
                        '|' if depth == 0 && chars.get(next_solid(i + 1)) == Some(&'{') => break,
                        _ => {}
                    }
                    i += 1;
                }
                prev = '|';
                value = false;
                continue;
            }
            '{' | '[' | '(' => {
                stack.push(ch);
                // a new group (at the top, or in a remark's parentheses) starts with a key
                if ch == '{' && stack.iter().rev().skip(1).all(|c| *c == '(') {
                    value = false;
                }
                prev = ch;
            }
            '}' | ']' | ')' => {
                if stack.pop() == Some('{') && stack.iter().all(|c| *c == '(') {
                    value = false;
                }
                prev = ch;
            }
            ':' if top => value = true,
            ',' if top => value = false,
            // a value's alternatives (`new|copy`) name no key; an alternative key does (`file?: path | text?: its contents`)
            '|' if top && value => {
                if let Some((_, e)) = ident_at(next_solid(i + 1))
                    && (chars.get(e) == Some(&'?') || matches!(chars.get(next_solid(e)), Some(':' | '+')))
                {
                    value = false;
                }
            }
            _ => {}
        }
        if matches!(ch, '"' | '{' | '[' | '(' | '}' | ']' | ')') {
            i += 1;
            continue;
        }
        let in_parens = !group && stack.iter().any(|c| *c == '{') && {
            let at = stack.iter().rposition(|c| *c == '{').unwrap_or(0);
            stack.iter().take(at).all(|c| *c == '(') && stack.iter().skip(at + 1).all(|c| *c == '(')
        };
        let level = top || in_parens;
        // an open doc: `{mode, ...}` or a placeholder for many keys (`<DimStyle fields or DIM* variables: values>`)
        if level && !value && !in_parens && (ch == '.' && chars.get(i + 1) == Some(&'.') || ch == '…' || ch == '<') && matches!(prev, ',' | '{' | '|') {
            return None;
        }
        if level
            && !value
            && let Some((ident, e)) = ident_at(i)
        {
            let optional = chars.get(e) == Some(&'?');
            let k = next_solid(e + usize::from(optional));
            let at_key = if in_parens {
                prev == '+'
            } else if stack.is_empty() {
                prev == ','
            } else {
                matches!(prev, '{' | ',' | '|' | '+' | '/')
            };
            let ends = chars.get(k).is_none_or(|c| matches!(c, ':' | ',' | '}' | '|' | '(' | '+' | '/' | ')'));
            if at_key && (optional || ends) && !keys.contains(&ident) {
                keys.push(ident);
            }
            prev = 'x';
            i = e + usize::from(optional);
            continue;
        }
        if !ch.is_whitespace() {
            prev = ch;
        }
        i += 1;
    }
    Some(keys)
}

/// WHIQ (item 64.1): `p` against command `id`'s params doc: a param the doc does not name is refused in words, naming the ones the
/// command takes (it was dropped without a word). `handle` counts as one of `handles` (the selection helper reads both). A command
/// whose doc names no params by name (see [`param_keys`]) is not checked here.
pub fn check_params(id: &str, p: &Value) -> std::result::Result<(), String> {
    let (Some(spec), Some(obj)) = (find_command(id), p.as_object()) else { return Ok(()) };
    let Some(keys) = param_keys(spec.params) else { return Ok(()) };
    for k in obj.keys() {
        let named = keys.iter().any(|x| x == k) || (k == "handle" && keys.iter().any(|x| x == "handles"));
        if !named && k == "blocks_as_boxes" {
            // (the save tool's option: a command that draws a picture without it is told where it is taken, as picture_fits tells it)
            return Err(format!(
                "`{id}` does not draw blocks as boxes (it would count the block pieces as boxes but draw their contents): no picture was made and no file was written. Call the `save` tool with a path ending .pdf, .svg or .png and blocks_as_boxes: [block names] (or `render` with the same arguments), and call again"
            ));
        }
        if !named {
            return Err(if keys.is_empty() {
                format!("`{k}` is not a param of `{id}` (it takes none); nothing was done")
            } else {
                format!("`{k}` is not a param of `{id}` (it takes: {}); nothing was done", keys.join(", "))
            });
        }
    }
    Ok(())
}

pub fn find_command(id: &str) -> Option<&'static CommandSpec> {
    let l = id.to_ascii_lowercase();
    command_specs().iter().find(|c| c.id == l)
}

/// Resolve a typed name or alias (AutoCAD-style short names such as `L`, `C`, `PL`) to an id.
/// Command names win; the user's aliases (ALIASEDIT, REINIT) come before the built-in ones.
pub fn resolve_alias(name: &str) -> String {
    let l = name.to_ascii_lowercase();
    if find_command(&l).is_some() {
        return l;
    }
    if let Some(id) = file::user_alias(&l) {
        return id;
    }
    command_specs().iter().find(|c| c.aliases.iter().any(|a| a.eq_ignore_ascii_case(&l))).map(|c| c.id.to_string()).unwrap_or(l)
}

// ---------- param helpers ----------

pub(crate) fn bad(cmd: &str, msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: cmd.into(), msg: msg.into() }
}
/// A whole number sent as `3` or `3.0` (JSON numbers carry no type of their own); a fraction, a negative or text is `None`.
pub(crate) fn whole_number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f < u64::MAX as f64).map(|f| f as u64))
}
pub(crate) fn f64_or(p: &Value, key: &str, default: f64) -> f64 {
    p.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(default)
}
pub(crate) fn f64_req(cmd: &str, p: &Value, key: &str) -> Result<f64> {
    p.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(cmd, format!("`{key}` (number) is required")))
}
/// An optional size: `None` when absent or null, else a finite number above zero (or zero too
/// with `zero_ok`). Anything else is refused, not clamped or made absolute, so a bad value never
/// makes a degenerate object.
pub(crate) fn size_param(cmd: &str, p: &Value, key: &str, zero_ok: bool) -> Result<Option<f64>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64().filter(|x| x.is_finite()) {
            Some(x) if x > 0.0 || (zero_ok && x == 0.0) => Ok(Some(x)),
            _ => Err(bad(cmd, format!("`{key}` must be {}", if zero_ok { "zero or positive" } else { "positive" }))),
        },
    }
}
/// `pts` without consecutive repeats (closer than `1e-12`), as the interactive LINE ignores a
/// point picked twice.
pub(crate) fn distinct_points(pts: &[Vec2]) -> Vec<Vec2> {
    let mut out: Vec<Vec2> = Vec::with_capacity(pts.len());
    for p in pts {
        if !out.last().is_some_and(|l| l.near(*p, 1e-12)) {
            out.push(*p);
        }
    }
    out
}
pub(crate) fn bool_or(p: &Value, key: &str, default: bool) -> bool {
    p.get(key).and_then(Value::as_bool).unwrap_or(default)
}
pub(crate) fn str_param<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}
pub fn point_value(v: &Value) -> Option<Vec2> {
    if let Some(a) = v.as_array() {
        let x = a.first()?.as_f64()?;
        let y = a.get(1)?.as_f64()?;
        let p = Vec2::new(x, y);
        return p.is_finite().then_some(p);
    }
    if let Some(s) = v.as_str() {
        return crate::prompt::parse_point(s, Vec2::ZERO);
    }
    let x = v.get("x")?.as_f64()?;
    let y = v.get("y")?.as_f64()?;
    let p = Vec2::new(x, y);
    p.is_finite().then_some(p)
}
pub(crate) fn point_param(p: &Value, key: &str) -> Option<Vec2> {
    p.get(key).and_then(point_value)
}
pub(crate) fn point_req(cmd: &str, p: &Value, key: &str) -> Result<Vec2> {
    point_param(p, key).ok_or_else(|| bad(cmd, format!("`{key}` ([x, y]) is required")))
}
pub(crate) fn points_param(p: &Value, key: &str) -> Option<Vec<Vec2>> {
    p.get(key)?.as_array()?.iter().map(point_value).collect()
}
/// Handles from `handles` (hex strings or numbers), `handle`, or else the current selection. A
/// `handle`/`handles` that can't be read is an error, never a silent fall back to the selection.
pub(crate) fn targets(s: &Session, p: &Value) -> Result<Vec<Handle>> {
    let handle = |v: &Value| v.as_str().and_then(Handle::parse_hex).or_else(|| v.as_u64().map(Handle));
    let not_handle = |key: &str, v: &Value| EngineError::Other(format!("`{key}`: {v} is not an object handle (a hex string such as \"1A2\")"));
    match p.get("handles") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) => return a.iter().map(|v| handle(v).ok_or_else(|| not_handle("handles", v))).collect(),
        Some(v) => return Err(EngineError::Other(format!("`handles` must be an array of object handles, got {v}"))),
    }
    match p.get("handle") {
        None | Some(Value::Null) => Ok(s.selection()),
        Some(v) => Ok(vec![handle(v).ok_or_else(|| not_handle("handle", v))?]),
    }
}
pub(crate) fn ok() -> Result<Value> {
    Ok(Value::Null)
}

/// The first name `name(i)`, for i = `first`, `first + 1`, …, that `taken` does not hold. WHIQ (item 26, E35): no count — the names
/// taken are finite, so a free one is always found (past 10,000 the search ended on a name that might clash).
pub(crate) fn free_name(first: usize, name: impl Fn(usize) -> String, taken: impl Fn(&str) -> bool) -> String {
    let mut i = first;
    loop {
        let n = name(i);
        if !taken(&n) {
            return n;
        }
        i += 1;
    }
}

#[cfg(test)]
mod whiq_param_tests {
    use super::*;
    use serde_json::json;

    /// Item 64.1: the keys of the docs as they are written, alternatives, remarks and keys after the group included; an open or
    /// prose doc is not checked by name.
    #[test]
    fn a_params_doc_names_its_keys() {
        let keys = |d: &str| param_keys(d).map(|k| k.join(","));
        assert_eq!(keys("{p1, p2, at, rotation? (degrees; default: horizontal), text?} | {object: hex, at} (associative)").as_deref(), Some("p1,p2,at,rotation,text,object"));
        assert_eq!(keys("{points?: [[x,y]] (internal points), handles?: [hex] (closed objects; with points or alone), pattern?: \"ANSI31\" (built in)}").as_deref(), Some("points,handles,pattern"));
        assert_eq!(keys("{add?: [handles], remove?: [handles]} (or {handles, mode?: \"add\"|\"remove\"})").as_deref(), Some("add,remove,handles,mode"));
        assert_eq!(keys("{path | data: base64, name?: \"x.dwg\"} (DXF or DWG), at?: [x,y] (default 0,0), scale?: (default 1) → {imported}").as_deref(), Some("path,data,name,at,scale"));
        assert_eq!(keys("{vertices: [[x,y] | {p:[x,y], bulge}] | points: [[x,y]], closed?}").as_deref(), Some("vertices,points,closed"));
        assert_eq!(keys("{}").as_deref(), Some(""));
        assert_eq!(keys("{mode: distance|radius, ...}"), None, "an open doc");
        assert_eq!(keys("{handles?, <DimStyle fields or DIM* variables: values>, clear?: bool}"), None, "a placeholder for many keys");
        assert_eq!(keys("{handles?, base | baseHandle+index, angle (degrees) | to, copy?}").as_deref(), Some("handles,base,baseHandle,index,angle,to,copy"));
        assert_eq!(keys("as PROPERTIES.SET, leaving out locked layers"), None);
        assert_eq!(keys(""), None);
        // (review of item 64) every input form, the answer after each `→` left out; a value's alternatives name no key (they were read
        // as keys and taken in silence), an alternative key does; `(+ base?)`; a `<layout>` value leaves the doc checked
        assert_eq!(keys("{} → styles | {name, fill?: color|false, current? (default true)} | {delete: name} | {name, rename: newName}").as_deref(), Some("name,fill,current,delete,rename"));
        assert_eq!(keys("{option: new|copy|delete|list, name?, viewport?: bool (new; default true)}").as_deref(), Some("option,name,viewport"));
        assert_eq!(keys("{handle?, index, to} | {grips: [[handle, index], ...], delta | to (+ base?), copy?}").as_deref(), Some("handle,index,to,grips,delta,base,copy"));
        assert_eq!(keys("{space?: current|model|<layout> (default current), nested?: bool} → per-block counts").as_deref(), Some("space,nested"));
        assert_eq!(keys("{expr: \"(3+4)\", vars?: {x: 1}} → {value} or {point} | {convert: {from, to}} → {value} | {units: true} → unit lists").as_deref(), Some("expr,vars,convert,units"));
        assert_eq!(keys("{file?: path | text?: its contents, set?: {alias: command}}").as_deref(), Some("file,text,set"));
        assert_eq!(keys("{p1, p2 | dimensions: [l, w] (p2 picks the quadrant) | area + length|breadth, rotation?}").as_deref(), Some("p1,p2,dimensions,area,length,breadth,rotation"));
    }

    #[test]
    fn a_param_the_doc_does_not_name_is_refused_in_words() {
        assert!(check_params("circle", &json!({"center": [0, 0], "radius": 5})).is_ok());
        let e = check_params("circle", &json!({"center": [0, 0], "radius": 5, "colour": "red"})).unwrap_err();
        assert!(e.contains("`colour` is not a param of `circle`") && e.contains("radius"), "{e}");
        assert!(check_params("erase", &json!({"handle": "1A"})).is_ok(), "one handle for `handles`");
        assert!(check_params("u", &json!({"x": 1})).unwrap_err().contains("it takes none"));
        // (review of item 64) a value is no key; a command with a `<layout>` value is checked; viewport.set takes `handles` as the
        // selection helper reads it; laydel's `name` (another name for `names`) went; -vports names `layout`
        assert!(check_params("layout", &json!({"option": "list", "delete": true})).unwrap_err().contains("`delete` is not a param"));
        assert!(check_params("count", &json!({"space": "model", "colour": "red"})).is_err());
        assert!(check_params("viewport.set", &json!({"handles": ["1A"], "scale": 2})).is_ok());
        assert!(check_params("laydel", &json!({"name": "A"})).is_err());
        assert!(check_params("-vports", &json!({"option": "2", "layout": "Layout1"})).is_ok());
        assert!(check_params("mlstyle", &json!({"delete": "S"})).is_ok());
        assert!(check_params("grip.stretch", &json!({"grips": [["1A", 0]], "to": [1, 1], "base": [0, 0]})).is_ok());
        // every command's doc reads: none names a key twice, and the hatch dialog's commands name theirs
        for c in command_specs() {
            if let Some(k) = param_keys(c.params) {
                let mut d = k.clone();
                d.dedup();
                assert_eq!(d.len(), k.len(), "{}", c.id);
            }
        }
        for k in ["points", "handles", "pattern", "scale", "origin", "style"] {
            assert!(param_keys(find_command("hatch").unwrap().params).unwrap().iter().any(|x| x == k), "hatch {k}");
        }
    }
}

