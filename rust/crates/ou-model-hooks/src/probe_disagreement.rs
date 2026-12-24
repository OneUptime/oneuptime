//! A probe that fails what the other probes pass (Node's `ProbeAgreementStore`): it lost part of
//! its way out, such as a route, a firewall rule or a DNS resolver, and fails its checks of
//! addresses that the other probes still reach. OneUptime Health names it, and so does the page of
//! a custom probe.
//!
//! The cache keeps, each for fifteen minutes after its last change:
//! - `probe-agreement-up:<monitor>`: when each probe last saw the monitor up;
//! - `probe-agreement:<probe>:<minute>`: how many checks (`c`) the probe made in that minute of
//!   monitors that another probe saw up within the last ten minutes, how many of them failed (`f`),
//!   and of which monitors (`m:<monitor>`).
//!
//! A check fails as its probe reports it, when the probe did not reach the monitor or got no
//! answer. What the monitor's criteria say of it does not count.

use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError, CacheScript, ScriptAnswer};
use serde::Serialize;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

const MINUTE_MS: i64 = 60 * 1000;
/// A probe is judged by its checks of so many minutes (`PROBE_DISAGREEMENT_WINDOW_MINUTES`).
const MINUTES_READ: i64 = 10;
const KEPT_FOR: Duration = Duration::from_secs(15 * 60);
/// It is named when more of them than this failed (`PROBE_DISAGREEMENT_MIN_FAILED_SHARE`),
const MIN_FAILED_PERCENT: u64 = 80;
/// of at least so many monitors (`PROBE_DISAGREEMENT_MIN_MONITORS`).
const MIN_MONITORS: u64 = 10;

const CHECKS: &str = "c";
const FAILED: &str = "f";

/// What a probe says of a monitor that other probes check too.
#[derive(Debug, Clone, Copy)]
pub struct ProbeCheck {
    pub probe: Uuid,
    pub monitor: Uuid,
    /// Whether the probe reached the monitor and got an answer.
    pub is_online: bool,
    pub at: DateTime<Utc>,
}

/// Most checks of a probe failed while another probe saw the same monitors up
/// (`ProbeDisagreement`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeDisagreement {
    /// The probe's checks of monitors that another probe saw up.
    pub check_count: u64,
    pub failed_check_count: u64,
    /// How many monitors it failed.
    pub monitor_count: u64,
    /// In whole percent, rounded down.
    pub failed_percent: u64,
}

/// Counts a check in `KEYS[2]`, the probe's minute, if `KEYS[1]` says that another probe saw the
/// monitor up of late, and notes there that this one did if it did. Arguments: the probe, now, how
/// long ago of late is, how many seconds both are kept, whether the monitor was up, and the
/// monitor's field in the minute.
static COUNT_CHECK: CacheScript = CacheScript::new(
    r#"
local probe, now, of_late, kept = ARGV[1], tonumber(ARGV[2]), tonumber(ARGV[3]), ARGV[4]
local is_up, is_up_elsewhere = ARGV[5] == '1', false
local seen_up = redis.call('HGETALL', KEYS[1])
for i = 1, #seen_up, 2 do
  local at = tonumber(seen_up[i + 1])
  if not at or now - at > of_late then
    redis.call('HDEL', KEYS[1], seen_up[i])
  elseif seen_up[i] ~= probe then
    is_up_elsewhere = true
  end
end
if is_up then
  redis.call('HSET', KEYS[1], probe, ARGV[2])
  redis.call('EXPIRE', KEYS[1], kept)
end
if is_up_elsewhere then
  redis.call('HINCRBY', KEYS[2], 'c', 1)
  if not is_up then
    redis.call('HINCRBY', KEYS[2], 'f', 1)
    redis.call('HSET', KEYS[2], ARGV[6], '1')
  end
  redis.call('EXPIRE', KEYS[2], kept)
end
return 1
"#,
    |own, input| {
        let (seen_up, minute) = (input.key(1), input.key(2));
        let (probe, now, kept) = (input.arg(1), input.number(2), input.seconds(4));
        let (is_up, mut is_up_elsewhere) = (input.arg(5) == "1", false);
        for (other, at) in own.hgetall(seen_up)? {
            match at.parse::<i64>() {
                Ok(at) if now - at <= input.number(3) => is_up_elsewhere |= other != probe,
                _ => {
                    own.hdel(seen_up, &other)?;
                }
            }
        }
        if is_up {
            own.hset(seen_up, probe, input.arg(2))?;
            own.expire(seen_up, kept);
        }
        if is_up_elsewhere {
            own.hincrby(minute, CHECKS, 1)?;
            if !is_up {
                own.hincrby(minute, FAILED, 1)?;
                own.hset(minute, input.arg(6), "1")?;
            }
            own.expire(minute, kept);
        }
        Ok(ScriptAnswer::Integer(1))
    },
);

/// The checks in the minutes `KEYS`, the failed ones, and how many monitors those were of.
static ADD_MINUTES: CacheScript = CacheScript::new(
    r#"
local checks, failed, monitors, is_counted = 0, 0, 0, {}
for _, minute in ipairs(KEYS) do
  local fields = redis.call('HGETALL', minute)
  for i = 1, #fields, 2 do
    local field, count = fields[i], tonumber(fields[i + 1]) or 0
    if field == 'c' then
      checks = checks + count
    elseif field == 'f' then
      failed = failed + count
    elseif not is_counted[field] then
      is_counted[field] = true
      monitors = monitors + 1
    end
  end
end
return {checks, failed, monitors}
"#,
    |own, input| {
        let (mut checks, mut failed, mut monitors) = (0, 0, HashSet::new());
        for minute in 1..=input.keys() {
            for (field, count) in own.hgetall(input.key(minute))? {
                let number = count.parse::<i64>().unwrap_or(0);
                match field.as_str() {
                    CHECKS => checks += number,
                    FAILED => failed += number,
                    _ => {
                        monitors.insert(field);
                    }
                }
            }
        }
        let monitors = i64::try_from(monitors.len()).unwrap_or(i64::MAX);
        let counts = [checks, failed, monitors].map(ScriptAnswer::Integer);
        Ok(ScriptAnswer::Array(counts.to_vec()))
    },
);

fn seen_up_key(monitor: Uuid) -> String {
    format!("probe-agreement-up:{monitor}")
}

fn minute_key(probe: Uuid, minute: i64) -> String {
    format!("probe-agreement:{probe}:{minute}")
}

fn minute_of(time: DateTime<Utc>) -> i64 {
    time.timestamp_millis().div_euclid(MINUTE_MS)
}

/// Counts a check of a monitor that several probes check. A check of a monitor with one probe has
/// nothing to be compared with, so it is not to be counted.
pub async fn count_check(cache: &dyn CacheBackend, check: ProbeCheck) -> Result<(), CacheError> {
    let ProbeCheck { probe, monitor, .. } = check;
    let keys = vec![seen_up_key(monitor), minute_key(probe, minute_of(check.at))];
    let args = vec![
        probe.to_string(),
        check.at.timestamp_millis().to_string(),
        (MINUTES_READ * MINUTE_MS).to_string(),
        KEPT_FOR.as_secs().to_string(),
        u8::from(check.is_online).to_string(),
        format!("m:{monitor}"),
    ];
    cache.run_script(&COUNT_CHECK, keys, args).await?;
    Ok(())
}

/// Whether the probe failed most of its checks in the last ten minutes while another probe saw the
/// same monitors up.
pub async fn disagreement_of(
    cache: &dyn CacheBackend,
    probe: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<ProbeDisagreement>, CacheError> {
    let last = minute_of(now);
    let minutes = (0..MINUTES_READ).map(|back| minute_key(probe, last - back));
    let counts = cache.run_script(&ADD_MINUTES, minutes.collect(), Vec::new());
    let counts = counts.await?.convert::<Vec<u64>>()?;
    let [checks, failed, monitors] = counts[..] else {
        return Ok(None);
    };
    Ok(verdict(checks, failed, monitors))
}

/// `ProbeDisagreementUtil.getVerdict`.
fn verdict(checks: u64, failed: u64, monitors: u64) -> Option<ProbeDisagreement> {
    let in_percent = failed.saturating_mul(100);
    let is_most = in_percent > checks.saturating_mul(MIN_FAILED_PERCENT);
    if monitors < MIN_MONITORS || !is_most {
        return None;
    }
    Some(ProbeDisagreement {
        check_count: checks,
        failed_check_count: failed.min(checks),
        monitor_count: monitors,
        failed_percent: in_percent.checked_div(checks)?.min(100),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use ou_cache::testing::each_server_cache;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_probe_is_named_past_four_in_five_checks_of_ten_monitors() {
        assert_eq!(
            verdict(1000, 805, 10),
            Some(ProbeDisagreement {
                check_count: 1000,
                failed_check_count: 805,
                monitor_count: 10,
                failed_percent: 80,
            })
        );
        assert_eq!(verdict(100, 80, 12), None);
        assert_eq!(verdict(100, 95, 9), None);
        assert_eq!(verdict(0, 0, 0), None);
    }

    /// Ten monitors that two probes check each minute: one fails nine of ten checks that the other
    /// passes, for twelve minutes, and is well again after. In Valkey and in the server's own
    /// memory.
    #[tokio::test]
    async fn a_probe_that_fails_what_another_passes_is_named_until_ten_minutes_after() -> TestResult
    {
        for cache in each_server_cache().await? {
            let cache = cache.as_ref();
            let [good, bad] = [(); 2].map(|()| Uuid::new_v4());
            let monitors: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
            let start = Utc::now();
            for minute in 0..=24 {
                let at = start + TimeDelta::minutes(minute);
                for (n, monitor) in monitors.iter().enumerate() {
                    let is_failed = minute < 12 && (n as i64 + minute) % 10 != 0;
                    for (probe, is_online) in [(good, true), (bad, !is_failed)] {
                        let monitor = *monitor;
                        let check = ProbeCheck {
                            probe,
                            monitor,
                            is_online,
                            at,
                        };
                        count_check(cache, check).await?;
                    }
                }
                assert_eq!(disagreement_of(cache, good, at).await?, None, "{minute}");
                let said = disagreement_of(cache, bad, at).await?;
                let said = said.map(|said| (said.check_count, said.failed_percent));
                // Minute 1 is the first by which it failed each of the ten monitors, and in minute
                // 13 two of its last ten minutes were good.
                let expected = match minute {
                    1..=9 => Some((10 * (minute as u64 + 1), 90)),
                    10..=11 => Some((100, 90)),
                    12 => Some((100, 81)),
                    _ => None,
                };
                assert_eq!(said, expected, "{minute}");
            }
        }
        Ok(())
    }

    /// What no other probe saw up of late says nothing of a probe: the monitor itself may be down.
    #[tokio::test]
    async fn a_monitor_that_no_other_probe_sees_up_does_not_count() -> TestResult {
        for cache in each_server_cache().await? {
            let cache = cache.as_ref();
            let [one, other] = [(); 2].map(|()| Uuid::new_v4());
            let start = Utc::now();
            for _ in 0..12 {
                let monitor = Uuid::new_v4();
                let check = |probe: Uuid, is_online: bool, minute: i64| {
                    let at = start + TimeDelta::minutes(minute);
                    count_check(
                        cache,
                        ProbeCheck {
                            probe,
                            monitor,
                            is_online,
                            at,
                        },
                    )
                };
                check(one, true, 0).await?;
                // Its own last good check is no other probe's, and the other's is too old by then.
                check(one, false, 1).await?;
                check(other, false, 11).await?;
                check(one, false, 11).await?;
            }
            for minute in [1, 11] {
                let at = start + TimeDelta::minutes(minute);
                for probe in [one, other] {
                    assert_eq!(disagreement_of(cache, probe, at).await?, None, "{minute}");
                }
            }
        }
        Ok(())
    }
}
