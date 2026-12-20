use super::*;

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
}
