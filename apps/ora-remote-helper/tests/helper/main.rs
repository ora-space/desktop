//! Drives the real helper program over plain pipes, the way Ora drives it over SSH.

#![cfg(target_os = "linux")]

mod changes;
mod harness;
mod packages;
mod reading;
mod searching;
mod stream;
