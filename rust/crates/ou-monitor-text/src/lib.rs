//! The words of the incidents and alerts a monitor opens (`MonitorRecordText`,
//! `MonitorTemplateUtil`): a criteria's title and description templates rendered against what
//! is known of the monitor and its check, as JavaScript would read the values.
//!
//! Apart from `ou-monitor`, which opens the records, so that what reads the words a record
//! would get before any check - "When this goes down" and Setup Health
//! (`ou-domain-incidents`'s who is told) - renders them the same way.
//!
//! And what everybody who may read a monitor sees of a check ([`evidence_redaction`]): the
//! monitor's logs, its incidents and alerts, a probe's last check and a test's result hide the
//! same credentials and personal data.
//!
//! And what a step's settings mean, for the save that completes them and the check that reads
//! them: what it watches ([`infrastructure`]), how far back it looks ([`rolling_time`]) and
//! which metrics of a cloud resource add up ([`cloud_totals`]); and the setup key of a one-time
//! code ([`totp_secret`]).

pub mod cloud_totals;
pub mod evaluation_sentence;
pub mod evidence_redaction;
pub mod infrastructure;
pub mod json;
pub mod json_text;
pub mod monitor_types;
pub mod record_text;
pub mod rolling_time;
pub mod subscription_confirmation;
pub mod totp_secret;
