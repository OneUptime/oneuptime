//! How much an incident or an alert keeps of what its monitor saw when it was opened (Node's
//! `MonitorSummarySnapshotUtil.enforceSizeBudget`).

use super::json_budget::{fit, size_within, Texts};
use crate::evidence_redaction::without_screenshots;
use serde_json::{json, Map, Value};

/// The most that is kept, in bytes of its JSON (`MonitorSummarySnapshotMaxSizeInBytes`).
const MOST_KEPT: usize = 1024 * 1024;

/// How much of a response is kept in a summary that is larger
/// (`MonitorSummaryResponseBodyMaxLengthInChars`).
const MOST_OF_A_RESPONSE: usize = 64 * 1024;

/// Where a summary has the check of a probe.
const CHECK: &str = "probeMonitorResponse";

/// Takes the screenshots out of a summary that is too large, and all but the beginning of the
/// response when it still is. The summary says what is missing.
pub(crate) fn fit_summary(summary: &mut Map<String, Value>) {
    if size_within(summary, MOST_KEPT).is_some() {
        return;
    }
    if let Some(check) = summary.get(CHECK).and_then(without_screenshots) {
        summary.insert(CHECK.to_string(), check);
        summary.insert("areScreenshotsOmitted".to_string(), json!(true));
        if size_within(summary, MOST_KEPT).is_some() {
            return;
        }
    }
    let check = summary.get_mut(CHECK).and_then(Value::as_object_mut);
    let Some(response) = check.and_then(|check| check.get_mut("responseBody")) else {
        return;
    };
    let mut is_cut = false;
    let kept = fit(response.take(), MOST_OF_A_RESPONSE, Texts::Cut, &mut is_cut);
    *response = kept.unwrap_or_default();
    if is_cut {
        summary.insert("isResponseBodyTruncated".to_string(), json!(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(check: Value) -> Map<String, Value> {
        let mut summary = Map::from_iter([
            ("version".to_string(), json!(1)),
            (CHECK.to_string(), check),
        ]);
        fit_summary(&mut summary);
        summary
    }

    #[test]
    fn a_summary_keeps_its_screenshots_when_it_fits() {
        let run = |size: usize| json!({ "logMessages": ["ok"], "screenshots": { "page": "a".repeat(size) } });
        let check = json!({ "syntheticMonitorResponse": [run(1000 * 1024), run(0)] });
        let summary = kept(check.clone());
        assert_eq!(summary[CHECK], check);
        assert_eq!(summary.len(), 2);

        let summary =
            kept(json!({ "syntheticMonitorResponse": [run(600 * 1024), run(600 * 1024)] }));
        let bare = json!({ "logMessages": ["ok"], "areScreenshotsOmitted": true });
        assert_eq!(
            summary[CHECK],
            json!({ "syntheticMonitorResponse": [bare, bare] })
        );
        assert_eq!(summary["areScreenshotsOmitted"], true);
        assert_eq!(summary.get("isResponseBodyTruncated"), None);
    }

    #[test]
    fn a_summary_keeps_the_beginning_of_a_response_that_is_too_large() {
        let page = format!("<title>Down</title>{}", "a".repeat(2 * MOST_KEPT));
        let summary = kept(json!({ "responseCode": 500, "responseBody": page }));
        let body = summary[CHECK]["responseBody"].as_str().unwrap_or_default();
        assert_eq!(body.len(), MOST_OF_A_RESPONSE - "\"\"".len());
        assert!(page.starts_with(body));
        assert_eq!(summary[CHECK]["responseCode"], 500);
        assert_eq!(summary["isResponseBodyTruncated"], true);
        assert_eq!(summary.get("areScreenshotsOmitted"), None);

        // An answer that was read as JSON stays JSON.
        let rows = vec![json!({ "error": "no stock" }); 100_000];
        let summary = kept(json!({ "responseBody": { "code": 7, "rows": rows } }));
        let body = &summary[CHECK]["responseBody"];
        assert_eq!((&body["code"], &body["rows"][0]), (&json!(7), &rows[0]));
        assert!(size_within(body, MOST_OF_A_RESPONSE).is_some());
        assert_eq!(summary["isResponseBodyTruncated"], true);

        // As it was as long as it fits, and when there is nothing in it to leave out.
        let small = json!({ "responseBody": "a".repeat(500 * 1024) });
        let other = json!({ "snmpResponse": "a".repeat(2 * MOST_KEPT), "responseBody": "no" });
        for check in [small, other] {
            let summary = kept(check.clone());
            assert_eq!((summary.len(), &summary[CHECK]), (2, &check));
        }
    }
}
