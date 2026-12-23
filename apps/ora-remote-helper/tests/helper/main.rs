//! Drives the real helper program over plain pipes, the way Ora drives it over SSH.

#![cfg(target_os = "linux")]

mod changes;
mod cleaning;
mod commands;
mod damage;
mod environment;
mod harness;
mod interruptions;
mod packages;
mod reading;
mod retention;
mod searching;
mod stopping;
mod stream;
mod supervisors;
mod takeover;
