//! Causal critic and introspection engine for `strata-world`.
//!
//! * [`codes`]: `DiagCode` catalog (`RULE_*`, `PROJ_*`, `RUN_*`) and
//!   [`explain_code`].
//! * [`critic`]: static `check` / `check_ui` and the headless `play` tester
//!   with causal blame.
//! * [`query`]: stamped `QueryEngine` over a `WorldHistoryRing`.
//! * [`profile`]: deterministic `TickProfileRing` and `profile_blame`.
//! * `swarm` (feature `std`): parallel headless worlds and tape verification.
//!
//! `#![no_std] + alloc` by default; the `std` feature only adds threads.
#![no_std]
extern crate alloc;

pub mod change_prove;
pub mod codes;
pub mod critic;
pub mod profile;
pub mod query;
#[cfg(feature = "std")]
pub mod swarm;
pub mod ui_lint;

pub use codes::{all_codes, explain_code, CodeDoc, DiagCode, ExplanationDoc, Family, Severity};
pub use critic::{
    check, check_ui, play, play_world, Blame, DiagnosticFinding, FixHint, GoalResult, GoalSpec,
    PlayScenario, PlayVerdict, ScriptedInput,
};
pub use profile::{profile_blame, BlameBy, BlameRow, TickProfileRing};
pub use query::{Query, QueryEngine, QueryError, QueryTable, Select, WorldHistoryRing};
#[cfg(feature = "std")]
pub use swarm::{run_swarm_scenarios, verify_tape_parallel, SwarmJob, SwarmStart};
