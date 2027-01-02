//! Consolidated integration tests for `ou-sip-gateway` (#15509).

#[path = "../common/mod.rs"]
mod common;

mod asterisk;
mod endings;
mod gateway;
mod held_up;
mod in_call;
mod inbound;
mod keypad;
mod lossy_udp;
mod node_vectors;
mod oneuptime_away;
mod registrar;
mod ring_time;
mod security_and_hardening;
mod sound_formats;
mod speech;
mod srtp;
mod stopping;
mod trusted_ca;
mod way;
