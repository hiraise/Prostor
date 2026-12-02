//! The runtime's limits (§4, AUT-036's compile-time half). One runtime per compilation or
//! execution carries these; crossing a limit ends the run with a problem naming the module.

use std::time::Duration;

/// What a run may do: memory, wall clock and stack. The defaults are the plan's numbers; tests
/// and the engine's per-execution watchdog pass their own.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The heap a single run may hold (QuickJS's own limit, 64 MB by default).
    pub memory: usize,
    /// The wall clock a single run may take, synchronous waits of later capabilities included
    /// (3 minutes per rule execution).
    pub execution: Duration,
    /// The native stack a single run may grow (protects the recursive loader).
    pub stack: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 64 * 1024 * 1024,
            execution: Duration::from_secs(3 * 60),
            stack: 1024 * 1024,
        }
    }
}

impl Limits {
    /// The plan's limits with a different wall clock — how tests make the interrupt fire fast.
    pub fn with_execution(self, execution: Duration) -> Self {
        Self { execution, ..self }
    }
}
