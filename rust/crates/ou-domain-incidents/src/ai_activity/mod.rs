//! AI Results (`AiOutcomesReader`, `POST /ai-activity/outcomes` and `/outcomes/records`): what the
//! work of OneUptime AI on incidents and alerts came to in the last weeks, and the records behind
//! each number. The parts about Data Security are in [`crate::ai_outcomes_data_security`]; the
//! pages AI Insights and AI Activity are built in [`ou_ai::activity_insights`].

mod outcome_reads;
#[cfg(test)]
mod outcome_tests;
mod outcomes;

pub(crate) use outcome_reads::{
    any_of, date_of, id_of, iso, permitted, records_page, text_of, window_query, OutcomePart,
    OutcomeReads, RECORDS_TEXT_MAX_LENGTH,
};
pub(crate) use outcomes::{
    build_outcomes, is_in_outcomes_window, outcomes_clip_text, outcomes_week_index,
    outcomes_window_start,
};

/// Number of weeks in the outcomes window (`AI_OUTCOMES_WEEK_COUNT`).
pub(crate) const AI_OUTCOMES_WEEK_COUNT: usize = 12;
/// Records per page in the outcomes drilldown (`AI_OUTCOMES_RECORDS_PAGE_SIZE`).
pub(crate) const AI_OUTCOMES_RECORDS_PAGE_SIZE: usize = 50;
/// Maximum rows scanned per record kind in outcomes (`AI_OUTCOMES_SCAN_LIMIT`).
pub(crate) const AI_OUTCOMES_SCAN_LIMIT: usize = 5000;
