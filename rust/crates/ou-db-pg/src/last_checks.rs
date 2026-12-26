//! What the Monitors list shows of a monitor's last checks is when it was checked and how long the
//! answer took. Both stand beside the checks themselves, in `MonitorProbe.lastCheckTimes` (Node's
//! `MonitorProbeLastCheckTimes`): a check holds the whole answer, up to half a megabyte for each
//! step, and PostgreSQL had to unpack all of that for these two values, for every row and at every
//! change of the list.

/// The two values of each step of the checks in `"lastMonitoringLog"`, by step, as
/// `"lastCheckTimes"` holds them. For a row that has none there: it was written before the column
/// was, or its checks were cleared since. NULL when there is no check.
pub const TIMES_OF_LAST_CHECKS: &str = r#"(
    SELECT jsonb_object_agg(
        step.key,
        jsonb_build_object(
            'monitoredAt', step.value -> 'monitoredAt',
            'responseTimeInMs', step.value -> 'responseTimeInMs'
        )
    )
    FROM jsonb_each(
        CASE WHEN jsonb_typeof("lastMonitoringLog") = 'object'
             THEN "lastMonitoringLog" ELSE '{}'::jsonb END
    ) AS step
    WHERE jsonb_typeof(step.value) = 'object'
)"#;
