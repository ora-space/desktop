//! Drives the real helper program over plain pipes, the way Ora drives it over SSH.

#![cfg(target_os = "linux")]

mod changes;
mod commands;
mod environment;
mod harness;
mod packages;
mod reading;
mod searching;
mod stopping;
mod stream;
mod supervisors;
