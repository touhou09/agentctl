//! Scenarios of the M1 workflow engine, run through the Store.
//!
//! Every source, verification report, reviewer, owner decision and effect is simulated.
//! `docs/m1-workflow-engine.md` maps each acceptance case, rule and hold to its tests.

mod cases;
mod findings;
mod invariants;
mod properties;
mod rules;
mod storage;
mod support;
mod traceability;
