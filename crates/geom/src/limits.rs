//! WHIQ (item 26 rule 5): a bound kept against damaged or hostile files, or against runaway work, is SAID when it is hit.
//!
//! The code that stops at a bound records it here; the server takes the records after each call and puts them in that call's
//! answer (`warnings`), so the agent knows what the answer leaves out and why. One record per bound (a second hit of the same
//! bound counts), so what is kept is as long as the list of bounds, never more, whether anyone takes it or not. The desktop app
//! takes them too and says them on the command line and in the status bar (item 76).
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The bounds hit, one record each: the words and how many times.
pub type Records = BTreeMap<&'static str, (String, u64)>;

static HIT: Mutex<Records> = Mutex::new(BTreeMap::new());

thread_local! {
    /// The records of work in hand on this thread ([`scoped`]), innermost last.
    static SCOPES: RefCell<Vec<Records>> = const { RefCell::new(Vec::new()) };
}

fn record(m: &mut Records, key: &'static str, said: impl FnOnce() -> String, times: u64) {
    match m.get_mut(key) {
        Some((_, n)) => *n += times,
        None => {
            m.insert(key, (said(), times));
        }
    }
}

/// Record that the bound `key` was hit; `said` words it (what was left out, the number, why the bound is there).
pub fn hit(key: &'static str, said: impl FnOnce() -> String) {
    let mut said = Some(said);
    let scoped = SCOPES.with(|s| match s.borrow_mut().last_mut() {
        Some(m) => {
            record(m, key, || said.take().map(|f| f()).unwrap_or_default(), 1);
            true
        }
        None => false,
    });
    if let (false, Some(said)) = (scoped, said) {
        record(&mut HIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner), key, said, 1);
    }
}

/// Run `f` and keep the bounds it hits on this thread apart, to be said with [`replay`] or dropped — for work tried more than once
/// where only the attempt kept is the caller's (item 76 review: a HATCH by point that found its boundary in a larger window still said
/// the smaller window's "no loop").
pub fn scoped<R>(f: impl FnOnce() -> R) -> (R, Records) {
    struct Pop(bool);
    impl Drop for Pop {
        fn drop(&mut self) {
            if self.0 {
                SCOPES.with(|s| s.borrow_mut().pop());
            }
        }
    }
    SCOPES.with(|s| s.borrow_mut().push(BTreeMap::new()));
    let mut pop = Pop(true);
    let r = f();
    let m = SCOPES.with(|s| s.borrow_mut().pop()).unwrap_or_default();
    pop.0 = false;
    (r, m)
}

/// Say the bounds an attempt kept apart by [`scoped`] hit, as if hit here.
pub fn replay(records: Records) {
    for (key, (said, n)) in records {
        let mut said = Some(said);
        let scoped = SCOPES.with(|s| match s.borrow_mut().last_mut() {
            Some(m) => {
                record(m, key, || said.take().unwrap_or_default(), n);
                true
            }
            None => false,
        });
        if let (false, Some(said)) = (scoped, said) {
            record(&mut HIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner), key, || said, n);
        }
    }
}

/// [`hit`] for the commonest bound: `what` (plural, e.g. "hatch boundary loops of one hatch") past `max` were left out.
pub fn left_out(key: &'static str, what: &'static str, max: usize) {
    hit(key, || format!("{what} past {} were left out (a bound against damaged files and runaway work)", thousands(max)));
}

/// `n` with a comma every three digits, as the answers write numbers.
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The bounds hit since the last call, worded, and forgotten.
pub fn take() -> Vec<String> {
    let mut m = HIT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    std::mem::take(&mut *m)
        .into_values()
        .map(|(s, n)| if n > 1 { format!("{s} ({n} times)") } else { s })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_record_per_bound_counted_and_taken_once() {
        let _ = super::take();
        super::hit("test.a", || "bound A reached".into());
        super::hit("test.a", || unreachable_text());
        super::hit("test.b", || "bound B reached".into());
        let t = super::take();
        assert!(t.contains(&"bound A reached (2 times)".to_string()), "{t:?}");
        assert!(t.contains(&"bound B reached".to_string()), "{t:?}");
        assert!(super::take().iter().all(|s| !s.starts_with("bound ")));
    }
    fn unreachable_text() -> String {
        String::from("worded twice")
    }
}
