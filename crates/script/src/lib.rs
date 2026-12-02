//! The automation sandbox (D-010, step 2.3a-2): one QuickJS runtime per compilation or execution,
//! memory- and time-capped, with no I/O of its own. Modules are QuickJS ES modules; relative
//! imports resolve inside the package (helpers, AUT-013) and `prostor` names resolve to the
//! script API (D-073). TypeScript is stripped before load — erasable syntax only, offsets kept,
//! so every error keeps the author's line numbers (AUT-014). Plain JavaScript skips the pass.
//!
//! The crate compiles a whole package (a rule set's modules as one snapshot): strip every module,
//! check the import graph, evaluate each module once in topological order and collect its
//! declaration. [`compile`] is what the service calls on save and on read; the engine of 2.3a-3
//! runs the compiled snapshot the same way, so a set version compiles once and every importer
//! sees a helper's new text at once (AUT-013). The bridge to the outside is [`Host`]: the clock
//! and randomness scripts see, and the `console` capture (AUT-115). No SQL, no network, no
//! filesystem — the service decides what a logged line or a validation problem means.

pub mod compile;
pub mod declare;
pub mod exec;
pub mod host;
pub mod imports;
pub mod limits;
pub mod runtime;
pub mod schedule;
pub mod strip;

pub use compile::{Compiled, Outcome, Package, Problem, SourceModule, compile as compile_package};
pub use declare::{Declaration, Input, Machine, Variant, period_ms};
pub use exec::{Allowed, Guarded, Queried, Ran};
pub use host::{DiscardHost, Host, Level};
pub use limits::Limits;
pub use schedule::{Wall, next as next_firing};

/// A line number inside a module's own text; the stripper keeps the author's layout, so the
/// number is the line of the original text, not of anything stripped.
pub type Line = u32;

/// For the tests that keep our vocabulary ours: a product name no doc string may carry,
/// joined at run time so that no copy of the tree spells it — the public export refuses
/// a tree that does (D-001).
#[cfg(test)]
pub(crate) fn foreign_name() -> String {
    ["You", "Track"].concat()
}
