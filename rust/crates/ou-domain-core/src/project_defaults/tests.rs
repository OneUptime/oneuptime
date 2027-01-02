use super::*;
use ou_security::log_parsers::access_log_format::{
    read_access_log_format, MAX_ACCESS_LOG_FORMAT_LENGTH,
};
use ou_security::log_parsers::client_address_trust::{
    MAX_TRUSTED_PROXIES, MAX_TRUSTED_PROXIES_TEXT_LENGTH,
};
use sqlx::postgres::PgPoolOptions;

/// What `rule` keeps of `text`, given for `column`.
fn kept(
    rule: fn(&mut PgRow) -> Result<(), DbError>,
    column: &str,
    text: &str,
) -> Result<Option<Value>, DbError> {
    let mut row = PgRow::new();
    row.insert(column.to_string(), json!(text));
    rule(&mut row)?;
    Ok(row.get(column).cloned())
}

fn kept_trusted_proxies(text: &str) -> Result<Option<Value>, DbError> {
    kept(
        apply_security_trusted_proxy_rules,
        "securityTrustedProxies",
        text,
    )
}

#[test]
fn ai_daily_limits_refuse_zero_with_enable_ai_guidance() {
    let mut row = PgRow::new();
    row.insert("aiDailyTokenLimit".to_string(), json!(0));
    let err = apply_ai_daily_limit_rules(&mut row, false);
    assert_eq!(
        err,
        Err(DbError::BadData(
            "The daily AI token limit must be a whole number from 1 to 2,000,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.".to_string()
        ))
    );

    let mut spend = PgRow::new();
    spend.insert("aiDailySpendLimitInUSD".to_string(), json!(0));
    let spend_err = apply_ai_daily_limit_rules(&mut spend, true);
    assert_eq!(
        spend_err,
        Err(DbError::BadData(
            "The daily AI spend limit must be a whole number of US dollars from 1 to 1,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.".to_string()
        ))
    );

    let mut bad_str = PgRow::new();
    bad_str.insert("aiDailyTokenLimit".to_string(), json!("abc"));
    assert!(
        apply_ai_daily_limit_rules(&mut bad_str, false).is_err_and(|e| e
            .to_string()
            .contains("To turn OneUptime AI off, use Enable AI."))
    );

    let mut valid = PgRow::new();
    valid.insert("aiDailyTokenLimit".to_string(), json!(100_000));
    valid.insert("aiDailySpendLimitInUSD".to_string(), json!(50));
    assert!(apply_ai_daily_limit_rules(&mut valid, true).is_ok());

    // Self-hosted (billing disabled) refuses spend limit; blank string clears to null; null passes.
    let mut no_billing = PgRow::new();
    no_billing.insert("aiDailySpendLimitInUSD".to_string(), json!(50));
    assert!(apply_ai_daily_limit_rules(&mut no_billing, false)
        .is_err_and(|e| e.to_string().contains("billing is enabled")));

    let mut clear_and_null = PgRow::new();
    clear_and_null.insert("aiDailyTokenLimit".to_string(), json!("   "));
    clear_and_null.insert("aiDailySpendLimitInUSD".to_string(), Value::Null);
    assert!(apply_ai_daily_limit_rules(&mut clear_and_null, false).is_ok());
    assert_eq!(clear_and_null.get("aiDailyTokenLimit"), Some(&Value::Null));

    let mut over_max = PgRow::new();
    over_max.insert("aiDailyTokenLimit".to_string(), json!(2_000_000_001i64));
    assert!(apply_ai_daily_limit_rules(&mut over_max, true).is_err());
}

#[test]
fn coercion_and_comma_formatting_handle_edge_cases() {
    assert_eq!(coerce_i64(&json!(42)), Some(42));
    assert_eq!(coerce_i64(&json!(42.0)), Some(42));
    assert_eq!(coerce_i64(&json!(42.5)), None);
    assert_eq!(coerce_i64(&json!(" -123 ")), Some(-123));
    assert_eq!(coerce_i64(&json!("   ")), None);
    assert_eq!(coerce_i64(&json!("-")), None);
    assert_eq!(coerce_i64(&json!("12a")), None);
    assert_eq!(coerce_i64(&json!(true)), None);

    assert_eq!(coerce_f64(&json!(3.25)), Some(3.25));
    assert_eq!(coerce_f64(&json!(" 10.5 ")), Some(10.5));
    assert_eq!(coerce_f64(&json!("")), None);
    assert_eq!(coerce_f64(&json!("NaN")), None);
    assert_eq!(coerce_f64(&json!("inf")), None);
    assert_eq!(coerce_f64(&json!(false)), None);

    assert_eq!(format_commas(0), "0");
    assert_eq!(format_commas(999), "999");
    assert_eq!(format_commas(1_000), "1,000");
    assert_eq!(format_commas(2_000_000_000), "2,000,000,000");
    assert_eq!(format_commas(-12_345), "-12,345");
}

#[test]
fn apply_new_project_defaults_fills_missing_and_preserves_explicit() {
    let mut row = PgRow::new();
    row.insert("incidentNumberPrefix".to_string(), json!("   "));
    row.insert("alertNumberPrefix".to_string(), json!("CUSTOM-"));
    row.insert("enableSecurityRiskCases".to_string(), json!(false));
    row.insert("requireUniqueNames".to_string(), Value::Null);
    apply_new_project_defaults(&mut row);

    assert_eq!(row.get("incidentNumberPrefix"), Some(&json!("INC-")));
    assert_eq!(row.get("alertNumberPrefix"), Some(&json!("CUSTOM-")));
    assert_eq!(row.get("enableSecurityRiskCases"), Some(&json!(false)));
    assert_eq!(
        row.get("securityTrustPrivateAddresses"),
        Some(&json!(false))
    );
    assert_eq!(row.get("requireUniqueNames"), Some(&json!(true)));
    for col in NEW_PROJECT_AI_DEFAULT_COLUMNS {
        assert_eq!(row.get(*col), Some(&json!(true)), "missing default {col}");
    }
}

#[test]
fn data_residency_and_number_prefix_and_next_number_rules() {
    // Data residency
    let mut row = PgRow::new();
    row.insert("dataResidency".to_string(), Value::Null);
    assert!(apply_data_residency_rules(&mut row, false).is_ok());

    row.insert("dataResidency".to_string(), json!(123));
    assert!(apply_data_residency_rules(&mut row, true).is_err());

    row.insert("dataResidency".to_string(), json!("  "));
    assert!(apply_data_residency_rules(&mut row, false).is_ok());
    assert_eq!(row.get("dataResidency"), Some(&Value::Null));

    row.insert(
        "dataResidency".to_string(),
        json!("a".repeat(MAX_DATA_RESIDENCY_LENGTH + 1)),
    );
    assert!(apply_data_residency_rules(&mut row, true).is_err());

    row.insert("dataResidency".to_string(), json!("eu-west-1"));
    assert!(apply_data_residency_rules(&mut row, false).is_err());
    assert!(apply_data_residency_rules(&mut row, true).is_ok());
    assert_eq!(row.get("dataResidency"), Some(&json!("eu-west-1")));

    // Number prefixes
    let mut p = PgRow::new();
    p.insert("incidentNumberPrefix".to_string(), Value::Null);
    assert!(apply_number_prefix_rules(&mut p).is_ok());

    p.insert("incidentNumberPrefix".to_string(), json!(42));
    assert!(apply_number_prefix_rules(&mut p).is_err());

    p.insert("incidentNumberPrefix".to_string(), json!("   "));
    assert!(apply_number_prefix_rules(&mut p).is_ok());
    assert_eq!(p.get("incidentNumberPrefix"), Some(&Value::Null));

    p.insert(
        "incidentNumberPrefix".to_string(),
        json!("A".repeat(MAX_NUMBER_PREFIX_LENGTH + 1)),
    );
    assert!(apply_number_prefix_rules(&mut p).is_err());

    p.insert("incidentNumberPrefix".to_string(), json!("INC BAD"));
    assert!(apply_number_prefix_rules(&mut p).is_err());

    p.insert("incidentNumberPrefix".to_string(), json!("SEV1"));
    assert!(apply_number_prefix_rules(&mut p).is_err_and(|e| e.to_string().contains("SEV142")));

    p.insert("incidentNumberPrefix".to_string(), json!(" OPS_A/B:C# "));
    assert!(apply_number_prefix_rules(&mut p).is_ok());
    assert_eq!(p.get("incidentNumberPrefix"), Some(&json!("OPS_A/B:C#")));
    assert!(is_allowed_prefix_char('\u{0301}'));

    // Next number starts-at
    let mut n = PgRow::new();
    n.insert("incidentNumbersStartAt".to_string(), Value::Null);
    assert!(apply_next_number_rules(&mut n).is_ok());

    n.insert("incidentNumbersStartAt".to_string(), json!(" "));
    assert!(apply_next_number_rules(&mut n).is_ok());
    assert_eq!(n.get("incidentNumbersStartAt"), Some(&Value::Null));

    n.insert("incidentNumbersStartAt".to_string(), json!("not-a-num"));
    assert!(apply_next_number_rules(&mut n).is_err());

    n.insert("incidentNumbersStartAt".to_string(), json!(0));
    assert!(apply_next_number_rules(&mut n).is_err());

    n.insert(
        "incidentNumbersStartAt".to_string(),
        json!(MAX_NEXT_NUMBER + 1),
    );
    assert!(apply_next_number_rules(&mut n).is_err());

    n.insert("incidentNumbersStartAt".to_string(), json!("1000"));
    assert!(apply_next_number_rules(&mut n).is_ok());
    assert_eq!(n.get("incidentNumbersStartAt"), Some(&json!(1000)));
}

/// A prefix is kept trimmed, a blank one is none, and any other says what is wrong with it.
#[test]
fn a_number_prefix_is_kept_or_says_what_is_wrong() {
    let too_long = "Use 20 characters or fewer.";
    let character = "Use only letters, numbers and - _ . / : # (no spaces).";
    let digit = "End with a letter or a symbol such as -. A digit at the end runs into the number: SEV1 would make SEV142.";
    for (typed, kept) in [
        (" INC- ", Ok(json!("INC-"))),
        ("   ", Ok(Value::Null)),
        (
            "\u{dc}n\u{ef}c\u{f8}d\u{e9}_.:#/-",
            Ok(json!("\u{dc}n\u{ef}c\u{f8}d\u{e9}_.:#/-")),
        ),
        ("ABCDEFGHIJKLMNOPQRST", Ok(json!("ABCDEFGHIJKLMNOPQRST"))),
        ("ABCDEFGHIJKLMNOPQRSTU", Err(too_long)),
        ("IN C", Err(character)),
        ("*INC*", Err(character)),
        ("SEV1", Err(digit)),
        ("1-", Ok(json!("1-"))),
    ] {
        for (column, title, _) in NUMBER_PREFIX_COLUMNS {
            let mut row = PgRow::new();
            row.insert((*column).to_string(), json!(typed));
            let answer = apply_number_prefix_rules(&mut row);
            match &kept {
                Ok(kept) => {
                    assert!(answer.is_ok(), "{typed}");
                    assert_eq!(row.get(*column), Some(kept), "{typed}");
                }
                Err(why) => assert_eq!(
                    answer.map_err(|error| error.to_string()),
                    Err(DbError::BadData(format!("{title}: {why}")).to_string()),
                    "{typed}"
                ),
            }
        }
    }
}

#[test]
fn ai_run_limits_telemetry_budget_retention_and_ai_context_rules() {
    // AI run limits
    let mut r = PgRow::new();
    r.insert("aiRunMaxModelCalls".to_string(), Value::Null);
    r.insert("aiRunMaxToolCalls".to_string(), json!(" "));
    r.insert("aiRunMaxTokens".to_string(), json!("5000"));
    r.insert("aiRunTimeLimitInMinutes".to_string(), json!(30));
    r.insert("aiRunCommandTimeLimitInMinutes".to_string(), json!(15));
    assert!(apply_ai_run_limit_rules(&mut r).is_ok());
    assert_eq!(r.get("aiRunMaxToolCalls"), Some(&Value::Null));
    assert_eq!(r.get("aiRunMaxTokens"), Some(&json!(5000)));

    let mut bad_time = PgRow::new();
    bad_time.insert("aiRunTimeLimitInMinutes".to_string(), json!("bad"));
    assert!(apply_ai_run_limit_rules(&mut bad_time)
        .is_err_and(|e| e.to_string().contains("Leave it empty for the default.")));

    let mut bad_tokens = PgRow::new();
    bad_tokens.insert("aiRunMaxTokens".to_string(), json!(500));
    assert!(apply_ai_run_limit_rules(&mut bad_tokens)
        .is_err_and(|e| e.to_string().contains("Leave it empty for no limit.")));

    // Telemetry ingestion budget
    let mut tb = PgRow::new();
    let over_col = TELEMETRY_BUDGET_OVERRIDE_COLUMNS[0];
    let share_col = TELEMETRY_BUDGET_PROJECT_SHARE_COLUMNS[0];
    tb.insert(over_col.to_string(), Value::Null);
    tb.insert(share_col.to_string(), Value::Null);
    assert!(apply_telemetry_ingestion_budget_rules(&mut tb).is_ok());

    tb.insert(over_col.to_string(), json!(" "));
    tb.insert(share_col.to_string(), json!(" "));
    assert!(apply_telemetry_ingestion_budget_rules(&mut tb).is_ok());
    assert_eq!(tb.get(over_col), Some(&Value::Null));
    assert_eq!(tb.get(share_col), Some(&Value::Null));

    tb.insert(over_col.to_string(), json!("bad"));
    assert!(apply_telemetry_ingestion_budget_rules(&mut tb).is_err());

    tb.insert(over_col.to_string(), json!(-1.0));
    assert!(apply_telemetry_ingestion_budget_rules(&mut tb).is_err());

    tb.insert(over_col.to_string(), json!(0.0));
    tb.insert(share_col.to_string(), json!("bad"));
    assert!(apply_telemetry_ingestion_budget_rules(&mut tb).is_err());

    tb.insert(share_col.to_string(), json!(0.0));
    assert!(apply_telemetry_ingestion_budget_rules(&mut tb).is_err());

    tb.insert(share_col.to_string(), json!(12.5));
    assert!(apply_telemetry_ingestion_budget_rules(&mut tb).is_ok());
    assert_eq!(tb.get(share_col), Some(&json!(12.5)));

    // Neither takes a number that could not be read back: the limits of a project are read together.
    for col in [over_col, share_col] {
        for (typed, is_taken) in [(1_000_000.0, true), (1_000_000.1, false), (f64::MAX, false)] {
            let mut tb = PgRow::new();
            tb.insert(col.to_string(), json!(typed));
            let taken = apply_telemetry_ingestion_budget_rules(&mut tb);
            assert_eq!(taken.is_ok(), is_taken, "{col}: {typed}");
        }
    }

    // AI context
    let mut ctx = PgRow::new();
    ctx.insert("aiContext".to_string(), Value::Null);
    assert!(apply_ai_context_rules(&mut ctx).is_ok());

    ctx.insert("aiContext".to_string(), json!(123));
    assert!(apply_ai_context_rules(&mut ctx).is_err());

    ctx.insert("aiContext".to_string(), json!("   "));
    assert!(apply_ai_context_rules(&mut ctx).is_ok());
    assert_eq!(ctx.get("aiContext"), Some(&Value::Null));

    ctx.insert(
        "aiContext".to_string(),
        json!("x".repeat(MAX_AI_CONTEXT_CHARACTERS + 1)),
    );
    assert!(apply_ai_context_rules(&mut ctx).is_err());

    ctx.insert("aiContext".to_string(), json!("Production payment cluster"));
    assert!(apply_ai_context_rules(&mut ctx).is_ok());
}

#[test]
fn security_risk_auto_response_ai_hold_and_trusted_proxy_rules() {
    // Risk threshold
    let mut risk = PgRow::new();
    risk.insert("securityRiskCaseThreshold".to_string(), json!("bad"));
    assert!(apply_security_risk_rules(&mut risk).is_err());
    risk.insert("securityRiskCaseThreshold".to_string(), json!(0));
    assert!(apply_security_risk_rules(&mut risk).is_err());
    risk.insert("securityRiskCaseThreshold".to_string(), json!(75));
    assert!(apply_security_risk_rules(&mut risk).is_ok());
    assert_eq!(risk.get("securityRiskCaseThreshold"), Some(&json!(75)));

    // Automatic response limit
    let mut lim = PgRow::new();
    lim.insert(
        "securityAutomaticResponseMaxBlocksPerHour".to_string(),
        json!("bad"),
    );
    assert!(apply_security_automatic_response_limit_rules(&mut lim).is_err());
    lim.insert(
        "securityAutomaticResponseMaxBlocksPerHour".to_string(),
        json!(501),
    );
    assert!(apply_security_automatic_response_limit_rules(&mut lim).is_err());
    lim.insert(
        "securityAutomaticResponseMaxBlocksPerHour".to_string(),
        json!(25),
    );
    assert!(apply_security_automatic_response_limit_rules(&mut lim).is_ok());

    // Security case AI hold
    let mut hold = PgRow::new();
    hold.insert(
        "securityCaseAiHoldBelowPriorityId".to_string(),
        json!(Uuid::new_v4().to_string()),
    );
    assert!(apply_security_case_ai_hold_rules(&mut hold, true).is_err());
    assert!(apply_security_case_ai_hold_rules(&mut hold, false).is_ok());

    hold.insert("securityCaseAiHoldMinutes".to_string(), json!("nope"));
    assert!(apply_security_case_ai_hold_rules(&mut hold, false).is_err());
    hold.insert("securityCaseAiHoldMinutes".to_string(), json!(99_999));
    assert!(apply_security_case_ai_hold_rules(&mut hold, false).is_err());
    hold.insert("securityCaseAiHoldMinutes".to_string(), json!(15));
    assert!(apply_security_case_ai_hold_rules(&mut hold, false).is_ok());

    // One entry of Trusted Proxies, as it is kept or refused
    for (entry, written) in [
        ("203.0.113.7", "203.0.113.7"),
        ("203.0.113.7/24", "203.0.113.0/24"),
        ("2001:db8::1/32", "2001:db8::/32"),
    ] {
        assert_eq!(
            kept_trusted_proxies(entry),
            Ok(Some(json!(written))),
            "{entry}"
        );
    }
    for (entry, refusal) in [
        ("10.0.0.1/0", "0.0.0.0/0 covers too much"),
        ("2001:db8::1/0", "::/0 covers too much"),
        (
            "203.0.113.7/33",
            "\"203.0.113.7/33\" is not an IP address or a range",
        ),
        (
            "2001:db8::1/129",
            "\"2001:db8::1/129\" is not an IP address or a range",
        ),
        ("not-an-ip", "\"not-an-ip\" is not an IP address or a range"),
    ] {
        assert!(
            kept_trusted_proxies(entry).is_err_and(|error| error.to_string().contains(refusal)),
            "{entry}"
        );
    }

    // Trusted proxy field rules
    let mut tp = PgRow::new();
    tp.insert("securityTrustedProxies".to_string(), Value::Null);
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_ok());

    tp.insert("securityTrustedProxies".to_string(), json!(123));
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_err());

    tp.insert(
        "securityTrustedProxies".to_string(),
        json!("a".repeat(MAX_TRUSTED_PROXIES_TEXT_LENGTH + 1)),
    );
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_err());

    tp.insert("securityTrustedProxies".to_string(), json!("a".repeat(80)));
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_err_and(|e| e.to_string().contains('…')));

    tp.insert("securityTrustedProxies".to_string(), json!("bad-entry"));
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_err());

    tp.insert("securityTrustedProxies".to_string(), json!("10.0.0.0/4"));
    assert!(apply_security_trusted_proxy_rules(&mut tp)
        .is_err_and(|e| e.to_string().contains("covers too much")));

    let too_many: String = (0..=MAX_TRUSTED_PROXIES)
        .map(|i| format!("10.0.{}.{}", i / 256, i % 256))
        .collect::<Vec<_>>()
        .join("\n");
    tp.insert("securityTrustedProxies".to_string(), json!(too_many));
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_err());

    tp.insert(
        "securityTrustedProxies".to_string(),
        json!("# only comment\n  "),
    );
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_ok());
    assert_eq!(tp.get("securityTrustedProxies"), Some(&Value::Null));

    tp.insert(
        "securityTrustedProxies".to_string(),
        json!("203.0.113.7, 203.0.113.7 # dup\n203.0.113.9/24"),
    );
    assert!(apply_security_trusted_proxy_rules(&mut tp).is_ok());
    assert_eq!(
        tp.get("securityTrustedProxies"),
        Some(&json!("203.0.113.7\n203.0.113.0/24"))
    );
}

/// The server read Trusted Proxies by rules of its own, and refused what its form had taken.
#[test]
fn trusted_proxies_are_read_as_the_scans_read_them() {
    for (text, written) in [
        (
            "203.0.113.7 203.0.113.8;198.51.100.0/24\t192.0.2.1",
            "203.0.113.7\n203.0.113.8\n198.51.100.0/24\n192.0.2.1",
        ),
        // Nobody's on the internet, so never too broad to be a proxy's.
        ("fc00::/7, fe80::/10", "fc00::/7\nfe80::/10"),
        // One address, written in two ways.
        ("::ffff:203.0.113.7 203.0.113.7", "203.0.113.7"),
    ] {
        assert_eq!(
            kept_trusted_proxies(text),
            Ok(Some(json!(written))),
            "{text}"
        );
    }
}

/// A format was saved that no line can be read by, and one refused that can.
#[test]
fn an_access_log_format_is_kept_exactly_when_a_line_can_be_read_by_it() {
    let kept_format = |text: &str| {
        kept(
            apply_security_access_log_format_rules,
            "securityAccessLogFormat",
            text,
        )
    };
    for format in [
        "log_format main '${remote_addr} - \"$request\" $status';",
        // Without quotes around it, an apostrophe opens none.
        "$remote_addr the client's request \"$request\" $status",
    ] {
        assert!(
            read_access_log_format(format).is_ok_and(|read| read.is_some()),
            "{format}"
        );
        assert_eq!(
            kept_format(&format!("  {format}\n")),
            Ok(Some(json!(format))),
            "{format}"
        );
    }
    for (format, refusal) in [
        (
            "log_format main '$remote_addr $http_x_forwarded_for$http_user_agent';",
            "OneUptime can't tell where $http_x_forwarded_for ends in your log format. Put it in quotes, as \"$http_x_forwarded_for\".",
        ),
        (
            "log_format main '$remote_addr$http_user_agent \"$request\"';",
            "OneUptime can't tell where $remote_addr ends in your log format. Put it in quotes, as \"$remote_addr\".",
        ),
        (
            "# $remote_addr is the load balancer's\nlog_format main '$status $request';",
            "Your log format must log the address that connected, $remote_addr, so OneUptime can tell whether it was a proxy you trust.",
        ),
    ] {
        assert_eq!(
            kept_format(format),
            Err(DbError::BadData(refusal.to_string())),
            "{format}"
        );
    }
}

#[test]
fn access_log_format_topology_retention_table_columns_ladder_and_call_template_rules() {
    // Access log format
    let mut lf = PgRow::new();
    lf.insert("securityAccessLogFormat".to_string(), Value::Null);
    assert!(apply_security_access_log_format_rules(&mut lf).is_ok());
    lf.insert("securityAccessLogFormat".to_string(), json!(9));
    assert!(apply_security_access_log_format_rules(&mut lf).is_err());
    lf.insert("securityAccessLogFormat".to_string(), json!("   "));
    assert!(apply_security_access_log_format_rules(&mut lf).is_ok());
    assert_eq!(lf.get("securityAccessLogFormat"), Some(&Value::Null));
    lf.insert(
        "securityAccessLogFormat".to_string(),
        json!("$".repeat(MAX_ACCESS_LOG_FORMAT_LENGTH + 1)),
    );
    assert!(apply_security_access_log_format_rules(&mut lf).is_err());
    // As long as the parser reads one (#18799), its characters counted as JavaScript does.
    let named = "$remote_addr ";
    let longest = format!(
        "{named}{}",
        "\u{00e9}".repeat(MAX_ACCESS_LOG_FORMAT_LENGTH - named.len())
    );
    lf.insert("securityAccessLogFormat".to_string(), json!(longest));
    assert!(apply_security_access_log_format_rules(&mut lf).is_ok());
    lf.insert(
        "securityAccessLogFormat".to_string(),
        json!("option httplog %ci %ST"),
    );
    assert!(apply_security_access_log_format_rules(&mut lf)
        .is_err_and(|e| e.to_string().contains("HAProxy")));
    lf.insert(
        "securityAccessLogFormat".to_string(),
        json!("'$remote_addr unclosed"),
    );
    assert!(apply_security_access_log_format_rules(&mut lf)
        .is_err_and(|e| e.to_string().contains("never closes")));
    lf.insert("securityAccessLogFormat".to_string(), json!("no vars here"));
    assert!(apply_security_access_log_format_rules(&mut lf)
        .is_err_and(|e| e.to_string().contains("names no field")));
    lf.insert(
        "securityAccessLogFormat".to_string(),
        json!("'$status $request'"),
    );
    assert!(apply_security_access_log_format_rules(&mut lf)
        .is_err_and(|e| e.to_string().contains("$remote_addr")));
    lf.insert(
        "securityAccessLogFormat".to_string(),
        json!("# comment\nlog_format main '$remote_addr - \\\"$request\\\" $status';"),
    );
    assert!(apply_security_access_log_format_rules(&mut lf).is_ok());

    // Network topology layout
    let mut topo = PgRow::new();
    topo.insert("defaultNetworkTopologyLayout".to_string(), Value::Null);
    assert!(apply_default_network_topology_layout_rules(&mut topo).is_ok());
    topo.insert("defaultNetworkTopologyLayout".to_string(), json!(5));
    assert!(apply_default_network_topology_layout_rules(&mut topo).is_err());
    topo.insert("defaultNetworkTopologyLayout".to_string(), json!("  "));
    assert!(apply_default_network_topology_layout_rules(&mut topo).is_ok());
    assert_eq!(topo.get("defaultNetworkTopologyLayout"), Some(&Value::Null));
    topo.insert("defaultNetworkTopologyLayout".to_string(), json!("invalid"));
    assert!(apply_default_network_topology_layout_rules(&mut topo).is_err());
    topo.insert(
        "defaultNetworkTopologyLayout".to_string(),
        json!(NETWORK_TOPOLOGY_LAYOUTS[0]),
    );
    assert!(apply_default_network_topology_layout_rules(&mut topo).is_ok());

    // Discovered device retention
    let mut dev = PgRow::new();
    dev.insert("discoveredDeviceRetentionInDays".to_string(), json!("x"));
    assert!(apply_discovered_device_retention_rules(&mut dev).is_err());
    dev.insert("discoveredDeviceRetentionInDays".to_string(), json!(15));
    assert!(apply_discovered_device_retention_rules(&mut dev).is_err());
    dev.insert("discoveredDeviceRetentionInDays".to_string(), json!(0));
    assert!(apply_discovered_device_retention_rules(&mut dev).is_ok());
    dev.insert("discoveredDeviceRetentionInDays".to_string(), json!(30));
    assert!(apply_discovered_device_retention_rules(&mut dev).is_ok());

    // How many on-call SMS messages and calls one person gets
    for (column, value, kept) in [
        ("onCallSmsLimit", json!("12"), Some(json!(12))),
        ("onCallSmsLimit", json!(100), Some(json!(100))),
        ("onCallSmsLimit", json!(101), None),
        ("onCallPhoneCallLimit", json!(1), Some(json!(1))),
        ("onCallPhoneCallLimit", json!(0), None),
        ("onCallPhoneCallLimit", json!(2.5), None),
        ("onCallLimitMinutes", json!(30), Some(json!(30))),
        ("onCallLimitMinutes", json!(31), None),
        ("onCallLimitMinutes", Value::Null, None),
        (
            "onCallLimitExemptSeverityIds",
            Value::Null,
            Some(Value::Null),
        ),
        ("onCallLimitExemptSeverityIds", json!([]), Some(json!([]))),
        ("onCallLimitExemptSeverityIds", json!("all"), None),
        ("onCallLimitExemptSeverityIds", json!(["none"]), None),
    ] {
        let mut limit = PgRow::from_iter([(column.to_string(), value.clone())]);
        let checked = apply_on_call_message_limit_rules(&mut limit);
        assert_eq!(checked.is_ok(), kept.is_some(), "{column}: {value}");
        if let Some(kept) = kept {
            assert_eq!(limit.get(column), Some(&kept), "{column}: {value}");
        }
    }
    let severity = Uuid::new_v4().to_string();
    let mut chosen = PgRow::from_iter([(
        "onCallLimitExemptSeverityIds".to_string(),
        json!([severity.to_uppercase(), severity]),
    )]);
    assert!(apply_on_call_message_limit_rules(&mut chosen).is_ok());
    assert_eq!(
        chosen.get("onCallLimitExemptSeverityIds"),
        Some(&json!([severity]))
    );
    let too_many: Vec<String> = (0..=MOST_SEVERITIES_LET_THROUGH)
        .map(|_| Uuid::new_v4().to_string())
        .collect();
    chosen.insert("onCallLimitExemptSeverityIds".to_string(), json!(too_many));
    assert!(apply_on_call_message_limit_rules(&mut chosen).is_err());

    // Resolved record retention + postmortem statuses
    let mut rr = PgRow::new();
    rr.insert(
        "keepIncidentsInPostmortemStatusIds".to_string(),
        json!("bad"),
    );
    assert!(apply_resolved_record_retention_rules(&mut rr).is_err());
    rr.insert("keepIncidentsInPostmortemStatusIds".to_string(), json!([]));
    assert!(apply_resolved_record_retention_rules(&mut rr).is_err());
    let too_many_ids: Vec<Value> = (0..=MAX_KEPT_POSTMORTEM_STATUSES)
        .map(|_| json!(Uuid::new_v4().to_string()))
        .collect();
    rr.insert(
        "keepIncidentsInPostmortemStatusIds".to_string(),
        Value::Array(too_many_ids),
    );
    assert!(apply_resolved_record_retention_rules(&mut rr).is_err());
    rr.insert(
        "keepIncidentsInPostmortemStatusIds".to_string(),
        json!([123]),
    );
    assert!(apply_resolved_record_retention_rules(&mut rr).is_err());
    rr.insert(
        "keepIncidentsInPostmortemStatusIds".to_string(),
        json!(["not-a-uuid"]),
    );
    assert!(apply_resolved_record_retention_rules(&mut rr).is_err());
    let id1 = Uuid::new_v4().to_string();
    rr.insert(
        "keepIncidentsInPostmortemStatusIds".to_string(),
        json!([id1.to_uppercase(), id1.clone()]),
    );
    rr.insert("incidentRetentionInDays".to_string(), json!("bad"));
    assert!(apply_resolved_record_retention_rules(&mut rr).is_err());
    rr.insert("incidentRetentionInDays".to_string(), json!(45));
    assert!(apply_resolved_record_retention_rules(&mut rr).is_err());
    rr.insert("incidentRetentionInDays".to_string(), json!(90));
    rr.insert("alertRetentionInDays".to_string(), json!(0));
    assert!(apply_resolved_record_retention_rules(&mut rr).is_ok());
    assert_eq!(
        rr.get("keepIncidentsInPostmortemStatusIds"),
        Some(&json!([id1]))
    );

    // Default table columns
    let mut tc = PgRow::new();
    tc.insert("defaultTableColumns".to_string(), Value::Null);
    assert!(apply_default_table_columns_rules(&mut tc).is_ok());
    tc.insert("defaultTableColumns".to_string(), json!("bad"));
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    let mut huge_tables = Map::new();
    for i in 0..=MAX_DEFAULT_TABLE_COLUMNS_TABLES {
        huge_tables.insert(format!("t{i}"), json!({ "order": ["a"] }));
    }
    tc.insert(
        "defaultTableColumns".to_string(),
        Value::Object(huge_tables),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "": { "order": [] } }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "incidents": "bad" }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "incidents": { "order": "bad" } }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    let too_many_cols: Vec<Value> = (0..=MAX_TABLE_LAYOUT_COLUMN_IDS)
        .map(|i| json!(format!("c{i}")))
        .collect();
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "incidents": { "order": too_many_cols } }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "incidents": { "order": [1] } }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "incidents": { "order": [""] } }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_err());
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "incidents": { "order": [], "hidden": [] } }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_ok());
    assert_eq!(tc.get("defaultTableColumns"), Some(&Value::Null));
    tc.insert(
        "defaultTableColumns".to_string(),
        json!({ "incidents": { "order": ["title", "title", "state"], "hidden": ["id"] } }),
    );
    assert!(apply_default_table_columns_rules(&mut tc).is_ok());
    assert_eq!(
        tc.get("defaultTableColumns"),
        Some(&json!({ "incidents": { "order": ["title", "state"], "hidden": ["id"] } }))
    );

    // Default paging ladder
    let mut pl = PgRow::new();
    pl.insert("defaultPagingLadder".to_string(), Value::Null);
    assert!(apply_default_paging_ladder_rules(&mut pl).is_ok());
    pl.insert("defaultPagingLadder".to_string(), json!("bad"));
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    let too_many_steps: Vec<Value> = (0..=MAX_PAGING_LADDER_DEFAULT_STEPS)
        .map(|i| json!({ "channel": "Push", "notifyAfterMinutes": i }))
        .collect();
    pl.insert(
        "defaultPagingLadder".to_string(),
        Value::Array(too_many_steps),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert("defaultPagingLadder".to_string(), json!(["not-obj"]));
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert(
        "defaultPagingLadder".to_string(),
        json!([{ "channel": "Fax", "notifyAfterMinutes": 0 }]),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert(
        "defaultPagingLadder".to_string(),
        json!([{ "channel": "Push", "notifyAfterMinutes": 2000 }]),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert(
        "defaultPagingLadder".to_string(),
        json!([{ "channel": "Push", "notifyAfterMinutes": 0, "pushNotificationLevel": "Loud" }]),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert(
        "defaultPagingLadder".to_string(),
        json!([{ "channel": "Push", "notifyAfterMinutes": 0, "repeatEveryMinutes": "x" }]),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert(
        "defaultPagingLadder".to_string(),
        json!([{ "channel": "Push", "notifyAfterMinutes": 0, "repeatEveryMinutes": 7 }]),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert(
        "defaultPagingLadder".to_string(),
        json!([{ "channel": "Email", "notifyAfterMinutes": 0, "repeatEveryMinutes": 5 }]),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_err());
    pl.insert("defaultPagingLadder".to_string(), json!([]));
    assert!(apply_default_paging_ladder_rules(&mut pl).is_ok());
    assert_eq!(pl.get("defaultPagingLadder"), Some(&Value::Null));
    pl.insert(
        "defaultPagingLadder".to_string(),
        json!([
            { "channel": "Email", "notifyAfterMinutes": 5, "repeatEveryMinutes": 0 },
            { "channel": "Push", "notifyAfterMinutes": 0, "pushNotificationLevel": "Critical", "repeatEveryMinutes": 5 },
            { "channel": "Push", "notifyAfterMinutes": 0, "pushNotificationLevel": "Standard" }
        ]),
    );
    assert!(apply_default_paging_ladder_rules(&mut pl).is_ok());
    assert_eq!(
        pl.get("defaultPagingLadder"),
        Some(&json!([
            { "channel": "Push", "notifyAfterMinutes": 0, "pushNotificationLevel": "Critical", "repeatEveryMinutes": 5 },
            { "channel": "Email", "notifyAfterMinutes": 5 }
        ]))
    );

    // Audit log retention
    let mut al = PgRow::new();
    al.insert("auditLogsRetentionInDays".to_string(), json!("bad"));
    assert!(apply_audit_log_retention_rules(&mut al).is_err());
    al.insert("auditLogsRetentionInDays".to_string(), json!(0));
    assert!(apply_audit_log_retention_rules(&mut al).is_err());
    al.insert("auditLogsRetentionInDays".to_string(), json!(90));
    assert!(apply_audit_log_retention_rules(&mut al).is_ok());

    // Call message template
    let mut cm = PgRow::new();
    cm.insert("callMessageTemplate".to_string(), Value::Null);
    assert!(apply_call_message_template_rules(&mut cm).is_ok());
    cm.insert("callMessageTemplate".to_string(), json!(42));
    assert!(apply_call_message_template_rules(&mut cm).is_err());
    cm.insert("callMessageTemplate".to_string(), json!("  "));
    assert!(apply_call_message_template_rules(&mut cm).is_ok());
    assert_eq!(cm.get("callMessageTemplate"), Some(&Value::Null));
    cm.insert(
        "callMessageTemplate".to_string(),
        json!("a".repeat(CALL_MESSAGE_TEMPLATE_MAX_LENGTH + 1)),
    );
    assert!(apply_call_message_template_rules(&mut cm).is_err());
    cm.insert(
        "callMessageTemplate".to_string(),
        json!("Alert: {{notAVar}}"),
    );
    assert!(apply_call_message_template_rules(&mut cm).is_err());
    cm.insert(
        "callMessageTemplate".to_string(),
        json!(" {{title}} {{unclosed"),
    );
    assert!(apply_call_message_template_rules(&mut cm).is_ok());
    assert_eq!(
        cm.get("callMessageTemplate"),
        Some(&json!("{{title}} {{unclosed"))
    );

    // Full validate_project_settings entry point
    let mut full = PgRow::new();
    apply_new_project_defaults(&mut full);
    assert!(validate_project_settings(&mut full, true, true).is_ok());
}

#[tokio::test]
async fn open_state_queries_propagate_database_errors_instead_of_returning_empty(
) -> Result<(), Box<dyn std::error::Error>> {
    let pool =
        PgPoolOptions::new().connect_lazy("postgres://postgres:postgres@127.0.0.1:1/test")?;
    pool.close().await;
    let project_id = Uuid::new_v4();

    assert!(open_incident_state_ids(&pool, project_id).await.is_err());
    assert!(open_alert_state_ids(&pool, project_id).await.is_err());
    assert!(open_scheduled_maintenance_state_ids(&pool, project_id)
        .await
        .is_err());
    Ok(())
}

#[test]
fn the_days_a_project_keeps_telemetry_are_whole_and_within_what_is_allowed() {
    let most = "maxTelemetryRetentionInDays";
    let default = "defaultTelemetryRetentionInDays";
    let saved = |column: &str, days: &Value| {
        let mut data = PgRow::from_iter([(column.to_string(), days.clone())]);
        apply_telemetry_retention_days_rules(&mut data)
            .map(|()| data[column].clone())
            .map_err(|refused| refused.to_string().replace('\u{a0}', " "))
    };
    for column in [most, default] {
        for (given, kept) in [
            (json!(1), json!(1)),
            (json!(90.0), json!(90)),
            (json!(" 90 "), json!(90)),
            (json!(3650), json!(3650)),
            (json!(" "), Value::Null),
            (Value::Null, Value::Null),
        ] {
            assert_eq!(saved(column, &given), Ok(kept), "{column}: {given}");
        }
    }
    // No limit on this project, as the form says it.
    assert_eq!(saved(most, &json!(0)), Ok(json!(0)));

    for (column, given, why) in [
        (most, json!("nope"), "Maximum Telemetry Retention (Days) must be a whole number of days."),
        (most, json!(7.5), "Maximum Telemetry Retention (Days) must be a whole number of days."),
        (most, json!(-1), "Maximum Telemetry Retention (Days) must be 0 or more days. Use 0 for no limit, or leave it empty for the server maximum."),
        (most, json!(3651), "Maximum Telemetry Retention (Days) can be at most 3,650 days."),
        (default, json!(true), "Default Telemetry Retention (Days) must be a whole number of days."),
        (default, json!(0), "Default Telemetry Retention (Days) must be at least 1 day. Leave it empty for 15 days."),
        (default, json!(-7), "Default Telemetry Retention (Days) must be at least 1 day. Leave it empty for 15 days."),
        (default, json!(3651), "Default Telemetry Retention (Days) can be at most 3,650 days."),
    ] {
        assert_eq!(saved(column, &given), Err(why.to_string()), "{column}: {given}");
    }

    let by_type = "telemetryRetentionConfig";
    for config in [
        json!({ "logs": { "default": 3650, "bySeverity": { "Error": 3650 } } }),
        json!({ "logs": { "default": 0 }, "metrics": { "default": null }, "traces": {} }),
        json!({}),
        Value::Null,
    ] {
        assert_eq!(saved(by_type, &config), Ok(config.clone()), "{config}");
    }
    for (config, what) in [
        (
            json!({ "metrics": { "default": 1_000_000_000 } }),
            "Metrics retention",
        ),
        (
            json!({ "profiles": { "default": 3651 } }),
            "Profiles retention",
        ),
        (
            json!({ "logs": { "default": 7, "bySeverity": { "Error": 3651 } } }),
            "Logs (Error) retention",
        ),
        (
            json!({ "traces": { "byStatus": { "2": i64::MAX } } }),
            "Traces (Error) retention",
        ),
    ] {
        let why = format!("{what} can be at most 3,650 days.");
        assert_eq!(saved(by_type, &config), Err(why), "{config}");
    }
}
