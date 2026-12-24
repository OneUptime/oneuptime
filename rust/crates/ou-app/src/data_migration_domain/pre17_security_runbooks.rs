//! Domain-engine-backed Wave 5 pre-`17.0.0` security & runbook data migrations:
//!
//! - `MoveGoogleSecOpsConnectionsToSecurityEventConnections`
//! - `MoveHuntressConnectionsToWorkflows`
//! - `MoveRunbookSecretsAndCredentialsToVariables`
//! - `RemoveRunbookCredentials`

mod google_secops;
mod huntress;
mod runbook_vars;

use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use ou_workers::ExecutorDeps;
use serde_json::Value;

use google_secops::move_google_secops_connections_to_security_event_connections;
use huntress::move_huntress_connections_to_workflows;
use runbook_vars::{move_runbook_secrets_and_credentials_to_variables, remove_runbook_credentials};

pub(super) async fn run_pre17_security_runbooks_migration(
    name: &str,
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Option<Result<(), String>> {
    match name {
        "MoveGoogleSecOpsConnectionsToSecurityEventConnections" => Some(
            move_google_secops_connections_to_security_event_connections(
                &deps.pool,
                encryption_secret,
                previous_encryption_secret,
            )
            .await,
        ),
        "MoveHuntressConnectionsToWorkflows" => Some(
            move_huntress_connections_to_workflows(
                deps,
                encryption_secret,
                previous_encryption_secret,
            )
            .await,
        ),
        "MoveRunbookSecretsAndCredentialsToVariables" => Some(
            move_runbook_secrets_and_credentials_to_variables(
                &deps.pool,
                encryption_secret,
                previous_encryption_secret,
                true,
            )
            .await
            .map(|_| ()),
        ),
        "RemoveRunbookCredentials" => Some(
            remove_runbook_credentials(&deps.pool, encryption_secret, previous_encryption_secret)
                .await
                .map(|_| ()),
        ),
        _ => None,
    }
}

// ============================================================================
// Pure RFC 4648 Standard Base64 helpers (no extra crate dependency needed)
// ============================================================================

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub(crate) fn base64_decode_standard(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == bytes.len();
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if (c_pad || d_pad) && !is_last {
            return None;
        }
        if c_pad && !d_pad {
            return None;
        }
        out.push((a << 2) | (b >> 4));
        if !c_pad {
            let c = b64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if !d_pad {
                let d = b64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn unwrap_hashed_string_envelope(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            if obj.get("_type").and_then(Value::as_str) == Some("HashedString") {
                if let Some(val) = obj.get("value").and_then(Value::as_str) {
                    return val.to_string();
                }
            }
        }
    }
    raw.to_string()
}

fn decrypt_maybe_encrypted(
    raw: &str,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Option<String> {
    let unwrapped = unwrap_hashed_string_envelope(raw);
    let trimmed = unwrapped.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
        decrypt_with_rotation(trimmed, encryption_secret, previous_encryption_secret)
            .ok()
            .filter(|s| !s.trim().is_empty())
    } else {
        Some(unwrapped)
    }
}

fn is_transient_sqlx_error(err: &sqlx::Error) -> bool {
    if let Some(db) = err.as_database_error() {
        if let Some(code) = db.code() {
            let c = code.as_ref();
            if matches!(
                c,
                "40001" | "40P01" | "57014" | "57P01" | "57P02" | "57P03" | "53300" | "53400"
            ) || c.starts_with("08")
            {
                return true;
            }
        }
    }
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("connection terminated")
        || msg.contains("timeout exceeded when trying to connect")
        || msg.contains("econnreset")
        || msg.contains("etimedout")
        || msg.contains("econnrefused")
        || matches!(err, sqlx::Error::PoolTimedOut | sqlx::Error::Io(_))
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db| db.code())
        .is_some_and(|code| code.as_ref() == "23505")
}

#[cfg(test)]
mod tests {
    use super::google_secops::{
        transform_legacy_google_secops_last_poll_result, LEGACY_GOOGLE_SECOPS_ATTR_KEY,
    };
    use super::huntress::{
        build_huntress_incident_workflow_graph, is_valid_whsec_signing_secret,
        HuntressWorkflowGraphInput,
    };
    use super::runbook_vars::{
        build_service_account_kubeconfig, kubectl_script_for_legacy_k8s_step,
    };
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use serde_json::{json, Map};
    use std::sync::Arc;
    use std::time::Duration;
    use uuid::Uuid;

    #[test]
    fn google_secops_run_and_poll_result_transform_moves_provider_details_and_overlap_floor() {
        let legacy = json!({
            "type": "poll",
            "windowStart": "2026-01-01T10:00:00.000Z",
            "includeNonAlertingDetections": true,
            "checks": [{ "name": "Auth Check", "status": "success", "durationMs": 12, "message": "ok" }],
            "samples": [{ "id": "d1", "ruleName": "Rule A", "detectionTime": "2026-01-01T09:55:00Z" }]
        });
        let transformed = transform_legacy_google_secops_last_poll_result(
            Some(legacy),
            Some("2026-01-01T10:00:00Z"),
        );
        assert!(transformed.is_some());
        if let Some(t) = transformed {
            assert_eq!(t["provider"], json!("google-secops"));
            assert_eq!(t["eventAttributeKey"], json!(LEGACY_GOOGLE_SECOPS_ATTR_KEY));
            assert_eq!(
                t["providerDetails"]["includeNonAlertingDetections"],
                json!(true)
            );
            assert!(t.get("includeNonAlertingDetections").is_none());
            assert_eq!(t["checks"][0]["key"], json!("auth-check"));
            assert_eq!(t["checks"][0]["status"], json!("pass"));
            assert_eq!(t["samples"][0]["title"], json!("Rule A"));
            assert_eq!(t["samples"][0]["severity"], json!("Unknown"));
            assert_eq!(t["overlapFloor"], json!("2026-01-01T10:00:00.000Z"));
        }
    }

    #[test]
    fn huntress_workflow_graph_builds_conditional_paging_nodes_and_edges() {
        let policy = Uuid::new_v4();
        let label = Uuid::new_v4();
        let graph = build_huntress_incident_workflow_graph(&HuntressWorkflowGraphInput {
            watched_organizations: Some("Acme Corp\n\nBeta LLC"),
            critical_severity_id: None,
            high_severity_id: None,
            low_severity_id: None,
            resolve_when_closes: Some(false),
            label_ids: &[label],
            on_call_policy_ids: &[policy],
            page_on_call_for: Some("critical"),
        });
        let nodes = graph["nodes"].as_array();
        let edges = graph["edges"].as_array();
        assert_eq!(nodes.map(Vec::len), Some(4));
        assert_eq!(edges.map(Vec::len), Some(3));
        assert_eq!(
            graph["nodes"][0]["data"]["arguments"]["organizations"],
            json!("Acme Corp\nBeta LLC")
        );
        assert_eq!(
            graph["nodes"][1]["data"]["arguments"]["note-instead-of-resolving"],
            json!(true)
        );
        assert_eq!(
            graph["nodes"][2]["data"]["arguments"]["operator"],
            json!("==")
        );
        assert_eq!(graph["edges"][2]["sourceHandle"], json!("yes"));
    }

    #[test]
    fn runbook_kubeconfig_and_kubectl_script_helpers_match_expected_format() {
        let kc = build_service_account_kubeconfig(
            "prod",
            "https://k8s.example.com",
            "tok123",
            Some("CERT"),
        );
        assert!(kc.contains("certificate-authority-data: Q0VSVA=="));
        assert!(kc.contains("token: \"tok123\""));

        let mut scale_cfg = Map::new();
        scale_cfg.insert("workloadKind".to_string(), json!("Deployment"));
        scale_cfg.insert("namespace".to_string(), json!("prod"));
        scale_cfg.insert("workloadName".to_string(), json!("api"));
        scale_cfg.insert("action".to_string(), json!("ScaleWorkload"));
        scale_cfg.insert("replicas".to_string(), json!(3));
        let script = kubectl_script_for_legacy_k8s_step(&scale_cfg);
        assert!(script.contains("kubectl patch deployment 'api' --namespace 'prod' --subresource scale --patch '{\"spec\":{\"replicas\":3}}'"));

        let valid_secret = format!("whsec_{}", base64_encode(&[7u8; 32]));
        assert!(is_valid_whsec_signing_secret(&valid_secret));
        assert!(!is_valid_whsec_signing_secret("whsec_short"));
    }

    #[test]
    fn base64_transient_error_and_envelope_helpers_cover_all_branches() {
        // Round-trip bytes covering A-Z, a-z, 0-9, +, /, =, ==
        for bytes in [
            &b"a"[..],
            &b"ab"[..],
            &b"abc"[..],
            &[0xfb, 0xff, 0xbf, 0x00, 0x34, 0x79],
        ] {
            let encoded = base64_encode(bytes);
            assert_eq!(base64_decode_standard(&encoded).as_deref(), Some(bytes));
        }
        assert_eq!(base64_decode_standard(""), None);
        assert_eq!(base64_decode_standard("abc"), None);
        assert_eq!(base64_decode_standard("===="), None);
        assert_eq!(base64_decode_standard("ab=c"), None);
        assert_eq!(base64_decode_standard("ab==abcd"), None);
        assert_eq!(base64_decode_standard("ab!d"), None);

        // unwrap_hashed_string_envelope & decrypt_maybe_encrypted
        assert_eq!(
            unwrap_hashed_string_envelope(r#"{"_type":"HashedString","value":"tok"}"#),
            "tok"
        );
        assert_eq!(unwrap_hashed_string_envelope("plain"), "plain");
        assert_eq!(decrypt_maybe_encrypted("   ", "sec", None), None);
        assert_eq!(
            decrypt_maybe_encrypted("plain", "sec", None).as_deref(),
            Some("plain")
        );
        let enc = ou_crypto::encrypt("secret-val", "sec");
        assert_eq!(
            decrypt_maybe_encrypted(&enc, "sec", None).as_deref(),
            Some("secret-val")
        );

        // is_transient_sqlx_error & is_unique_violation
        assert!(is_transient_sqlx_error(&sqlx::Error::PoolTimedOut));
        assert!(is_transient_sqlx_error(&sqlx::Error::Io(
            std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset")
        )));
        for msg in [
            "connection terminated unexpectedly",
            "timeout exceeded when trying to connect",
            "ECONNRESET by peer",
            "ETIMEDOUT waiting",
            "ECONNREFUSED",
        ] {
            assert!(is_transient_sqlx_error(&sqlx::Error::Protocol(msg.into())));
        }
        assert!(!is_transient_sqlx_error(&sqlx::Error::RowNotFound));
        assert!(!is_unique_violation(&sqlx::Error::RowNotFound));
    }

    #[tokio::test]
    async fn security_runbook_migrations_cover_corrupt_decrypt_duplicate_and_dead_pool(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let dead_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let dead_deps = ExecutorDeps::new(
            dead_pool.clone(),
            dead_service,
            Arc::new(LocalCacheBackend::new(8)),
        );
        assert!(
            move_google_secops_connections_to_security_event_connections(&dead_pool, "sec", None)
                .await
                .is_err()
        );
        assert!(
            move_huntress_connections_to_workflows(&dead_deps, "sec", None)
                .await
                .is_err()
        );
        assert!(
            move_runbook_secrets_and_credentials_to_variables(&dead_pool, "sec", None, true)
                .await
                .is_err()
        );
        // RemoveRunbookCredentials propagates Step 1 DB errors before destructive legacy drops (#16380).
        assert!(remove_runbook_credentials(&dead_pool, "sec", None)
            .await
            .is_err());

        // Real PG: Google SecOps connection with undecryptable serviceAccountJson is skipped cleanly
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'SecBad', 'sec-bad')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        let bad_enc = format!("{ENCRYPTED_VALUE_PREFIX}not-valid-ciphertext");
        let conn_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "GoogleSecOpsConnection" ("_id", "version", "projectId", "name", "region", "instanceResourceName", "serviceAccountJson", "isEnabled")
               VALUES ($1, 1, $2, 'BadCreds', 'us', 'projects/p/locations/us/instances/bad-enc', $3, true)"#,
        )
        .bind(conn_id)
        .bind(project_id)
        .bind(&bad_enc)
        .execute(&pool)
        .await?;
        move_google_secops_connections_to_security_event_connections(&pool, "sec", None).await?;
        let moved: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityEventConnection" WHERE "projectId" = $1"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(moved, 0);
        Ok(())
    }
}
