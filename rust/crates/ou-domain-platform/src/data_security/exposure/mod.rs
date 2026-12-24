//! Was it a breach? A security case's data exposure, assessed (Node's
//! `Types/DataSecurity/ExposureAssessment.ts`, `BreachLaws.ts` and
//! `Server/Utils/DataSecurity/ExposureAssessmentReader.ts` at `9d77202ce4e`).
//!
//! When a store of sensitive data was open to people who should not read it, the questions that
//! follow come under a deadline: for how long was it open, did anyone read it, whose data was in
//! it, and which law says to tell whom, by when. Plain code works the answers out from what Data
//! Security knows; the law it applies is [`breach_laws`]' table. It is not legal advice.
//!
//! A case keeps only what is not worked out: which store its assessment is about, what a person
//! said, and OneUptime AI's write-up ([`stored`]) - asked for in OneUptime's words ([`prompt`]),
//! held to its facts, merged over what a person edited, and edited ([`drafts`]). The Close a Data
//! Exposure playbook's checklist is answered from the assessment ([`checklist`]). The assessment is
//! told to OneUptime AI as facts, in English ([`english`], `ai::exposure_facts`).
//!
//! It is read from what Data Security keeps ([`reader`], the cloud's change log matched to the
//! store by [`changes`]), read and started by a person ([`assessment`], [`routes`]) or by Data
//! Security on its own for a Critical exposure ([`run`]).

pub mod assessment;
pub mod breach_law_table;
pub mod breach_laws;
pub mod changes;
pub mod checklist;
pub mod drafts;
pub mod english;
pub mod log_reads;
pub mod obligations;
pub mod prompt;
pub mod reader;
pub mod reads;
pub(crate) mod routes;
pub mod run;
pub mod s3_access_logs;
pub(crate) mod snapshots;
pub mod stored;
pub mod view;
pub mod whose;
pub mod window;
