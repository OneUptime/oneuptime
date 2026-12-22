//! The words of the incidents and alerts a monitor opens (`MonitorRecordText`,
//! `MonitorTemplateUtil`): a criteria's title and description templates rendered against what
//! is known of the monitor and its check, as JavaScript would read the values.
//!
//! Apart from `ou-monitor`, which opens the records, so that what reads the words a record
//! would get before any check - "When this goes down" and Setup Health
//! (`ou-domain-incidents`'s who is told) - renders them the same way.

pub mod json;
pub mod monitor_types;
pub mod record_text;
