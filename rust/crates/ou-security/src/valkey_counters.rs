//! Rate-limit counters, distinct-value sets and one-time claims on Valkey, kept as Node
//! keeps them, so Node's replicas and these count under one key together:
//!
//! - a counter is an integer string: incremented atomically (`INCRBY` + `EXPIRE`
//!   when no expiry is set yet, in a single Lua script) so a disconnect can never
//!   leave a no-TTL key and subsequent increments never slide a window forward
//!   (`ClientRateLimitCounter.increment`, `FormFileAllowance.reserve`); read with `GET`;
//!   given back atomically with `DECRBY` + `EXPIRE` when no expiry is set (`uncountFixed`);
//! - the different values a client presented are a set, checked and added in one step by
//!   `DIFFERENT_VALUES_SCRIPT` (`countDifferent`);
//! - a claim is `SET key value EX ttl NX` (`GlobalCache.setStringIfNotExists`).
//!
//! While the client is not connected, each answers at once that the store is unavailable,
//! sending nothing, as Node's limiters answer when `Redis.isConnected()` is false.

use crate::rate_limit::{DistinctRefusal, RateLimitStoreError};
use fred::clients::Client;
use fred::interfaces::{ClientLike, KeysInterface, LuaInterface};
use fred::types::{Expiration, SetOptions, Value};

/// Atomically adds `ARGV[1]` to `KEYS[1]` (`INCRBY`) and sets its expiry in
/// seconds (`EXPIRE`) only when the key has no expiry yet (`TTL < 0`), so a
/// disconnect can never leave a counter without an expiry and subsequent
/// increments never extend the fixed window.
const INCREMENT_COUNTER_SCRIPT: &str = concat!(
    "local count = redis.call('INCRBY', KEYS[1], ARGV[1])\n",
    "if redis.call('TTL', KEYS[1]) < 0 then\n",
    "  redis.call('EXPIRE', KEYS[1], ARGV[2])\n",
    "end\n",
    "return count",
);

/// Atomically subtracts `ARGV[1]` from `KEYS[1]` (`DECRBY`) and sets its expiry
/// in seconds (`EXPIRE`) only when the key has no expiry yet (`TTL < 0`, e.g.
/// when Valkey lost the key before rollback), so it is never left behind
/// without an expiry.
const DECREMENT_COUNTER_SCRIPT: &str = concat!(
    "local count = redis.call('DECRBY', KEYS[1], ARGV[1])\n",
    "if redis.call('TTL', KEYS[1]) < 0 then\n",
    "  redis.call('EXPIRE', KEYS[1], ARGV[2])\n",
    "end\n",
    "return count",
);

/// `ClientRateLimitCounter`'s `DIFFERENT_VALUES_SCRIPT`, line for line.
///
/// `KEYS[1]`: the set of the different values one address presented in a window;
/// `KEYS[2]`, for an IPv6 address, the set of its `/64`. `ARGV[1]`: the value to add, or
/// `""` to add nothing; `ARGV[2]` and `ARGV[3]`: how many different values the address,
/// and the addresses of its `/64` together, may present; `ARGV[4]`: a set's lifetime in
/// seconds, given only by the request that made it. Answers `{refusedBy, wentOver}`.
const DIFFERENT_VALUES_SCRIPT: &str = concat!(
    "if #KEYS > 1 and redis.call('SCARD', KEYS[2]) > tonumber(ARGV[3]) then\n",
    "  return {2, 0}\n",
    "end\n",
    "if redis.call('SCARD', KEYS[1]) > tonumber(ARGV[2]) then\n",
    "  return {1, 0}\n",
    "end\n",
    "if ARGV[1] == '' then\n",
    "  return {0, 0}\n",
    "end\n",
    "for index, key in ipairs(KEYS) do\n",
    "  redis.call('SADD', key, ARGV[1])\n",
    "  if redis.call('TTL', key) < 0 then\n",
    "    redis.call('EXPIRE', key, tonumber(ARGV[4]))\n",
    "  end\n",
    "  if redis.call('SCARD', key) > tonumber(ARGV[index + 1]) then\n",
    "    return {index, 1}\n",
    "  end\n",
    "end\n",
    "return {0, 0}",
);

/// What `countDifferent` throws for an empty value.
const EMPTY_DIFFERENT_VALUE: &str = "An empty value cannot be counted as a different one";

/// What `countDifferent` throws for an answer its script never gives.
const UNEXPECTED_DIFFERENT_VALUES_ANSWER: &str =
    "The different values counter answered something else";

/// What `ClientRateLimitCounter.read` throws for a counter that holds no number.
const NON_NUMERIC_COUNTER: &str = "Rate limit counter holds a non-numeric value";

/// Why nothing was counted while the client is not connected.
const NOT_CONNECTED: &str = "Valkey is not connected";

impl From<fred::error::Error> for RateLimitStoreError {
    fn from(error: fred::error::Error) -> Self {
        Self::Unavailable(error.to_string())
    }
}

/// The client, while it is connected (`Redis.isConnected()`): a command sent while it is
/// not would wait for a connection, where Node's limiters answer at once.
fn connected(valkey: &Client) -> Result<&Client, RateLimitStoreError> {
    if valkey.is_connected() {
        Ok(valkey)
    } else {
        Err(RateLimitStoreError::Unavailable(NOT_CONNECTED.to_string()))
    }
}

/// `n` as Valkey takes an integer.
fn integer(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// A count as the store answers it: one below zero (a counter given back after Valkey
/// lost it) has counted nothing.
fn count_of(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// How many requests `key` has counted so far (`GET`): none when it does not exist.
pub(crate) async fn get_count(valkey: &Client, key: &str) -> Result<u64, RateLimitStoreError> {
    let value: Option<String> = connected(valkey)?.get(key).await?;
    match value {
        None => Ok(0),
        Some(value) => counted(&value),
    }
}

/// A counter's value as `ClientRateLimitCounter.read` takes it, `Number(String(value))`,
/// which must be finite. A count is compared with a whole limit, so one with a fraction
/// counts as the next whole number, and one below zero as none.
fn counted(value: &str) -> Result<u64, RateLimitStoreError> {
    match node_number(value) {
        Some(count) if count.is_finite() => Ok(if count <= 0.0 {
            0
        } else {
            // A float past u64::MAX saturates, as it compares with any limit.
            count.ceil() as u64
        }),
        _ => Err(RateLimitStoreError::Unavailable(
            NON_NUMERIC_COUNTER.to_string(),
        )),
    }
}

/// JavaScript's `Number(text)`: blank is 0; a decimal literal (sign, fraction, exponent),
/// or a `0x` / `0o` / `0b` integer; anything else is no number.
fn node_number(text: &str) -> Option<f64> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if text.is_empty() {
        return Some(0.0);
    }
    let radix = match text.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => {
            // Rust also reads "inf" and "nan", which are no finite count either way.
            return text.parse::<f64>().ok();
        }
    };
    let digits = &text[2..];
    if digits.is_empty() {
        return None;
    }
    digits.chars().try_fold(0.0_f64, |number, digit| {
        digit
            .to_digit(radix)
            .map(|digit| number * f64::from(radix) + f64::from(digit))
    })
}

/// Atomically counts `delta` on `key` (`INCRBY`) and sets its expiry in seconds
/// (`EXPIRE`) only when the key has no expiry yet, in one Lua script, so a
/// disconnect can never leave a counter without an expiry and subsequent
/// increments never extend the fixed window.
pub(crate) async fn increment_by(
    valkey: &Client,
    key: &str,
    delta: u64,
    ttl_seconds: u64,
) -> Result<u64, RateLimitStoreError> {
    let valkey = connected(valkey)?;
    let count: i64 = valkey
        .eval(
            INCREMENT_COUNTER_SCRIPT,
            vec![key],
            vec![integer(delta), integer(ttl_seconds)],
        )
        .await?;
    Ok(count_of(count))
}

/// Atomically takes `delta` back off `key` (`DECRBY`) and gives a counter with
/// no expiry (such as one lost since it was counted) its expiry in one Lua
/// script so it is never left behind without one.
pub(crate) async fn decrement_by(
    valkey: &Client,
    key: &str,
    delta: u64,
    ttl_seconds: u64,
) -> Result<u64, RateLimitStoreError> {
    let valkey = connected(valkey)?;
    let count: i64 = valkey
        .eval(
            DECREMENT_COUNTER_SCRIPT,
            vec![key],
            vec![integer(delta), integer(ttl_seconds)],
        )
        .await?;
    Ok(count_of(count))
}

/// Checks a client against the different values it presented, and adds `value`
/// (`countDifferent`), in one `DIFFERENT_VALUES_SCRIPT`.
pub(crate) async fn check_and_add_distinct(
    valkey: &Client,
    address_key: &str,
    network_key: Option<&str>,
    value: Option<&str>,
    address_limit: u64,
    network_limit: u64,
    ttl_seconds: u64,
) -> Result<DistinctRefusal, RateLimitStoreError> {
    let valkey = connected(valkey)?;
    if value == Some("") {
        return Err(RateLimitStoreError::Unavailable(
            EMPTY_DIFFERENT_VALUE.to_string(),
        ));
    }
    let mut keys = vec![address_key];
    keys.extend(network_key);
    let answer: Value = valkey
        .eval(
            DIFFERENT_VALUES_SCRIPT,
            keys,
            vec![
                value.unwrap_or_default().to_string(),
                address_limit.to_string(),
                network_limit.to_string(),
                ttl_seconds.to_string(),
            ],
        )
        .await?;
    read_different_values_answer(answer, network_key.is_some())
}

/// What `DIFFERENT_VALUES_SCRIPT` answered, as `countDifferent` reads it: two integers,
/// `{refusedBy, wentOver}`, refusedBy 0 (not refused), 1 (the address) or 2 (its `/64`,
/// which only a client with one has); anything else is an error.
fn read_different_values_answer(
    answer: Value,
    has_network: bool,
) -> Result<DistinctRefusal, RateLimitStoreError> {
    let Value::Array(parts) = answer else {
        return Err(unexpected_answer());
    };
    let [Value::Integer(refused_by), Value::Integer(went_over)] = parts.as_slice() else {
        return Err(unexpected_answer());
    };
    let first_in_window = *went_over == 1;
    match refused_by {
        0 => Ok(DistinctRefusal::Allowed),
        1 => Ok(DistinctRefusal::Address { first_in_window }),
        2 if has_network => Ok(DistinctRefusal::Ipv6Network { first_in_window }),
        _ => Err(unexpected_answer()),
    }
}

fn unexpected_answer() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable(UNEXPECTED_DIFFERENT_VALUES_ANSWER.to_string())
}

/// Claims `key` for `ttl_seconds`, holding `value` (`SET key value EX ttl NX`): true for
/// the first claim, false while the key is held.
pub(crate) async fn claim_once(
    valkey: &Client,
    key: &str,
    value: &str,
    ttl_seconds: u64,
) -> Result<bool, RateLimitStoreError> {
    let stored: Option<String> = connected(valkey)?
        .set(
            key,
            value,
            Some(Expiration::EX(integer(ttl_seconds))),
            Some(SetOptions::NX),
            false,
        )
        .await?;
    Ok(stored.as_deref() == Some("OK"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use sha2::{Digest as _, Sha256};
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    /// The script is Node's to the byte: its SHA-256 as Node computes it from
    /// `ClientRateLimitCounter.ts`'s `DIFFERENT_VALUES_SCRIPT` (479 bytes).
    #[test]
    fn the_different_values_script_is_nodes() {
        assert_eq!(DIFFERENT_VALUES_SCRIPT.len(), 479);
        assert_eq!(
            hex::encode(Sha256::digest(DIFFERENT_VALUES_SCRIPT.as_bytes())),
            "f05a914e63c97f864a097c2e08dbc6eb36d486d4a68153c0c78ca8afdd9bfae4"
        );
    }

    fn is_not_connected<T>(result: Result<T, RateLimitStoreError>) -> bool {
        matches!(result, Err(RateLimitStoreError::Unavailable(why)) if why == NOT_CONNECTED)
    }

    /// A client that is not connected counts nothing and answers at once, an empty
    /// different value included, as Node's limiters answer before they count.
    #[tokio::test]
    async fn a_client_that_is_not_connected_answers_at_once() -> Result<(), fred::error::Error> {
        let valkey = fred::types::Builder::default_centralized().build()?;
        assert!(is_not_connected(get_count(&valkey, "k").await));
        assert!(is_not_connected(increment_by(&valkey, "k", 1, 60).await));
        assert!(is_not_connected(decrement_by(&valkey, "k", 1, 60).await));
        assert!(is_not_connected(
            check_and_add_distinct(&valkey, "a", None, Some(""), 1, 1, 60).await
        ));
        assert!(is_not_connected(claim_once(&valkey, "k", "v", 60).await));
        Ok(())
    }

    fn answer(parts: &[i64]) -> Value {
        Value::Array(parts.iter().copied().map(Value::Integer).collect())
    }

    #[test]
    fn the_scripts_answer_is_read_as_count_different_reads_it() {
        assert!(matches!(
            read_different_values_answer(answer(&[0, 0]), false),
            Ok(DistinctRefusal::Allowed)
        ));
        assert!(matches!(
            read_different_values_answer(answer(&[1, 1]), false),
            Ok(DistinctRefusal::Address {
                first_in_window: true
            })
        ));
        assert!(matches!(
            read_different_values_answer(answer(&[2, 0]), true),
            Ok(DistinctRefusal::Ipv6Network {
                first_in_window: false
            })
        ));
        // A /64 refusal for a client with no /64, a refusal the script never gives, and
        // an answer that is no pair of integers are errors.
        for (unexpected, has_network) in [
            (answer(&[2, 1]), false),
            (answer(&[3, 0]), true),
            (answer(&[0]), true),
            (answer(&[0, 0, 0]), true),
            (
                Value::Array(vec![Value::from("0"), Value::Integer(0)]),
                true,
            ),
            (Value::from("over"), true),
        ] {
            let read = read_different_values_answer(unexpected, has_network);
            assert!(
                matches!(
                    &read,
                    Err(RateLimitStoreError::Unavailable(message))
                        if message == UNEXPECTED_DIFFERENT_VALUES_ANSWER
                ),
                "{read:?}"
            );
        }
    }

    #[test]
    fn counts_are_whole_and_never_below_zero() {
        assert_eq!(integer(u64::MAX), i64::MAX);
        assert_eq!(count_of(-1), 0);
        assert_eq!(count_of(7), 7);
    }

    /// What `Number(String(value))` makes of a counter, as Node compares it with a limit.
    #[test]
    fn a_counter_is_read_as_nodes_number_reads_it() {
        for (held, count) in [
            ("7", 7),
            (" 12\n", 12),
            ("", 0),
            ("-1", 0),
            ("1.5", 2),
            ("+3", 3),
            ("1e3", 1000),
            (".5", 1),
            ("0x1F", 31),
            ("0o17", 15),
            ("0B101", 5),
        ] {
            let read = counted(held);
            assert!(matches!(read, Ok(n) if n == count), "{held:?}: {read:?}");
        }
        // No number, or none finite (past what a float holds is Infinity).
        for held in [
            "many", "0x", "0x1G", "-0x10", "0x+1", "Infinity", "NaN", "1e", ".", "1e400000",
        ] {
            let read = counted(held);
            assert!(
                matches!(
                    &read,
                    Err(RateLimitStoreError::Unavailable(message)) if message == NON_NUMERIC_COUNTER
                ),
                "{held:?}: {read:?}"
            );
        }
    }

    /// Both `increment_by` and `decrement_by` execute in a single atomic `EVAL`
    /// round-trip (setting `EXPIRE` only when `TTL < 0`) so a disconnect can
    /// never leave a counter without an expiry and later counts never extend it.
    #[tokio::test]
    async fn increment_and_decrement_run_as_single_atomic_eval(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let recorded: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);

        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let recorded = Arc::clone(&recorded_clone);
                tokio::spawn(async move {
                    let (read_half, mut write_half) = tokio::io::split(stream);
                    let mut reader = BufReader::new(read_half);
                    let mut value: i64 = 0;
                    loop {
                        let mut line = String::new();
                        let Ok(n) = reader.read_line(&mut line).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        let Some(count_str) = line.trim_end_matches(['\r', '\n']).strip_prefix('*')
                        else {
                            break;
                        };
                        let Ok(count) = count_str.parse::<usize>() else {
                            break;
                        };
                        let mut cmd = Vec::with_capacity(count);
                        for _ in 0..count {
                            let mut hdr = String::new();
                            if reader.read_line(&mut hdr).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let Ok(len) = hdr
                                .trim_end_matches(['\r', '\n'])
                                .trim_start_matches('$')
                                .parse::<usize>()
                            else {
                                return;
                            };
                            let mut buf = vec![0_u8; len + 2];
                            if reader.read_exact(&mut buf).await.is_err() {
                                return;
                            }
                            buf.truncate(len);
                            cmd.push(String::from_utf8_lossy(&buf).into_owned());
                        }
                        let verb = cmd
                            .first()
                            .map(|s| s.to_ascii_uppercase())
                            .unwrap_or_default();
                        let reply = match verb.as_str() {
                            "CLIENT" | "QUIT" => "+OK\r\n".to_string(),
                            "PING" => "+PONG\r\n".to_string(),
                            "INFO" => {
                                let body = "# Server\r\nredis_version:7.2.4\r\n";
                                format!("${}\r\n{body}\r\n", body.len())
                            }
                            "EVAL" => {
                                recorded.lock().push(cmd.clone());
                                let delta =
                                    cmd.get(4).and_then(|d| d.parse::<i64>().ok()).unwrap_or(1);
                                if cmd.get(1).map(String::as_str) == Some(DECREMENT_COUNTER_SCRIPT)
                                {
                                    value -= delta;
                                } else {
                                    value += delta;
                                }
                                format!(":{value}\r\n")
                            }
                            _ => "-ERR unexpected command\r\n".to_string(),
                        };
                        if write_half.write_all(reply.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        let config = fred::prelude::Config::from_url(&format!("redis://127.0.0.1:{port}"))?;
        let client = fred::prelude::Builder::from_config(config).build()?;
        client.init().await?;

        assert_eq!(increment_by(&client, "rl:k", 1, 120).await?, 1);
        assert_eq!(increment_by(&client, "rl:k", 3, 120).await?, 4);
        assert_eq!(decrement_by(&client, "rl:k", 5, 120).await?, 0);

        let calls = recorded.lock();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[0],
            vec!["EVAL", INCREMENT_COUNTER_SCRIPT, "1", "rl:k", "1", "120"]
        );
        assert_eq!(
            calls[1],
            vec!["EVAL", INCREMENT_COUNTER_SCRIPT, "1", "rl:k", "3", "120"]
        );
        assert_eq!(
            calls[2],
            vec!["EVAL", DECREMENT_COUNTER_SCRIPT, "1", "rl:k", "5", "120"]
        );
        Ok(())
    }
}
