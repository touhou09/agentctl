//! The M1 workflow engine and its storage.
//!
//! No entry point of the `agentctl` binary uses this library yet. Every source, verification
//! report and external effect is an input of the caller, and M1 only has simulated ones.

pub mod access;
pub mod store;
pub mod workflow;
