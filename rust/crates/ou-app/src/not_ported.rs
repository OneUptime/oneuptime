//! Runtime summary of background jobs from Node that are not yet ported to
//! Rust (`ou_workers::not_ported::NOT_PORTED_JOBS`, #14403).
//!
//! Every route and every PostgreSQL model hook from Node has been ported, so
//! `/api/runtime-info` reports empty `routes` and `hooks` arrays (keeping its
//! JSON contract stable for operators and health checks) alongside any
//! remaining job gaps from `ou-workers`.

use ou_workers::not_ported::{self as jobs, Gap, NOT_PORTED_JOBS};
use serde_json::{json, Value};

/// What `/api/runtime-info` says under `notPorted`, whatever this server's
/// role runs.
pub fn to_json() -> Value {
    let jobs_of = |gap: Gap| jobs::jobs_of(gap).collect::<Vec<_>>();
    json!({
        "jobs": {
            "notRun": jobs_of(Gap::NotRun),
            "partial": jobs_of(Gap::Partial),
        },
        "routes": [],
        "hooks": [],
        "counts": {
            "jobs": NOT_PORTED_JOBS.len(),
            "routes": 0,
            "hooks": 0,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::to_json;
    use ou_workers::not_ported::NOT_PORTED_JOBS;
    use serde_json::json;

    #[test]
    fn runtime_info_not_ported_keeps_stable_json_contract() {
        let info = to_json();
        assert_eq!(info["routes"], json!([]));
        assert_eq!(info["hooks"], json!([]));
        assert_eq!(info["counts"]["routes"], json!(0));
        assert_eq!(info["counts"]["hooks"], json!(0));
        assert_eq!(info["counts"]["jobs"], json!(NOT_PORTED_JOBS.len()));
        assert!(info["jobs"]["notRun"].is_array());
        assert!(info["jobs"]["partial"].is_array());
    }
}
