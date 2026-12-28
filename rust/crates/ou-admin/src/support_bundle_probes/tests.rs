use ou_jobs::DeadLetter;

use super::logs_and_queues::previous_stream_id;
use super::*;

#[test]
fn scrub_clickhouse_disk_path_masks_url_credentials() {
    let path = "https://access:s3-secret-pass@s3.example.com/oneuptime/data/";
    let scrubbed = scrub_clickhouse_disk_path(path);
    assert!(!scrubbed.contains("s3-secret-pass"), "{scrubbed}");
    assert_eq!(
        scrubbed,
        "https://***REDACTED***@s3.example.com/oneuptime/data/"
    );
}

#[test]
fn classify_and_redact_failed_job_scrubs_secrets_and_computes_timings() {
    let failed_at = Utc::now();
    let letter = DeadLetter {
        id: 7,
        original_job_id: 99,
        queue: "Worker".to_string(),
        payload: json!({
            "jobName": "SendEmail",
            "data": { "to": "ops@example.com", "smtpPassword": "smtp-secret-must-not-leak" }
        }),
        attempts: 3,
        last_error: Some(
            "Job timeout of 60000ms exceeded (password=deadletter-secret)".to_string(),
        ),
        failed_at,
        created_at: Some(failed_at - ChronoDuration::seconds(65)),
        processed_at: Some(failed_at - ChronoDuration::seconds(60)),
        processed_by: Some("worker-1".to_string()),
        stack_trace: vec!["Error: connect postgres://u:stack-secret@pg:5432/db".to_string()],
        logs: vec![
            "[+0ms] Started \"SendEmail\" (timeout: 1m).".to_string(),
            "[+500ms] Connecting to SMTP relay".to_string(),
            "[+60000ms] Job Timeout: timed out".to_string(),
        ],
        options: Some(json!({
            "timeout": 60000,
            "repeat": { "pattern": "*/5 * * * *", "count": 4 },
            "apiKey": "option-secret-must-not-leak"
        })),
    };
    let redacted = redact_failed_job(&letter);
    let raw = redacted.to_string();
    assert!(!raw.contains("smtp-secret-must-not-leak"), "{raw}");
    assert!(!raw.contains("deadletter-secret"), "{raw}");
    assert!(!raw.contains("stack-secret"), "{raw}");
    assert!(!raw.contains("option-secret-must-not-leak"), "{raw}");
    assert_eq!(redacted["failureCategory"], "timeout");
    assert_eq!(redacted["lastStep"], "Connecting to SMTP relay");
    assert_eq!(redacted["waitDurationMs"], 5000);
    assert_eq!(redacted["runDurationMs"], 60000);
    assert_eq!(redacted["totalDurationMs"], 65000);
    assert_eq!(redacted["configuredTimeoutMs"], 60000);
    assert_eq!(redacted["repeatPattern"], "*/5 * * * *");
    assert_eq!(redacted["repeatCount"], 4);
}

#[test]
fn previous_stream_id_steps_back_accurately() {
    assert_eq!(previous_stream_id("1000-5"), Some("1000-4".to_string()));
    assert_eq!(
        previous_stream_id("1000-0"),
        Some(format!("999-{}", u64::MAX))
    );
    assert_eq!(previous_stream_id("0-0"), None);
    assert_eq!(previous_stream_id("invalid"), None);
}
