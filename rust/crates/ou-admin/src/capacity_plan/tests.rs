//! What the capacity plan says of each server, and the answers its page is tested on.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::*;
use crate::instance_capacity::{
    evaluate, CapacityFacts, CapacityForecast, CapacityValkey, ClickhouseDisks, Growth,
    NearLimitBefore, PostgresDiskReading, PostgresReading, ProbeReading, QueueReading,
    ValkeyReading, CAPACITY_QUEUES,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GB: f64 = 1000.0 * 1000.0 * 1000.0;

fn now() -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339("2026-12-06T09:30:00Z")?.with_timezone(&Utc))
}

/// `days` complete days of `per_day` GB, each kept `retention` days.
fn telemetry_at(
    per_day: f64,
    days: i64,
    retention: f64,
    busiest: Option<f64>,
) -> Result<TelemetryFacts, chrono::ParseError> {
    let end = plan_window(now()?).1;
    let mut daily: Vec<(String, f64)> = (1..=days)
        .rev()
        .map(|index| (plan_day(end - Duration::days(index)), per_day))
        .collect();
    if let (Some(busiest), Some(first)) = (busiest, daily.first_mut()) {
        first.1 = busiest;
    }
    let total: f64 = daily.iter().map(|(_, gb)| gb).sum();
    Ok(TelemetryFacts {
        start_day: daily
            .first()
            .map(|(day, _)| day.clone())
            .unwrap_or_default(),
        end_day: daily.last().map(|(day, _)| day.clone()).unwrap_or_default(),
        days,
        daily_gb: daily,
        gb_days_on_disk: total * (retention + 1.0),
    })
}

/// A ClickHouse disk, which nothing says when it fills.
fn disk(host: &str, used_bytes: f64, total_bytes: f64) -> ClickhouseDiskReading {
    ClickhouseDiskReading {
        host: host.to_string(),
        disk_name: "default".to_string(),
        used_bytes,
        total_bytes,
        forecast: None,
    }
}

/// That disk, which `basis` says settles at `settles_at`.
fn settling(
    disk: ClickhouseDiskReading,
    basis: ForecastBasis,
    settles_at: Option<f64>,
) -> ClickhouseDiskReading {
    ClickhouseDiskReading {
        forecast: Some(CapacityForecast {
            growth: Growth::NotGrowing,
            per_day: None,
            basis: Some(basis),
            full_at: None,
            settles_at: Some(settles_at),
        }),
        ..disk
    }
}

/// The capacity checks with every limit far from its own.
fn capacity_facts() -> CapacityFacts {
    CapacityFacts {
        valkey: vec![ValkeyReading {
            instance: CapacityValkey::Valkey,
            used_bytes: Some(GB),
            max_bytes: Some(4.0 * GB),
        }],
        queues: CAPACITY_QUEUES
            .iter()
            .map(|queue| QueueReading {
                queue: (*queue).to_string(),
                oldest_waiting_ms: Some(0.0),
            })
            .collect(),
        postgres: Some(PostgresReading {
            in_use: 20.0,
            max: 100.0,
        }),
        clickhouse_disks: Some(ClickhouseDisks {
            readings: vec![disk("clickhouse-0", 20.0 * GB, 100.0 * GB)],
            is_partial: false,
        }),
        probes: Some(vec![ProbeReading {
            probe_id: "probe-1".to_string(),
            probe_name: "Probe EU".to_string(),
            monitors: 100.0,
            late: 0.0,
        }]),
        has_global_probes: Some(true),
        valkey_refuse_percent: 85.0,
        ..CapacityFacts::default()
    }
}

fn helm(scale: &str, profile: Option<ScaleProfileName>, volume: &str, shards: u32) -> PlanInstall {
    PlanInstall {
        kind: InstallKind::Kubernetes,
        helm: Some(HelmInstall {
            scale: scale.to_string(),
            profile,
            release: Some("oneuptime".to_string()),
            namespace: Some("oneuptime".to_string()),
            chart_version: Some("9.1.0".to_string()),
            clickhouse_volume_setting: Some(CLICKHOUSE_VOLUME_SETTING.to_string()),
            clickhouse_volume_size: Some(volume.to_string()),
            clickhouse_shards: shards,
        }),
        compose: None,
    }
}

fn facts_of(
    telemetry: TelemetryFacts,
    limits: Vec<CapacityResult>,
    install: PlanInstall,
) -> Result<PlanFacts, chrono::ParseError> {
    Ok(PlanFacts {
        now: now()?,
        telemetry: Some(telemetry),
        is_buffer_refusing: false,
        clickhouse_disks: Vec::new(),
        limits,
        monitors: Some(120),
        probes: Some(ProbeCounts {
            total: 2,
            connected: 2,
        }),
        install,
    })
}

fn row<'a>(plan: &'a CapacityPlan, resource: &str) -> Option<&'a PlanFitRow> {
    plan.fits.iter().find(|row| row.resource == resource)
}

fn limits(change: impl FnOnce(&mut CapacityFacts)) -> Vec<CapacityResult> {
    let mut facts = capacity_facts();
    change(&mut facts);
    evaluate(&facts, &NearLimitBefore::new())
}

/// The checks with PostgreSQL's connections in use to this share.
fn connections(in_use: f64) -> Vec<CapacityResult> {
    limits(|facts| facts.postgres = Some(PostgresReading { in_use, max: 100.0 }))
}

/// The checks with one ClickHouse disk used to this share.
fn disk_used(percent: f64) -> Vec<CapacityResult> {
    limits(|facts| {
        facts.clickhouse_disks = Some(ClickhouseDisks {
            readings: vec![disk("clickhouse-0", percent * GB, 100.0 * GB)],
            is_partial: false,
        });
    })
}

/// A server's profile is a place to start: only what is short on it asks for the next one.
#[test]
fn a_server_moves_up_only_for_what_is_short_on_it() -> TestResult {
    use CapacityPlanFit::{Ok as Fit, Over, Tight};
    use CapacityPlanReason::{Fits, LargestShort, Limits};
    use ScaleProfileName::{Large, Medium, Petabyte, Small};
    let healthy = || connections(20.0);
    // What is short, the profile that runs, GB a day, the checks, whether the
    // buffer refuses; then the telemetry's fit, the profile named, and why.
    let cases = [
        ("nothing", Small, 3.0, healthy(), false, Fit, Small, Fits),
        (
            "nothing, past its tier",
            Small,
            20.0,
            healthy(),
            false,
            Tight,
            Small,
            Fits,
        ),
        (
            "nothing, past every tier",
            Small,
            500.0,
            healthy(),
            false,
            Tight,
            Small,
            Fits,
        ),
        (
            "nothing on medium",
            Medium,
            60.0,
            healthy(),
            false,
            Tight,
            Medium,
            Fits,
        ),
        (
            "nothing on the largest",
            Petabyte,
            500.0,
            healthy(),
            false,
            Tight,
            Petabyte,
            Fits,
        ),
        (
            "a limit near its line",
            Small,
            3.0,
            connections(85.0),
            false,
            Fit,
            Medium,
            Limits,
        ),
        (
            "a limit past it",
            Small,
            3.0,
            connections(95.0),
            false,
            Fit,
            Medium,
            Limits,
        ),
        // One up, whatever tier the telemetry is of.
        (
            "a limit, past two tiers",
            Small,
            90.0,
            connections(85.0),
            false,
            Tight,
            Medium,
            Limits,
        ),
        (
            "a limit on medium",
            Medium,
            3.0,
            connections(85.0),
            false,
            Fit,
            Large,
            Limits,
        ),
        (
            "a limit on large",
            Large,
            3.0,
            connections(85.0),
            false,
            Fit,
            Petabyte,
            Limits,
        ),
        (
            "a limit on the largest",
            Petabyte,
            3.0,
            connections(85.0),
            false,
            Fit,
            Petabyte,
            LargestShort,
        ),
        (
            "ClickHouse, within the tier",
            Small,
            3.0,
            healthy(),
            true,
            Over,
            Medium,
            Limits,
        ),
        (
            "ClickHouse, past the tier",
            Small,
            20.0,
            healthy(),
            true,
            Over,
            Medium,
            Limits,
        ),
        (
            "ClickHouse on the largest",
            Petabyte,
            3.0,
            healthy(),
            true,
            Over,
            Petabyte,
            LargestShort,
        ),
        // A profile sizes a new volume only: a disk that fills grows itself.
        (
            "ClickHouse's disk",
            Small,
            3.0,
            disk_used(95.0),
            false,
            Fit,
            Small,
            Fits,
        ),
    ];
    for (short, current, per_day, limits, is_buffer_refusing, fit, recommended, reason) in cases {
        let plan = plan(&PlanFacts {
            is_buffer_refusing,
            ..facts_of(
                telemetry_at(per_day, 30, 15.0, None)?,
                limits,
                helm(current.as_str(), Some(current), "4Ti", 1),
            )?
        });
        assert_eq!(
            row(&plan, "telemetry").map(|row| row.fit),
            Some(fit),
            "{short}"
        );
        assert_eq!(plan.measured.is_telemetry_refused, fit == Over, "{short}");
        assert_eq!(
            (plan.recommended, plan.reason),
            (Some(recommended), reason),
            "{short}"
        );
        assert!(!plan.is_past_largest, "{short}");
        let scale = plan.changes.iter().find_map(|change| change.code.clone());
        assert_eq!(
            scale.is_some_and(|code| code.contains(&format!("--set scale={}", recommended.as_str()))),
            recommended != current,
            "{short}: {:?}",
            plan.changes
        );
    }
    Ok(())
}

/// Telemetry past the largest profile's tier is said only beside a move to it, or what is short on it.
#[test]
fn telemetry_past_every_tier_is_said_where_the_largest_may_not_do() -> TestResult {
    use ScaleProfileName::{Large, Petabyte, Small};
    for (current, per_day, in_use, is_past) in [
        (Some(Petabyte), 401.0, 85.0, true),
        (Some(Petabyte), 401.0, 20.0, false),
        (Some(Petabyte), 400.0, 85.0, false),
        (Some(Large), 401.0, 85.0, true),
        (Some(Large), 401.0, 20.0, false),
        (Some(Small), 401.0, 85.0, false),
        (None, 401.0, 20.0, true),
        (None, 400.0, 20.0, false),
    ] {
        let plan = plan(&facts_of(
            telemetry_at(per_day, 30, 15.0, None)?,
            connections(in_use),
            helm("", current, "4Ti", 1),
        )?);
        assert_eq!(
            plan.is_past_largest, is_past,
            "{current:?} {per_day} {in_use}"
        );
    }
    Ok(())
}

/// Telemetry refused for the buffer on disk asks for a bigger profile only
/// while ClickHouse answers and has room: one that is down or full is mended itself.
#[test]
fn refused_telemetry_counts_while_clickhouse_answers_and_has_room() -> TestResult {
    let unread = limits(|facts| facts.clickhouse_disks = None);
    let partly_read = limits(|facts| {
        if let Some(disks) = facts.clickhouse_disks.as_mut() {
            disks.is_partial = true;
        }
    });
    for (clickhouse, limits, is_refused) in [
        ("has room", disk_used(20.0), true),
        ("is near its limit", disk_used(85.0), false),
        ("is full", disk_used(100.0), false),
        ("does not answer", unread, false),
        ("answers on some replicas", partly_read, false),
    ] {
        let mut facts = facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits,
            helm("small", Some(ScaleProfileName::Small), "4Ti", 1),
        )?;
        facts.is_buffer_refusing = true;
        let plan = plan(&facts);
        assert_eq!(
            plan.measured.is_telemetry_refused, is_refused,
            "{clickhouse}"
        );
        assert_eq!(
            plan.recommended,
            Some(if is_refused {
                ScaleProfileName::Medium
            } else {
                ScaleProfileName::Small
            }),
            "{clickhouse}"
        );
    }
    Ok(())
}

/// Where none was chosen, or which one runs is not known, the tier of the
/// telemetry a day says where to start, whatever is short.
#[test]
fn the_telemetrys_tier_picks_where_no_profile_is_known() -> TestResult {
    use ScaleProfileName::{Large, Medium, Petabyte, Small};
    let untold = PlanInstall {
        kind: InstallKind::Kubernetes,
        helm: None,
        compose: None,
    };
    for (per_day, tier) in [
        (0.0, Small),
        (7.0, Small),
        (7.1, Medium),
        (30.0, Medium),
        (30.1, Large),
        (100.0, Large),
        (100.1, Petabyte),
        (400.0, Petabyte),
        (400.1, Petabyte),
    ] {
        for in_use in [20.0, 95.0] {
            let of = |install: PlanInstall| -> Result<CapacityPlan, chrono::ParseError> {
                Ok(plan(&facts_of(
                    telemetry_at(per_day, 30, 15.0, None)?,
                    connections(in_use),
                    install,
                )?))
            };
            let stock = of(helm("", None, "4Ti", 1))?;
            assert_eq!(
                (
                    stock.current,
                    stock.is_current_known,
                    stock.telemetry_profile
                ),
                (None, true, Small)
            );
            assert_eq!(
                (stock.recommended, stock.reason),
                (Some(tier), CapacityPlanReason::StockDefaults),
                "{per_day}"
            );
            for install in [untold.clone(), PlanInstall::default()] {
                let unknown = of(install)?;
                assert_eq!(
                    (
                        unknown.current,
                        unknown.is_current_known,
                        unknown.telemetry_profile
                    ),
                    (None, false, tier)
                );
                assert_eq!(
                    (unknown.recommended, unknown.reason),
                    (Some(tier), CapacityPlanReason::CurrentUnknown),
                    "{per_day}"
                );
            }
        }
    }
    Ok(())
}

/// What could not be read names no profile, but for a limit that is short.
#[test]
fn a_plan_without_the_telemetry_names_a_profile_only_for_what_is_short() -> TestResult {
    use ScaleProfileName::{Medium, Small};
    let small = || helm("small", Some(Small), "50Gi", 1);
    for (install, limits, recommended, reason) in [
        (
            small(),
            connections(20.0),
            None,
            CapacityPlanReason::Unknown,
        ),
        (small(), Vec::new(), None, CapacityPlanReason::Unknown),
        (
            small(),
            connections(95.0),
            Some(Medium),
            CapacityPlanReason::Limits,
        ),
        (
            helm("", None, "50Gi", 1),
            connections(95.0),
            None,
            CapacityPlanReason::Unknown,
        ),
        (
            PlanInstall::default(),
            connections(95.0),
            None,
            CapacityPlanReason::Unknown,
        ),
    ] {
        let plan = plan(&PlanFacts {
            telemetry: None,
            ..facts_of(telemetry_at(3.0, 30, 15.0, None)?, limits, install)?
        });
        assert_eq!((plan.recommended, plan.reason), (recommended, reason));
        assert_eq!(plan.changes.is_empty(), recommended.is_none());
        assert_eq!(plan.disk, None);
        assert_eq!(
            row(&plan, "telemetry").map(|row| row.fit),
            Some(CapacityPlanFit::Unknown)
        );
    }
    Ok(())
}

#[test]
fn the_telemetry_a_day_is_tight_from_four_fifths_of_the_profiles_tier() -> TestResult {
    let fit = |per_day: f64, busiest: Option<f64>| -> Result<CapacityPlanFit, chrono::ParseError> {
        let telemetry = plan_telemetry(&telemetry_at(per_day, 30, 15.0, busiest)?);
        Ok(telemetry_fit(
            Some(&telemetry),
            ScaleProfileName::Small,
            false,
        ))
    };
    assert_eq!(fit(5.0, None)?, CapacityPlanFit::Ok);
    assert_eq!(fit(6.0, None)?, CapacityPlanFit::Tight);
    assert_eq!(fit(5.0, Some(7.0))?, CapacityPlanFit::Ok);
    assert_eq!(fit(5.0, Some(8.0))?, CapacityPlanFit::Tight);
    assert_eq!(fit(8.0, None)?, CapacityPlanFit::Tight);
    // Refused, it is over, though what was counted cannot be read.
    assert_eq!(
        telemetry_fit(None, ScaleProfileName::Small, true),
        CapacityPlanFit::Over
    );
    // A day in the middle with nothing counted still counts.
    let mut ten = telemetry_at(10.0, 10, 15.0, None)?;
    ten.daily_gb.remove(1);
    assert_eq!(plan_telemetry(&ten).per_day_gb, 9.0);
    Ok(())
}

/// The disks beside the others: each in the plan by what it settles at, and
/// PostgreSQL's by how full it is. A check with nothing to measure is left out.
#[test]
fn the_rows_are_the_checks_that_apply() -> TestResult {
    let plan = plan(&facts_of(
        telemetry_at(3.0, 30, 15.0, None)?,
        limits(|facts| {
            facts.probes = Some(Vec::new());
            facts.has_global_probes = Some(false);
            facts.postgres_disk = Some(PostgresDiskReading {
                total_bytes: Some(100.0 * GB),
                used_bytes: Some(85.0 * GB),
                source: None,
            });
        }),
        helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
    )?);
    let rows: Vec<(&str, CapacityPlanFit, bool)> = plan
        .fits
        .iter()
        .map(|row| (row.resource, row.fit, row.limit.is_some()))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("telemetry", CapacityPlanFit::Ok, false),
            ("clickhouse-disk", CapacityPlanFit::Ok, false),
            ("valkey-memory", CapacityPlanFit::Ok, true),
            ("queue-backlog", CapacityPlanFit::Ok, true),
            ("postgres-connections", CapacityPlanFit::Ok, true),
            ("postgres-disk", CapacityPlanFit::Tight, true),
        ]
    );
    assert_eq!(plan.recommended, Some(ScaleProfileName::Small));
    assert_eq!(plan.reason, CapacityPlanReason::Fits);
    assert_eq!(plan.changes, Vec::new());
    Ok(())
}

/// What ClickHouse's disk settles at, from its partitions where they say, else by the formula.
#[test]
fn clickhouses_disk_is_read_from_its_partitions_and_else_by_the_formula() -> TestResult {
    use ForecastBasis::{Partitions, Samples};
    let telemetry = telemetry_at(20.0, 30, 15.0, None)?;
    // 20 GB a day, a third of it once compressed, kept 15 days and the day being written.
    let formula = 20.0 / 3.0 * 16.0 * GIB;
    let of = |disks: &[ClickhouseDiskReading], install: &PlanInstall| {
        plan_disk(Some(&telemetry), disks, install.helm.as_ref()).ok_or("a disk")
    };
    let one = helm("small", None, "50Gi", 1);
    let both = [
        settling(
            disk("clickhouse-0", 30.0 * GB, 200.0 * GB),
            Partitions,
            Some(80.0 * GB),
        ),
        settling(
            disk("clickhouse-1", 20.0 * GB, 100.0 * GB),
            Partitions,
            Some(70.0 * GB),
        ),
    ];
    // Of the disk that settles nearest its size, not of the one that holds the most.
    let read = of(&both, &one)?;
    assert_eq!(read.basis, SteadyStateBasis::Partitions);
    assert_eq!(read.steady_state_bytes, 70.0 * GB);
    assert_eq!(read.total_bytes, Some(100.0 * GB));
    assert_eq!(read.needed_bytes, 105.0 * GB);
    assert_eq!(read.set_to.as_deref(), Some("110Gi"));
    // What the partitions say needs no usage counts.
    let uncounted = plan_disk(None, &both, None).ok_or("a disk")?;
    assert_eq!(uncounted, read);
    // Hourly samples, and partitions that do not settle, leave the formula, on the smallest disk.
    for unsaid in [
        settling(
            disk("clickhouse-0", GB, 300.0 * GB),
            Samples,
            Some(80.0 * GB),
        ),
        settling(disk("clickhouse-0", GB, 300.0 * GB), Partitions, None),
        disk("clickhouse-0", GB, 300.0 * GB),
    ] {
        let worked_out = of(&[unsaid, disk("clickhouse-1", GB, 200.0 * GB)], &one)?;
        assert_eq!(worked_out.basis, SteadyStateBasis::Formula);
        assert!((worked_out.steady_state_bytes - formula).abs() < 1.0);
        assert_eq!(worked_out.total_bytes, Some(200.0 * GB));
        assert_eq!(worked_out.set_to, None);
    }
    // No disk read, or one with no size: the volume the chart sets. The data spreads over the shards.
    for disks in [Vec::new(), vec![disk("clickhouse-0", 0.0, 0.0)]] {
        let four = of(&disks, &helm("large", None, "50Gi", 4))?;
        assert!((four.steady_state_bytes - formula / 4.0).abs() < 1.0);
        assert_eq!(four.total_bytes, Some(50.0 * GIB));
        assert_eq!(four.set_to, None);
    }
    // Neither the disk nor the volume: what it settles at, and no size to set.
    let sizeless = plan_disk(Some(&telemetry), &[], None).ok_or("a disk")?;
    assert_eq!((sizeless.total_bytes, sizeless.set_to), (None, None));
    // Neither the partitions nor the telemetry: nothing to say.
    assert_eq!(plan_disk(None, &[disk("clickhouse-0", GB, GB)], None), None);
    Ok(())
}

#[test]
fn a_disk_has_room_for_half_again_what_it_settles_at() {
    for (total, fit) in [
        (Some(150.0), CapacityPlanFit::Ok),
        (Some(149.0), CapacityPlanFit::Tight),
        (Some(130.0), CapacityPlanFit::Tight),
        (Some(129.0), CapacityPlanFit::Over),
        (None, CapacityPlanFit::Unknown),
    ] {
        assert_eq!(disk_fit(100.0, total), fit, "{total:?}");
    }
}

/// The servers whose plans `tests/fixtures/capacity_plans.json` holds, by name.
fn servers() -> Result<BTreeMap<&'static str, PlanFacts>, chrono::ParseError> {
    use ScaleProfileName::{Large, Medium, Petabyte, Small};
    // The two checks the answers show, with PostgreSQL's connections in use to a share.
    let checks = |in_use: f64| -> Vec<CapacityResult> {
        let shown = [
            CapacityCheck::PostgresConnections,
            CapacityCheck::ClickhouseDisk,
        ];
        let mut checks = connections(in_use);
        checks.retain(|check| shown.contains(&check.check));
        checks
    };
    let server = |per_day: f64, in_use: f64, install: PlanInstall| {
        facts_of(
            telemetry_at(per_day, 30, 15.0, None)?,
            checks(in_use),
            install,
        )
    };
    let small = |volume: &str| helm("small", Some(Small), volume, 1);
    let on_altinity = |profile: ScaleProfileName, volume: &str, shards: u32| {
        let mut install = helm(profile.as_str(), Some(profile), volume, shards);
        if let Some(helm) = install.helm.as_mut() {
            helm.clickhouse_volume_setting = Some(ALTINITY_CLICKHOUSE_VOLUME_SETTING.to_string());
        }
        install
    };
    let of_kind = |kind: InstallKind| PlanInstall {
        kind,
        ..PlanInstall::default()
    };
    let compose = |facts: ComposeInstallFacts| PlanInstall {
        compose: Some(facts),
        ..of_kind(InstallKind::DockerCompose)
    };
    let tiers: Vec<String> = MEDIUM_COMPOSE_TIERS
        .iter()
        .map(|tier| tier.service.to_string())
        .collect();
    let medium_on_compose = ComposeInstallFacts {
        compose_file: Some("docker-compose.yml:docker-compose.scale.yml".to_string()),
        compose_profiles: Some(tiers.join(",")),
        path_separator: None,
        has_scale_overlay: true,
        tiers_handed_work: tiers,
    };
    let mut elsewhere = small("50Gi");
    if let Some(helm) = elsewhere.helm.as_mut() {
        helm.clickhouse_volume_setting = None;
        helm.clickhouse_volume_size = None;
    }
    let partitions = |host: &str, used: f64, settles_at: f64| {
        settling(
            disk(host, used * GB, 100.0 * GB),
            ForecastBasis::Partitions,
            Some(settles_at * GB),
        )
    };
    Ok(BTreeMap::from([
        ("fits", server(3.0, 20.0, small("50Gi"))?),
        ("past-its-tier", server(20.0, 20.0, small("200Gi"))?),
        ("disk-too-small", server(20.0, 20.0, small("50Gi"))?),
        (
            "disk-by-its-partitions",
            PlanFacts {
                clickhouse_disks: vec![
                    partitions("clickhouse-0", 20.0, 40.0),
                    partitions("clickhouse-1", 30.0, 70.0),
                ],
                ..server(3.0, 20.0, small("50Gi"))?
            },
        ),
        ("short-of-connections", server(20.0, 95.0, small("50Gi"))?),
        (
            "telemetry-refused",
            PlanFacts {
                is_buffer_refusing: true,
                ..server(20.0, 20.0, small("200Gi"))?
            },
        ),
        (
            "large-short-on-altinity",
            facts_of(
                telemetry_at(200.0, 30, 90.0, None)?,
                checks(95.0),
                on_altinity(Large, "1Ti", 2),
            )?,
        ),
        (
            "largest-short",
            server(200.0, 95.0, on_altinity(Petabyte, "4Ti", 4))?,
        ),
        (
            "auto",
            server(20.0, 20.0, helm("auto", Some(Medium), "200Gi", 1))?,
        ),
        (
            "stock-defaults",
            server(1.0, 20.0, helm("", None, "25Gi", 1))?,
        ),
        (
            "stock-defaults-past-every-tier",
            server(500.0, 20.0, helm("", None, "4Ti", 1))?,
        ),
        (
            "chart-untold",
            server(20.0, 20.0, of_kind(InstallKind::Kubernetes))?,
        ),
        (
            "clickhouse-of-its-own",
            PlanFacts {
                clickhouse_disks: vec![disk("clickhouse.example.com", 10.0 * GIB, 50.0 * GIB)],
                ..server(20.0, 20.0, elsewhere)?
            },
        ),
        (
            "compose-short",
            server(3.0, 95.0, compose(ComposeInstallFacts::default()))?,
        ),
        (
            "compose-medium-short",
            server(20.0, 95.0, compose(medium_on_compose))?,
        ),
        (
            "compose-disk-too-small",
            PlanFacts {
                clickhouse_disks: vec![disk("clickhouse", 5.0 * GIB, 20.0 * GIB)],
                ..server(3.0, 20.0, compose(ComposeInstallFacts::default()))?
            },
        ),
        (
            "quickstart-short",
            server(3.0, 95.0, of_kind(InstallKind::DockerComposeQuickstart))?,
        ),
        (
            "install-unknown",
            server(20.0, 20.0, PlanInstall::default())?,
        ),
        (
            "nothing-read",
            PlanFacts {
                telemetry: None,
                limits: Vec::new(),
                monitors: None,
                probes: None,
                ..server(3.0, 20.0, small("50Gi"))?
            },
        ),
    ]))
}

/// The answers the page's tests word and draw, and `Tests/Ops/CapacityPlan.test.js`
/// holds to the chart, the sizing pages and Docker Compose, are this module's:
/// the profiles, the config.env lines that move each server in the file to
/// medium, and the plan of each of [`servers`]. To write them again:
/// `UPDATE_CAPACITY_PLANS_FIXTURE=1 cargo nextest run -p ou-admin --lib`.
#[test]
fn the_answers_the_page_and_the_ops_tests_read_are_the_plans() -> TestResult {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/capacity_plans.json"
    );
    let read = || -> Result<Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    };
    let mut lines = Vec::new();
    for state in read()?["composeLines"].as_array().ok_or("composeLines")? {
        let compose: ComposeInstallFacts = serde_json::from_value(state["compose"].clone())?;
        lines.push(json!({
            "lines": compose_lines(&compose, ScaleProfileName::Medium),
            "compose": compose,
        }));
    }
    let profiles: Vec<Value> = ScaleProfileName::ALL
        .into_iter()
        .map(|profile| {
            let tiers = profile.compose_tiers().map(|tiers| {
                tiers
                    .iter()
                    .map(|tier| {
                        json!({
                            "service": tier.service,
                            "replicasSetting": tier.replicas_setting,
                            "replicas": tier.replicas,
                        })
                    })
                    .collect::<Vec<Value>>()
            });
            json!({
                "name": profile,
                "telemetryUpToGbPerDay": profile.telemetry_up_to_gb_per_day(),
                "composeTiers": tiers,
            })
        })
        .collect();
    let mut plans = serde_json::Map::new();
    for (name, facts) in servers()? {
        plans.insert(name.to_string(), serde_json::to_value(plan(&facts))?);
    }
    let answers = json!({
        "profiles": profiles,
        "storage": {
            "compression": TELEMETRY_COMPRESSION,
            "retentionDays": TELEMETRY_RETENTION_DAYS,
            "headroom": TELEMETRY_HEADROOM,
        },
        "composeLines": lines,
        "plans": plans,
    });
    if std::env::var("UPDATE_CAPACITY_PLANS_FIXTURE").as_deref() == Ok("1") {
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&answers)?),
        )?;
    }
    let held = read()?;
    for (name, plan) in answers["plans"].as_object().ok_or("plans")? {
        assert_eq!(&held["plans"][name], plan, "{name}");
    }
    assert_eq!(held, answers);
    Ok(())
}

/// The volume a plan sets holds what it is to hold, on the share its file system leaves.
#[test]
fn the_size_a_plan_sets_holds_what_the_disk_needs() -> TestResult {
    let mut sized = 0;
    for (name, facts) in servers()? {
        let plan = plan(&facts);
        let Some((disk, size)) = plan
            .disk
            .as_ref()
            .and_then(|disk| Some((disk, disk.set_to.as_deref()?)))
        else {
            continue;
        };
        let size = read_quantity_bytes(Some(size)).ok_or(name)?;
        assert!(
            size * VOLUME_FILE_SYSTEM_SHARE >= disk.needed_bytes,
            "{name}"
        );
        assert!(disk.total_bytes.is_some_and(|total| size > total), "{name}");
        sized += 1;
    }
    assert_eq!(sized, 6);
    Ok(())
}

#[test]
fn a_docker_compose_server_says_how_npm_start_ran_it_and_its_plan_knows_its_profile() -> TestResult
{
    // What docker-compose.base.yml and the scale overlay hand the app, with
    // config.env's lines for the overlay's tiers (#15298).
    let medium_env = EnvSource::from_pairs([
        ("INSTALLED_WITH", "docker-compose"),
        (
            "ONEUPTIME_COMPOSE_FILE",
            " docker-compose.yml:docker-compose.scale.yml ",
        ),
        (
            "ONEUPTIME_COMPOSE_PROFILES",
            "worker,critical-worker,telemetry-writer,pgbouncer",
        ),
        ("ONEUPTIME_COMPOSE_PATH_SEPARATOR", ""),
        ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "true"),
        ("DISABLE_QUEUE_WORKERS", "TRUE"),
        ("WORKER_QUEUES", "-critical"),
        ("TELEMETRY_WRITER_URL", "http://Telemetry-Writer:3002"),
        ("DATABASE_HOST", " PgBouncer "),
    ]);
    let install = PlanInstall::from_env(&medium_env);
    assert_eq!(install.kind, InstallKind::DockerCompose);
    assert_eq!(install.helm, None);
    let facts = install.compose.clone().ok_or("no compose facts")?;
    assert_eq!(
        facts,
        ComposeInstallFacts {
            compose_file: Some("docker-compose.yml:docker-compose.scale.yml".to_string()),
            compose_profiles: Some("worker,critical-worker,telemetry-writer,pgbouncer".to_string()),
            path_separator: None,
            has_scale_overlay: true,
            tiers_handed_work: ["worker", "critical-worker", "telemetry-writer", "pgbouncer"]
                .iter()
                .map(|tier| (*tier).to_string())
                .collect(),
        }
    );
    assert_eq!(compose_profile(&facts), ScaleProfileName::Medium);
    // Medium runs, and nothing on this server is short: nothing is to change.
    let medium = plan(&facts_of(
        telemetry_at(20.0, 30, 15.0, None)?,
        limits(|_| {}),
        install,
    )?);
    assert!(medium.is_current_known);
    assert_eq!(medium.current, Some(ScaleProfileName::Medium));
    assert_eq!(medium.recommended, Some(ScaleProfileName::Medium));
    assert_eq!(medium.changes, Vec::new());

    // The stock install: no overlay, so small, whatever config.env hands work to.
    let stock = PlanInstall::from_env(&EnvSource::from_pairs([
        ("INSTALLED_WITH", "docker-compose"),
        ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "false"),
        ("DISABLE_QUEUE_WORKERS", "true"),
    ]));
    let stock_facts = stock.compose.ok_or("no compose facts")?;
    assert_eq!(stock_facts.tiers_handed_work, vec!["worker".to_string()]);
    assert_eq!(compose_profile(&stock_facts), ScaleProfileName::Small);
    // The overlay with a tier left to the app: small too.
    let mut partly = facts.clone();
    partly
        .tiers_handed_work
        .retain(|tier| tier != "telemetry-writer");
    assert_eq!(compose_profile(&partly), ScaleProfileName::Small);
    // A telemetry writer elsewhere, or a host named otherwise, is no tier of the overlay's.
    for url in ["http://writers.internal:3002", "telemetry-writer:3002", ""] {
        let env = EnvSource::from_pairs([("TELEMETRY_WRITER_URL", url)]);
        assert_eq!(tiers_handed_work(&env), Vec::<String>::new(), "{url}");
    }
    // The quickstart, and Kubernetes, say nothing of Compose's files.
    for kind in [
        vec![
            ("INSTALLED_WITH", "docker-compose-quickstart"),
            ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "true"),
        ],
        vec![
            ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
            ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "true"),
        ],
    ] {
        assert_eq!(
            PlanInstall::from_env(&EnvSource::from_pairs(kind)).compose,
            None
        );
    }
    Ok(())
}

#[test]
fn the_days_a_plan_reads_are_the_last_30_complete_utc_days() -> TestResult {
    let (start, end) = plan_window(now()?);
    assert_eq!(
        start.to_rfc3339_opts(SecondsFormat::Secs, true),
        "2026-11-06T00:00:00Z"
    );
    assert_eq!(
        end.to_rfc3339_opts(SecondsFormat::Secs, true),
        "2026-12-06T00:00:00Z"
    );
    // Counted from the first day counted to the last; a day outside the window is not read.
    let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc));
    let facts = telemetry_facts(
        (start, end),
        &[
            (at("2026-11-20T00:00:00Z")?, Some(2.0)),
            (at("2026-11-22T00:00:00Z")?, Some(4.0)),
            (at("2026-12-06T00:00:00Z")?, Some(100.0)),
            (at("2026-11-21T00:00:00Z")?, None),
        ],
        Some(90.0),
    );
    assert_eq!(
        (facts.start_day.as_str(), facts.end_day.as_str(), facts.days),
        ("2026-11-20", "2026-11-22", 3)
    );
    assert_eq!(
        facts.daily_gb,
        vec![
            ("2026-11-20".to_string(), 2.0),
            ("2026-11-22".to_string(), 4.0)
        ]
    );
    assert_eq!(facts.gb_days_on_disk, 90.0);
    // Nothing counted: the whole window.
    let none = telemetry_facts((start, end), &[], None);
    assert_eq!(
        (none.start_day.as_str(), none.end_day.as_str(), none.days),
        ("2026-11-06", "2026-12-05", 30)
    );
    Ok(())
}

#[test]
fn the_critical_queues_left_to_critical_workers_are_read_from_worker_queues() {
    let left =
        |value: &str| left_to_critical_workers(&EnvSource::from_pairs([("WORKER_QUEUES", value)]));
    assert_eq!(left("all,-critical"), CRITICAL_WORKER_QUEUES.to_vec());
    assert_eq!(
        left("all, -MonitorIngest, -Telemetry"),
        vec!["MonitorIngest"]
    );
    assert_eq!(left("WorkerCritical"), Vec::<String>::new());
    assert_eq!(
        left_to_critical_workers(&EnvSource::new()),
        Vec::<String>::new()
    );
}

#[test]
fn quantities_volumes_and_the_install_are_read_from_what_the_server_was_told() {
    let units = [
        ("Ki", "k"),
        ("Mi", "M"),
        ("Gi", "G"),
        ("Ti", "T"),
        ("Pi", "P"),
        ("Ei", "E"),
    ];
    for ((binary, decimal), power) in units.into_iter().zip(1..) {
        for (unit, base) in [(binary, 1024.0_f64), (decimal, 1000.0)] {
            let size = format!("50{unit}");
            let bytes = 50.0 * base.powi(power);
            assert_eq!(read_quantity_bytes(Some(&size)), Some(bytes), "{size}");
        }
    }
    assert_eq!(read_quantity_bytes(Some("1.5Ti")), Some(1.5 * GIB * 1024.0));
    assert_eq!(read_quantity_bytes(Some("1024")), Some(1024.0));
    assert_eq!(read_quantity_bytes(Some(" 3k ")), Some(3000.0));
    for none in [
        "lots", "", "50 Gi", "50gi", "-1Gi", ".5Gi", "1.Gi", "1.2.3Gi",
    ] {
        assert_eq!(read_quantity_bytes(Some(none)), None, "{none}");
    }
    assert_eq!(read_quantity_bytes(None), None);
    // In steps of 10Gi, and of 100Gi from 1000Gi, on the share a file system leaves.
    assert_eq!(volume_size_for(97.0 * GIB, None), "100Gi");
    assert_eq!(volume_size_for(100.0 * GIB, Some(50.0 * GIB)), "110Gi");
    assert_eq!(volume_size_for(960.0 * GIB, None), "990Gi");
    assert_eq!(volume_size_for(1000.0 * GIB, None), "1100Gi");
    // Always above the size it has: a volume grows, and cannot shrink.
    assert_eq!(volume_size_for(10.0 * GIB, Some(200.0 * GIB)), "210Gi");
    assert_eq!(volume_size_for(0.0, None), "10Gi");
    let env = EnvSource::from_pairs([
        ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
        ("ONEUPTIME_SCALE_PROFILE", "Medium"),
        ("ONEUPTIME_SCALE", "auto"),
        (
            "ONEUPTIME_CLICKHOUSE_VOLUME_SETTING",
            CLICKHOUSE_VOLUME_SETTING,
        ),
        ("ONEUPTIME_CLICKHOUSE_VOLUME_SIZE", "200Gi"),
        ("ONEUPTIME_CLICKHOUSE_SHARDS", "2"),
        ("ONEUPTIME_HELM_CHART_VERSION", "9.1.0"),
        ("HELM_RELEASE_NAME", "oneuptime"),
        ("POD_NAMESPACE", "Not A Name"),
    ]);
    let install = PlanInstall::from_env(&env);
    assert_eq!(install.kind, InstallKind::Kubernetes);
    let helm = install.helm.unwrap_or_else(|| HelmInstall {
        scale: String::new(),
        profile: None,
        release: None,
        namespace: None,
        chart_version: None,
        clickhouse_volume_setting: None,
        clickhouse_volume_size: None,
        clickhouse_shards: 0,
    });
    assert_eq!(helm.profile, Some(ScaleProfileName::Medium));
    assert_eq!(helm.scale, "auto");
    assert_eq!(helm.release.as_deref(), Some("oneuptime"));
    assert_eq!(helm.namespace, None);
    assert_eq!(helm.chart_version.as_deref(), Some("9.1.0"));
    assert_eq!(helm.clickhouse_volume_size.as_deref(), Some("200Gi"));
    assert_eq!(helm.clickhouse_shards, 2);
    // The chart told nothing: none.
    assert_eq!(
        HelmInstall::from_env(&EnvSource::from_pairs([("KUBERNETES_SERVICE_HOST", "x")])),
        None
    );
    // How Docker Compose runs is read (#15298): told nothing, a stock
    // install, which runs small.
    let compose = PlanInstall::from_env(&EnvSource::from_pairs([(
        "INSTALLED_WITH",
        "docker-compose",
    )]));
    assert_eq!(compose.kind, InstallKind::DockerCompose);
    assert_eq!(compose.compose, Some(ComposeInstallFacts::default()));
    assert_eq!(
        compose.compose.as_ref().map(compose_profile),
        Some(ScaleProfileName::Small)
    );
}
