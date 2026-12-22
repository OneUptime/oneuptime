//! How one server process shares its PostgreSQL pool (Node's
//! `ConnectionShares.ts`, #7920, #14723).
//!
//! A process has one pool, and hands its connections out first come, first
//! served. In a process that serves requests and runs the queue workers, the
//! jobs and the probes' requests for work ask the same pool as a person who
//! signs in: when the database slows down they fill it, and a sign-in waits
//! behind all of them. So both get a bounded share, and the rest is always
//! there for requests.

use crate::{ConfigWarning, EnvSource};

/// How many requests for work of the probes one process runs at once.
const PROBE_REQUESTS: &str = "PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS";
/// How many Test Monitor runs one process hands out at once.
const PROBE_TEST_REQUESTS: &str = "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS";
/// How many connections the queue jobs of one process hold at once.
const QUEUE_JOB_CONNECTIONS: &str = "DATABASE_MAX_QUEUE_JOB_CONNECTIONS";

/// One process's shares of its PostgreSQL pool (`computeConnectionShares`).
/// None is more than the pool, and none but
/// [`Self::kept_for_requests`] is less than 1, so work goes on over any pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionShares {
    /// Requests for work of the probes that run at once, about a connection
    /// each, in each lane of it but the Test Monitor runs': a fifth of the
    /// pool, unless `PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` says.
    pub probe_requests: u32,
    /// Test Monitor runs handed out at once, in a lane of their own: 2, or 1
    /// on a pool of fewer than 30, so a small pool still keeps connections for
    /// requests, unless `PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS`
    /// says.
    pub probe_test_requests: u32,
    /// Connections the queue jobs hold at once: what a fifth of the pool for
    /// requests and the probes' shares leave, unless
    /// `DATABASE_MAX_QUEUE_JOB_CONNECTIONS` says. The whole pool in a process
    /// that takes no ingress traffic (`RECEIVES_INGRESS_TRAFFIC=false`), which
    /// serves neither requests nor probes.
    pub queue_job_connections: u32,
    /// What neither takes even when both take all they may: what requests
    /// always have. 0 in a process that serves none.
    pub kept_for_requests: u32,
}

impl ConnectionShares {
    /// The shares of a pool of `pool_size` connections that `env` asks for. A
    /// setting that is no whole number of 1 or more is a warning, and its
    /// default.
    pub fn from_env(env: &EnvSource, pool_size: u32, warnings: &mut Vec<ConfigWarning>) -> Self {
        let pool = pool_size.max(1);
        let mut set = |key: &str, default: u32| {
            let default = default.min(pool);
            let value = env.parse_int(key, i64::from(default), Some(1), None, warnings);
            u32::try_from(value).unwrap_or(u32::MAX).min(pool)
        };
        let a_fifth = share_of(pool, 5);
        let probe_requests = set(PROBE_REQUESTS, a_fifth);
        let probe_test_requests = set(PROBE_TEST_REQUESTS, share_of(pool, 20).min(2));
        let probes = probe_requests.saturating_add(probe_test_requests);
        // Who serves requests is said where its listeners open, with what is wrong with it.
        let serves_requests =
            env.parse_switch("RECEIVES_INGRESS_TRAFFIC", true, false, &mut Vec::new());
        let left = if serves_requests {
            pool.saturating_sub(a_fifth).saturating_sub(probes).max(1)
        } else {
            pool
        };
        let queue_job_connections = set(QUEUE_JOB_CONNECTIONS, left);
        let kept_for_requests = if serves_requests {
            pool.saturating_sub(probes)
                .saturating_sub(queue_job_connections)
        } else {
            0
        };
        Self {
            probe_requests,
            probe_test_requests,
            queue_job_connections,
            kept_for_requests,
        }
    }
}

/// One part in `parts` of `pool`, to the nearest whole connection and never
/// less than one (`shareOfPool`).
fn share_of(pool: u32, parts: u32) -> u32 {
    (pool.saturating_add(parts / 2) / parts).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_INGRESS: (&str, &str) = ("RECEIVES_INGRESS_TRAFFIC", "false");

    /// The shares, in the order they are declared, and the settings warned of.
    fn shares(pool_size: u32, settings: &[(&str, &str)]) -> ([u32; 4], Vec<String>) {
        let mut warnings = Vec::new();
        let env = EnvSource::from_pairs(settings.iter().copied());
        let shares = ConnectionShares::from_env(&env, pool_size, &mut warnings);
        let keys = warnings.into_iter().map(|warning| warning.key).collect();
        (
            [
                shares.probe_requests,
                shares.probe_test_requests,
                shares.queue_job_connections,
                shares.kept_for_requests,
            ],
            keys,
        )
    }

    #[test]
    fn the_shares_follow_the_pools_size() {
        // Node's numbers, over the pools its tests had and ours.
        for (pool_size, expected) in [
            (50, [10, 2, 28, 10]),
            (100, [20, 2, 58, 20]),
            (30, [6, 2, 16, 6]),
            (29, [6, 1, 16, 6]),
            (20, [4, 1, 11, 4]),
            (10, [2, 1, 5, 2]),
            // Too small for every share: each gets one, requests what is left.
            (4, [1, 1, 1, 1]),
            (2, [1, 1, 1, 0]),
            (1, [1, 1, 1, 0]),
            (0, [1, 1, 1, 0]),
        ] {
            assert_eq!(
                shares(pool_size, &[]),
                (expected, vec![]),
                "{pool_size} connections"
            );
        }
    }

    #[test]
    fn a_process_that_serves_no_requests_leaves_the_pool_to_its_jobs() {
        assert_eq!(shares(50, &[NO_INGRESS]), ([10, 2, 50, 0], vec![]));
        // A cap that is set is a cap there too.
        let capped = [NO_INGRESS, (QUEUE_JOB_CONNECTIONS, "40")];
        assert_eq!(shares(50, &capped), ([10, 2, 40, 0], vec![]));
    }

    #[test]
    fn a_probe_setting_moves_the_jobs_share_with_it() {
        let shares_of = |key, value| shares(50, &[(key, value)]);
        assert_eq!(shares_of(PROBE_REQUESTS, "4"), ([4, 2, 34, 10], vec![]));
        assert_eq!(
            shares_of(PROBE_TEST_REQUESTS, "5"),
            ([10, 5, 25, 10], vec![])
        );
    }

    #[test]
    fn a_setting_is_never_more_than_the_pool() {
        let shares_of = |key, value| shares(50, &[(key, value)]);
        assert_eq!(
            shares_of(QUEUE_JOB_CONNECTIONS, "20"),
            ([10, 2, 20, 18], vec![])
        );
        // The whole pool is no cap at all, and leaves requests none of their own.
        for value in ["50", "500", "99999999999"] {
            assert_eq!(
                shares_of(QUEUE_JOB_CONNECTIONS, value),
                ([10, 2, 50, 0], vec![])
            );
        }
        let small = [(PROBE_REQUESTS, "40"), (PROBE_TEST_REQUESTS, "40")];
        assert_eq!(shares(8, &small), ([8, 8, 1, 0], vec![]));
    }

    #[test]
    fn a_setting_that_is_no_whole_number_of_one_or_more_is_warned_of() {
        for value in ["0", "-3", "7.9", "many"] {
            for key in [PROBE_REQUESTS, PROBE_TEST_REQUESTS, QUEUE_JOB_CONNECTIONS] {
                assert_eq!(
                    shares(50, &[(key, value)]),
                    ([10, 2, 28, 10], vec![key.to_string()]),
                    "{key}={value}"
                );
            }
        }
        // Empty, as Docker Compose passes a setting nobody set, is unset.
        assert_eq!(
            shares(50, &[(PROBE_REQUESTS, ""), (QUEUE_JOB_CONNECTIONS, " ")]),
            ([10, 2, 28, 10], vec![])
        );
    }
}
