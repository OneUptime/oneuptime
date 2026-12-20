use super::stores::*;
use super::*;

#[test]
fn parses_tls_security_policy_versions() {
    assert_eq!(tls_of_policy("Policy-Min-TLS-1-2-2019-07"), "1.2");
    assert_eq!(tls_of_policy("Policy-Min-TLS-1-0-2019-07"), "1.0");
    assert_eq!(tls_of_policy("no-version"), "");
}

#[test]
fn analyzes_s3_policy_for_public_external_and_tls() {
    let policy = r#"{
        "Version": "2012-10-17",
        "Statement": [
            {
                "Effect": "Allow",
                "Principal": "*",
                "Action": "s3:GetObject",
                "Resource": "arn:aws:s3:::demo/*"
            },
            {
                "Effect": "Allow",
                "Principal": { "AWS": "arn:aws:iam::999988887777:root" },
                "Action": ["s3:PutObject"],
                "Resource": "arn:aws:s3:::demo/*"
            },
            {
                "Effect": "Deny",
                "Principal": "*",
                "Action": "s3:*",
                "Resource": "arn:aws:s3:::demo/*",
                "Condition": { "Bool": { "aws:SecureTransport": "false" } }
            }
        ]
    }"#;
    let parsed = analyze_policy(
        policy,
        &S3_POLICY_ACTIONS,
        "The bucket policy",
        |acc| acc != "111122223333",
        None,
    );
    let parsed = parsed.unwrap_or_default();
    assert!(parsed.public_read);
    assert!(!parsed.public_write);
    assert!(parsed.secure_transport_denied);
    assert_eq!(external_principals(&parsed.grants), vec!["999988887777"]);
}
