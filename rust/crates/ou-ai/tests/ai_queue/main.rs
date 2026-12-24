//! The queue of OneUptime AI's runs on PostgreSQL (#14466): what is sent to the workers, tried
//! again or ended, what waits for its turn in it, what the rules that fix do once an
//! investigation is over, and which pages wait for it (#17297).

mod alerts;
mod coverage;
mod first_responder;
mod fix_rules;
mod queue;
mod second_looks;
mod storms;
mod support;
mod triage;
mod turns;
mod waits;
