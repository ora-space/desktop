//! The agent tools against the real helper program, called over HTTP the way agents call them.

#![cfg(target_os = "linux")]

mod agent;
mod commands;
mod files;
#[path = "../operations/harness.rs"]
#[allow(dead_code, reason = "shared with the tests of the operations")]
mod harness;
mod instructions;
mod news;
mod offline;
mod protocol;
mod reports;
mod shelf;
mod skills;
mod uploads;
