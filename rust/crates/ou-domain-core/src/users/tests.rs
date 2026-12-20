use super::*;

fn answer(result: Result<(), DomainError>) -> Result<(), String> {
    result.map_err(|e| e.to_string())
}

/// Guesses that raced past the attempt gate together hold distinct slots;
/// one past the budget is refused even when it guessed right.
#[test]
fn a_slot_past_the_budget_is_refused_even_for_the_right_code() {
    assert_eq!(
        answer(judge_attempt(6, 5, true)),
        Err(CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE.to_string())
    );
}

#[test]
fn the_last_slot_is_still_compared() {
    assert_eq!(answer(judge_attempt(5, 5, true)), Ok(()));
    assert_eq!(
        answer(judge_attempt(5, 5, false)),
        Err(CHANNEL_INCORRECT_CODE_MESSAGE.to_string())
    );
}

/// The digest Node's `VerificationCode.hashCode` makes of code 123456 on
/// this row under this secret, worked out with Node's construction
/// (`2:v1` `36:<row>` `6:<code>`, HMAC-SHA256, hex): a code either
/// release sent is checked by the other.
#[test]
fn a_codes_digest_is_the_one_node_keeps() {
    let row = "5e000000-0000-4000-8000-000000000001";
    let node = "cafcc3c007f4be39f1170064b4da2c88064986d28e2ca057e962cbea2f3ebeb6";
    assert_eq!(
        compute_verification_code_digest("a node secret", row, "123456"),
        node
    );
    assert_eq!(
        compute_verification_code_digest("a node secret", &row.to_uppercase(), " 123456 "),
        node
    );
    assert_ne!(
        compute_verification_code_digest("another secret", row, "123456"),
        node
    );
}

/// A Telegram token says when it was issued, to the second, as Node's
/// does; a token of another shape says nothing.
#[test]
fn a_telegram_token_says_when_it_was_issued() {
    let now_ms = 1_767_225_600_789;
    let token = mint_telegram_verification_token(now_ms);
    assert_eq!(token.len(), 52);
    assert_eq!(token.get(..9), Some("00t85s00_"));
    assert_eq!(telegram_token_issued_at_ms(&token), Some(1_767_225_600_000));
    assert_ne!(token, mint_telegram_verification_token(now_ms));

    // Node's own token, minted at 2026-01-01T00:00:00Z.
    let node = concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    assert_eq!(telegram_token_issued_at_ms(node), Some(1_767_225_600_000));
    for other in [
        "first-token",
        "123456",
        concat!("00T85S00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA+"),
        concat!("00000000_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
    ] {
        assert_eq!(telegram_token_issued_at_ms(other), None, "{other}");
    }
    assert_eq!(base36(0), "0");
}
