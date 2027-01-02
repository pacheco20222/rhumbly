//! Ordinary calls that `callers` and `refs` must not omit silently (FR-03, FR-04, FR-05).
#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

#[path = "missing_callers/aliases.rs"]
mod aliases;
#[path = "missing_callers/commands.rs"]
mod commands;
#[path = "missing_callers/crates.rs"]
mod crates;
#[path = "missing_callers/jsx.rs"]
mod jsx;
#[path = "missing_callers/notices.rs"]
mod notices;
#[path = "missing_callers/repository.rs"]
mod repository;
#[path = "missing_callers/resolution.rs"]
mod resolution;
#[path = "missing_callers/rust_modules.rs"]
mod rust_modules;
#[path = "missing_callers/scoped_use.rs"]
mod scoped_use;
#[path = "missing_callers/support.rs"]
mod support;
