use std::collections::{HashMap, HashSet};

use super::{evaluate_cost_rows, CostDriver, CostSliceRow, CostWindowMetrics};

fn regressed_slice(
    service_id: &str,
    model: &str,
    op: &str,
    recent_cost: f64,
    baseline_cost: f64,
    recent_calls: u64,
    baseline_calls: u64,
) -> CostSliceRow {
    CostSliceRow {
        service_id: service_id.to_string(),
        model: model.to_string(),
        operation_name: op.to_string(),
        provider: "openai".to_string(),
        recent: CostWindowMetrics {
            call_count: recent_calls,
            conversation_count: 50,
            total_cost_usd: recent_cost,
            total_tokens: 500_000,
            input_tokens: 400_000,
            output_tokens: 100_000,
        },
        baseline_24h: CostWindowMetrics {
            call_count: baseline_calls,
            conversation_count: 50,
            total_cost_usd: baseline_cost,
            total_tokens: 100_000,
            input_tokens: 80_000,
            output_tokens: 20_000,
        },
        baseline_7d: None,
    }
}

#[test]
fn evaluate_cost_rows_tiebreaks_by_driver_multiplier_recent_cost_and_fingerprint() {
    assert_eq!(CostDriver::CostPerCall.as_str(), "cost_per_call");
    assert_eq!(CostDriver::TokensPerCall.as_str(), "tokens_per_call");
    assert_eq!(
        CostDriver::CostPerConversation.as_str(),
        "cost_per_conversation"
    );
    assert_eq!(
        CostDriver::TokensPerConversation.as_str(),
        "tokens_per_conversation"
    );
    assert!(CostDriver::CostPerConversation.is_per_conversation());
    assert!(!CostDriver::CostPerCall.is_per_conversation());

    // Exact same daily increase, driver multiplier, and recent total cost -> fingerprint tiebreaker
    let row_b = regressed_slice("svc-1", "gpt-4o", "z_op", 40.0, 10.0, 100, 100);
    let row_a = regressed_slice("svc-1", "gpt-4o", "a_op", 40.0, 10.0, 100, 100);
    // Same daily increase (delta = 30.0 in 6h -> $120/day), higher multiplier (5x vs 4x)
    let row_higher_mult = regressed_slice("svc-2", "gpt-4o", "m_op", 37.5, 7.5, 100, 100);
    // Same daily increase and same multiplier? No, test a restricted service skipped too.
    let row_restricted = regressed_slice("svc-restricted", "gpt-4o", "r_op", 100.0, 10.0, 100, 100);

    let restricted: HashSet<String> = ["svc-restricted".to_string()].into_iter().collect();
    let findings = evaluate_cost_rows(
        &[row_b, row_a, row_higher_mult, row_restricted],
        &restricted,
        1.0,
        &HashMap::new(),
    );
    assert_eq!(findings.len(), 3);
    assert_eq!(findings[0].row.operation_name, "m_op");
    assert_eq!(findings[1].row.operation_name, "a_op");
    assert_eq!(findings[2].row.operation_name, "z_op");
}
