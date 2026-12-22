use serde_json::{json, Map};

use super::*;
use crate::policy_gateway::types::{
    PolicyAuditRecord, PolicyDecisionEffect, PolicyDecisionReasonCode, PolicyExecutionPlane,
    PolicyRiskTier, GENESIS_POLICY_DIGEST,
};

fn make_record(seq: u64, prev: &str, allowed: bool) -> PolicyAuditRecord {
    let mut rec = PolicyAuditRecord {
        record_id: format!("rec-{seq}"),
        sequence: seq,
        project_id: "proj-1".to_string(),
        evaluated_at: "2026-10-01T00:00:00Z".to_string(),
        plane: PolicyExecutionPlane::Runbook,
        action: "run_runbook".to_string(),
        risk_tier: PolicyRiskTier::LowRiskWrite,
        effective_risk_tier: PolicyRiskTier::LowRiskWrite,
        effect: if allowed {
            PolicyDecisionEffect::Allow
        } else {
            PolicyDecisionEffect::Deny
        },
        allowed,
        required_approvals: 0,
        matched_rule_ids: Vec::new(),
        reason_codes: vec![PolicyDecisionReasonCode::AllowedByDefault],
        summary: "ok".to_string(),
        fail_closed: false,
        actor_user_id: None,
        approved_by_user_ids: None,
        target_summary: Some(Map::from_iter([("id".to_string(), json!("1"))])),
        correlation_id: None,
        previous_digest: prev.to_string(),
        digest: String::new(),
    };
    rec.digest = compute_decision_digest(&rec);
    rec
}

#[test]
fn verify_audit_chain_covers_valid_tampered_bad_genesis_sequence_gap_and_prev_mismatch() {
    let r1 = make_record(1, GENESIS_POLICY_DIGEST, true);
    let r2 = make_record(2, &r1.digest, false);

    // Valid chain
    let ok = verify_audit_chain(&[r1.clone(), r2.clone()]);
    assert!(ok.valid);
    assert_eq!(ok.verified_count, 2);

    // Bad genesis digest
    let bad_gen = make_record(1, "wrong-genesis", true);
    let res_gen = verify_audit_chain(&[bad_gen]);
    assert!(!res_gen.valid);
    assert_eq!(res_gen.broken_at_index, Some(0));

    // Tampered digest
    let mut tampered = r1.clone();
    tampered.digest = "tampered".to_string();
    let res_tamp = verify_audit_chain(&[tampered]);
    assert!(!res_tamp.valid);

    // Sequence gap (1 -> 3)
    let r3_gap = make_record(3, &r1.digest, true);
    let res_gap = verify_audit_chain(&[r1.clone(), r3_gap]);
    assert!(!res_gap.valid);
    assert!(res_gap
        .reason
        .as_deref()
        .is_some_and(|r| r.contains("Sequence gap")));

    // Previous digest mismatch on index 1
    let r2_bad_prev = make_record(2, "wrong-prev", true);
    let res_prev = verify_audit_chain(&[r1, r2_bad_prev]);
    assert!(!res_prev.valid);
}
