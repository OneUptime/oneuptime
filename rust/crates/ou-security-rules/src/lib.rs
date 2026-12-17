//! A project's detection rules, for every part of the product that stores security events or
//! judges them: the rules read with the watchlists and the other rules they name ([`reader`]),
//! and the events a write stored queued for the rules that run in real time ([`real_time`]).
//! Ingest stores events and the platform judges them; this is what they share.

pub mod reader;
pub mod real_time;
