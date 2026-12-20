use ou_jobs::DeadLetter;

use super::logs_and_queues::previous_stream_id;
use super::*;

#[test]
fn redact_default_expression_masks_quoted_literals_only() {
    assert_eq!(redact_default_expression(None), None);
    assert_eq!(
        redact_default_expression(Some("nextval('user_id_seq'::regclass)")),
        Some("nextval('***'::regclass)".to_string())
    );
    assert_eq!(
        redact_default_expression(Some("'it''s-a-secret'::character varying")),
        Some("'***'::character varying".to_string())
    );
    assert_eq!(
        redact_default_expression(Some("now()")),
        Some("now()".to_string())
    );
}

#[test]
fn redact_ddl_secrets_hides_inline_credentials_and_keeps_structure() {
    let ch_user = "CREATE USER app IDENTIFIED WITH sha256_password BY 'super-secret-hash'";
    let scrubbed_user = redact_ddl_secrets(ch_user);
    assert!(
        !scrubbed_user.contains("super-secret-hash"),
        "{scrubbed_user}"
    );
    assert!(
        scrubbed_user.contains("'***REDACTED***'"),
        "{scrubbed_user}"
    );

    let s3_ddl = "CREATE TABLE t (a Int32) ENGINE = S3('https://bucket.s3.amazonaws.com/x', 'AKIAIOSFODNN7EXAMPLE', 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY', 'CSV')";
    let scrubbed_s3 = redact_ddl_secrets(s3_ddl);
    assert!(
        !scrubbed_s3.contains("AKIAIOSFODNN7EXAMPLE"),
        "{scrubbed_s3}"
    );
    assert!(!scrubbed_s3.contains("wJalrXUtnFEMI"), "{scrubbed_s3}");
    assert!(scrubbed_s3.contains("'CSV'"), "{scrubbed_s3}");

    let pg_engine = "CREATE TABLE ext (id Int32) ENGINE = PostgreSQL('pg:5432', 'db', 'tbl', 'user', 'pg-secret-pw')";
    let scrubbed_pg = redact_ddl_secrets(pg_engine);
    assert!(!scrubbed_pg.contains("pg-secret-pw"), "{scrubbed_pg}");
    assert!(scrubbed_pg.contains("'user'"), "{scrubbed_pg}");

    let azure = "AccountName=acct;AccountKey=abc123def456==;EndpointSuffix=core.windows.net";
    let scrubbed_az = redact_ddl_secrets(azure);
    assert!(!scrubbed_az.contains("abc123def456"), "{scrubbed_az}");
    assert!(
        scrubbed_az.contains("AccountKey=***REDACTED***"),
        "{scrubbed_az}"
    );

    let settings = "SETTINGS password = 'my-password', api_key = 'sk-secret-key'";
    let scrubbed_settings = redact_ddl_secrets(settings);
    assert!(
        !scrubbed_settings.contains("my-password"),
        "{scrubbed_settings}"
    );
    assert!(
        !scrubbed_settings.contains("sk-secret-key"),
        "{scrubbed_settings}"
    );
}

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
