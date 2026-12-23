//! Ora's record of operations against the real helper program: what is true on both sides after
//! every kind of interruption.

#![cfg(target_os = "linux")]

mod changing;
mod dispatching;
mod harness;
mod reconnecting;
mod stopping;
