//! The host's rule for which files the engine may read and write (WHIQ item 29.9).
//!
//! A host that serves the engine to an agent (the MCP server) confines it to its folders. Its own
//! tools check the paths they are given, but a command line, a script and AutoLISP name files the
//! tools never see (`wblock` typed with a path, `(open "…" "w")`, an xref stored in a drawing).
//! So every file the engine opens on a path it was given goes through [`check`]: with a rule in
//! force (the host's [`scope`] around its call), the path is resolved by that rule (a relative one
//! where the host resolves it) or refused with the host's reason; without one (the desktop app, the
//! command-line tools) it is used as given.
//!
//! The rule is per thread: the engine does its file work on the thread that runs the command.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What the engine is about to do with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// The host's rule: the path to use for `path`, or why it may not be used.
pub type Rule = Rc<dyn Fn(&Path, Access) -> Result<PathBuf, String>>;

thread_local! {
    static RULE: RefCell<Option<Rule>> = const { RefCell::new(None) };
}

/// `rule` in force on this thread until the returned value is dropped (the rule before it then
/// comes back).
#[must_use = "the rule is lifted when this is dropped"]
pub fn scope(rule: Rule) -> Scope {
    Scope(RULE.with(|r| r.replace(Some(rule))))
}

/// The rule of a [`scope`] while it lives.
pub struct Scope(Option<Rule>);

impl Drop for Scope {
    fn drop(&mut self) {
        let before = self.0.take();
        RULE.with(|r| *r.borrow_mut() = before);
    }
}

/// The path to open for `path`: as given without a rule; resolved by the rule, or refused
/// (`PermissionDenied`, the rule's reason), with one.
pub fn check(path: &Path, access: Access) -> io::Result<PathBuf> {
    let rule = RULE.with(|r| r.borrow().clone());
    match rule {
        None => Ok(path.to_path_buf()),
        Some(rule) => rule(path, access).map_err(|why| io::Error::new(io::ErrorKind::PermissionDenied, why)),
    }
}

/// [`std::fs::read`] of a checked path.
pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    std::fs::read(check(path.as_ref(), Access::Read)?)
}

/// [`std::fs::read_to_string`] of a checked path.
pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    std::fs::read_to_string(check(path.as_ref(), Access::Read)?)
}

/// [`std::fs::write`] to a checked path.
pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    std::fs::write(check(path.as_ref(), Access::Write)?, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_resolves_or_refuses_while_its_scope_lives() {
        let root = std::env::temp_dir().join("file-guard-root");
        assert_eq!(check(Path::new("a.dxf"), Access::Write).unwrap(), PathBuf::from("a.dxf"));
        {
            let inside = root.clone();
            let _s = scope(Rc::new(move |p: &Path, _: Access| {
                if p.is_absolute() && !p.starts_with(&inside) {
                    return Err(format!("`{}` is outside", p.display()));
                }
                Ok(if p.is_absolute() { p.to_path_buf() } else { inside.join(p) })
            }));
            assert_eq!(check(Path::new("a.dxf"), Access::Write).unwrap(), root.join("a.dxf"));
            let e = read("/etc/hostname").unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
            assert!(e.to_string().contains("outside"), "{e}");
            assert!(write("/tmp/elsewhere.txt", b"x").is_err());
        }
        assert_eq!(check(Path::new("a.dxf"), Access::Read).unwrap(), PathBuf::from("a.dxf"));
    }
}
