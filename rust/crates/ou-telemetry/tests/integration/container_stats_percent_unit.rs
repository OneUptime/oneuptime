//! `ContainerStatsPercentUnit` (`ou_telemetry::container_stats_percent_unit`):
//! Node's cases (`ContainerStatsPercentUnit.test.ts`).
//!
//! The docker_stats and podman_stats receivers send their CPU and memory
//! percents as 0-100 but declare the unit "1", a 0-1 fraction. Ingest records
//! the unit their numbers are in, "%", for those receivers only (told apart by
//! the instrumentation scope), and nothing else.

use ou_telemetry::container_stats_percent_unit::{
    is_percent_declared_as_fraction, keeps_stored_percent_unit, stored_unit,
    CONTAINER_STATS_PERCENT_METRIC_NAMES, DOCKER_STATS_RECEIVER_SCOPE_NAME,
    PODMAN_STATS_RECEIVER_SCOPE_NAME,
};

const KUBELETSTATS_SCOPE: &str =
    "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/kubeletstatsreceiver";

#[test]
fn a_receivers_percent_declared_1_is_stored_as_percent() {
    let cases = [
        (
            DOCKER_STATS_RECEIVER_SCOPE_NAME,
            "container.cpu.utilization",
        ),
        (DOCKER_STATS_RECEIVER_SCOPE_NAME, "container.memory.percent"),
        ("otelcol/dockerstatsreceiver", "container.cpu.utilization"),
        ("otelcol/dockerstatsreceiver", "container.memory.percent"),
        (PODMAN_STATS_RECEIVER_SCOPE_NAME, "container.cpu.percent"),
        (PODMAN_STATS_RECEIVER_SCOPE_NAME, "container.memory.percent"),
        ("otelcol/podmanreceiver", "container.cpu.percent"),
        ("otelcol/podmanreceiver", "container.memory.percent"),
    ];
    for (scope, metric) in cases {
        assert_eq!(
            stored_unit(Some(scope), metric, Some("1")),
            Some("%"),
            "{scope} {metric}"
        );
        assert!(
            is_percent_declared_as_fraction(Some(scope), metric, Some("1")),
            "{scope} {metric}"
        );
    }
}

#[test]
fn the_metric_name_is_matched_lowercased_and_stray_spaces_do_not_matter() {
    let scope = format!(" {DOCKER_STATS_RECEIVER_SCOPE_NAME} ");
    assert_eq!(
        stored_unit(Some(&scope), "Container.Memory.Percent", Some(" 1 ")),
        Some("%")
    );
    // JS's trim: a no-break space and a BOM are trimmed, U+0085 is not.
    let scope = format!("\u{a0}{DOCKER_STATS_RECEIVER_SCOPE_NAME}\u{feff}");
    assert_eq!(
        stored_unit(Some(&scope), "container.memory.percent", Some("1")),
        Some("%")
    );
    assert_eq!(
        stored_unit(
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.memory.percent",
            Some("1\u{85}")
        ),
        Some("1\u{85}")
    );
}

#[test]
fn everything_else_keeps_its_declared_unit() {
    let cases: [(Option<&str>, &str, Option<&str>); 13] = [
        // Kubernetes: container.cpu.utilization is CPU cores, declared "1".
        (
            Some(KUBELETSTATS_SCOPE),
            "container.cpu.utilization",
            Some("1"),
        ),
        // Nothing says whose metric this is.
        (None, "container.memory.percent", Some("1")),
        (Some(""), "container.cpu.utilization", Some("1")),
        (
            Some("my.company/collector"),
            "container.memory.percent",
            Some("1"),
        ),
        // A docker_stats metric declared "1" that is not a percent.
        (
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.cpu.shares",
            Some("1"),
        ),
        // podman_stats sends no container.cpu.utilization; docker_stats no container.cpu.percent.
        (
            Some(PODMAN_STATS_RECEIVER_SCOPE_NAME),
            "container.cpu.utilization",
            Some("1"),
        ),
        (
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.cpu.percent",
            Some("1"),
        ),
        // Units that already say what they are.
        (
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.memory.percent",
            Some("%"),
        ),
        (
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.cpu.usage.total",
            Some("ns"),
        ),
        (
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.memory.usage.total",
            Some("By"),
        ),
        // No unit: nothing to correct.
        (
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.memory.percent",
            None,
        ),
        (
            Some(DOCKER_STATS_RECEIVER_SCOPE_NAME),
            "container.memory.percent",
            Some(""),
        ),
        // Kubernetes' cores still read as their declared "1".
        (
            Some(KUBELETSTATS_SCOPE),
            "container.cpu.utilization",
            Some(" 1 "),
        ),
    ];
    for (scope, metric, declared) in cases {
        assert_eq!(
            stored_unit(scope, metric, declared),
            declared,
            "{scope:?} {metric} {declared:?}"
        );
        assert!(
            !is_percent_declared_as_fraction(scope, metric, declared),
            "{scope:?} {metric} {declared:?}"
        );
    }
}

#[test]
fn a_stored_percent_stays_when_another_producer_declares_1() {
    for metric in CONTAINER_STATS_PERCENT_METRIC_NAMES {
        assert!(
            keeps_stored_percent_unit(metric, Some("%"), Some("1")),
            "{metric}"
        );
    }
}

#[test]
fn any_other_unit_change_is_not_held_back() {
    let cases: [(&str, Option<&str>, Option<&str>); 9] = [
        // The upgrade: an old agent's "1" becomes "%".
        ("container.cpu.utilization", Some("1"), Some("%")),
        ("container.memory.percent", Some("1"), Some("%")),
        // A first unit, or the same one.
        ("container.cpu.utilization", Some(""), Some("%")),
        ("container.cpu.utilization", None, Some("1")),
        ("container.cpu.utilization", Some("%"), Some("%")),
        ("container.cpu.utilization", Some("1"), Some("1")),
        // Any other unit change, or any other metric, goes through as before.
        ("container.cpu.utilization", Some("%"), Some("ns")),
        ("system.cpu.utilization", Some("%"), Some("1")),
        ("http.server.duration", Some("%"), Some("1")),
    ];
    for (metric, stored, incoming) in cases {
        assert!(
            !keeps_stored_percent_unit(metric, stored, incoming),
            "{metric} {stored:?} {incoming:?}"
        );
    }
    assert!(!keeps_stored_percent_unit(
        "container.cpu.utilization",
        Some("%"),
        None
    ));
}

#[test]
fn the_names_are_matched_lowercased_and_trimmed() {
    assert!(keeps_stored_percent_unit(
        " Container.CPU.Utilization ",
        Some(" % "),
        Some(" 1 ")
    ));
}

#[test]
fn it_covers_exactly_the_receivers_percents() {
    let mut names = CONTAINER_STATS_PERCENT_METRIC_NAMES.to_vec();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "container.cpu.percent",
            "container.cpu.utilization",
            "container.memory.percent"
        ]
    );
}
