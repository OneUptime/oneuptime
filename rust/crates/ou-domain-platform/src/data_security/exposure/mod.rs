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
//! said, and OneUptime AI's write-up ([`stored`]). The Close a Data Exposure playbook's checklist is
//! answered from the assessment ([`checklist`]). The assessment is told to OneUptime AI as
//! facts, in English ([`english`], `ai::exposure_facts`).

pub mod breach_law_table;
pub mod breach_laws;
pub mod checklist;
pub mod english;
pub mod log_reads;
pub mod obligations;
pub mod reads;
pub mod stored;
pub mod view;
pub mod whose;
pub mod window;
