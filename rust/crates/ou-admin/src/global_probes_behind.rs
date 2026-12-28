//! The global probes that are behind, as OneUptime Health says them
//! (#14998, the `global-probes` row of table 2; the Node release's
//! `probeFindings`, #9488, #9499, #11543, #12962).
//!
//! Each connected global probe behind on its monitors' checks, or its
//! network devices' polls, is worth a look, the one behind longest first:
//! `global-probe-behind-<id>` and `global-probe-devices-behind-<id>`, read
//! by the rules `Probe:UpdateBehind` keeps (`crate::probe_behind`), with how
//! far behind once that is known. Its fix names the setting that gives it
//! more room, in the words of how it runs, as its copies heard from in the
//! last three minutes say ([`run_by`]):
//!
//! - a probe Docker Compose runs: its own setting in `config.env` (probe-2's
//!   `GLOBAL_PROBE_2_*`, never probe-1's), or the quickstart's `.env`;
//! - one the Helm chart runs: its own values, `probes.<name>`, and the
//!   maximum of its autoscaler when that runs as many replicas as it may;
//! - one run by hand: the `PROBE_*` variables the probe reads;
//! - one nobody heard from: the install's own fix, both probes' settings.
//!
//! A probe behind on its network devices is told what to set, when
//! OneUptime can tell what it needs to keep up ([`DevicePollCapacity`], read
//! through a [`DevicePollCapacitySource`] as its page reads it): how many
//! devices it polls a minute against how many it needs to, and how many
//! copies, each polling how many at once (#11880). While App replicas
//! refuse the probes their work, nothing on the probe would help, and the
//! fix says so.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use serde_json::Value;
use uuid::Uuid;

use crate::health_catalogue::{catalogue, finding, HealthFinding, HealthPlural};
use crate::probe_behind::{GlobalProbeBehind, BEHIND_ON_DEVICE_POLLS};
use crate::probe_fleet::{Autoscaler, HelmDeployment, ReplicaDiagnostics};
use crate::status_health::InstallationHealthLevel;
use crate::upgrade_health::behind_by_amount;

/// Behind on its monitors' checks (`GlobalProbeBehind`).
pub const GLOBAL_PROBE_BEHIND: &str = "global-probe-behind";
/// Behind on its network devices' polls (`GlobalProbeDevicesBehind`).
pub const GLOBAL_PROBE_DEVICES_BEHIND: &str = "global-probe-devices-behind";

/// A copy heard from on `/alive` within this is running (`LIVE_COPY_WITHIN_MS`).
pub const LIVE_COPY_WITHIN_MS: i64 = 3 * 60 * 1000;

/// The standalone quickstart's probe-1, whose settings its `.env` holds
/// (`QUICKSTART_PROBE_CONFIG_ENV_PREFIX`).
const QUICKSTART_PROBE_CONFIG_ENV_PREFIX: &str = "GLOBAL_PROBE_1";

/// How a probe is run, as its copies heard from lately say
/// (`getProbeHelmDeployment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeRunBy {
    /// No copy was heard from lately: OneUptime cannot tell.
    Unknown,
    /// One says it is not the chart's, or the copies do not say alike: one
    /// Docker Compose runs, one run by hand, one from before they said.
    NotTheChart,
    /// The Helm chart runs every copy heard from, alike.
    Chart {
        /// Its values and its autoscaler.
        helm: HelmDeployment,
        /// How many copies were heard from.
        running: u64,
    },
}

/// What a probe behind on its network devices needs to keep up, as its page
/// says it (`ProbeDevicePollCapacity`, #11880).
#[derive(Debug, Clone, PartialEq)]
pub struct DevicePollCapacity {
    /// It polls its devices faster than they ask: it is catching up
    /// (`CatchingUp`); else slower (`NeedsMore`).
    pub is_catching_up: bool,
    /// The devices the probe polls (`deviceCount`).
    pub device_count: u64,
    /// The devices it polled a minute while behind.
    pub polls_per_minute: f64,
    /// The polls its devices ask for a minute, each polled on time.
    pub polls_due_per_minute: f64,
    /// How many copies to run, when the copies said how many they may poll at once.
    pub suggested_copies: Option<u64>,
    /// How many devices each may poll at once, then.
    pub suggested_polls_at_once_each: Option<u64>,
}

impl DevicePollCapacity {
    /// The capacity as `GET /probe/:id/device-poll-capacity` answers it;
    /// `None` when OneUptime cannot tell (`Unknown`), as Node's
    /// `withDevicePollCapacity` left it out.
    pub fn read(answer: &Value) -> Option<Self> {
        let is_catching_up = match answer.get("verdict").and_then(Value::as_str)? {
            "CatchingUp" => true,
            "NeedsMore" => false,
            _ => return None,
        };
        let number = |key: &str| answer.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let whole = |key: &str| answer.get(key).and_then(Value::as_u64);
        Some(Self {
            is_catching_up,
            device_count: whole("deviceCount").unwrap_or(0),
            polls_per_minute: number("pollsPerMinute"),
            polls_due_per_minute: number("pollsDuePerMinute"),
            suggested_copies: whole("suggestedCopies"),
            suggested_polls_at_once_each: whole("suggestedPollsAtOnceEach"),
        })
    }
}

/// Where what a global probe behind on its network devices needs to keep up
/// is read: the probe's own page's reading (`ProbeDevicePollCapacityReader`),
/// which another crate holds.
#[async_trait]
pub trait DevicePollCapacitySource: Send + Sync {
    /// What `probe_id` needs to keep up, when OneUptime can tell.
    async fn capacity(&self, probe_id: Uuid) -> Option<DevicePollCapacity>;
}

/// A count a fix says roughly: whole under a hundred, else to its two first
/// digits (`ProbeDevicePollCapacityUtil.roughly`).
pub fn roughly(value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    if value < 100.0 {
        return (value.round() as u64).max(1);
    }
    let scale = 10_f64.powf(value.log10().floor() - 1.0);
    ((value / scale).round() * scale) as u64
}

/// A global probe behind on one kind of its work, with whose settings it is
/// set by and how it is run, as its copies say.
#[derive(Debug, Clone, PartialEq)]
pub struct BehindProbe {
    /// What `Probe:UpdateBehind` keeps of it.
    pub behind: GlobalProbeBehind,
    /// Whose settings in `config.env` it is set by, when every copy heard
    /// from lately says the same (`getProbeConfigEnvPrefix`).
    pub config_env_prefix: Option<String>,
    /// How it is run.
    pub run_by: ProbeRunBy,
    /// What it needs to keep up, for one behind on its network devices,
    /// when OneUptime can tell.
    pub capacity: Option<DevicePollCapacity>,
}

/// When OneUptime last heard from a copy, on its own clock (`getReplicaHeardAtMs`).
fn heard_at(replica: &ReplicaDiagnostics) -> DateTime<Utc> {
    replica.received_at.unwrap_or(replica.reported_at)
}

/// Whose settings a probe is set by, and how it is run, from its copies
/// heard from within [`LIVE_COPY_WITHIN_MS`] of `now`
/// (`GlobalProbesBehind.withConfigEnvPrefixes`).
pub fn run_by(replicas: &[ReplicaDiagnostics], now: DateTime<Utc>) -> (Option<String>, ProbeRunBy) {
    let live: Vec<&ReplicaDiagnostics> = replicas
        .iter()
        .filter(|replica| (now - heard_at(replica)).num_milliseconds() <= LIVE_COPY_WITHIN_MS)
        .collect();
    // The prefix every live copy says, or none when one says none or another.
    let mut prefix: Option<&str> = None;
    let mut is_one_prefix = true;
    for replica in &live {
        match (replica.config_env_prefix.as_deref(), prefix) {
            (None, _) => is_one_prefix = false,
            (Some(said), Some(known)) if said != known => is_one_prefix = false,
            (Some(said), _) => prefix = Some(said),
        }
    }
    let prefix = prefix.filter(|_| is_one_prefix).map(str::to_string);
    let mut instances: Vec<&str> = live
        .iter()
        .map(|replica| replica.instance_id.as_str())
        .collect();
    instances.sort_unstable();
    instances.dedup();
    let Some(first) = live.first() else {
        return (prefix, ProbeRunBy::Unknown);
    };
    let run_by = match &first.helm_deployment {
        Some(helm)
            if live
                .iter()
                .all(|replica| replica.helm_deployment.as_ref() == Some(helm)) =>
        {
            ProbeRunBy::Chart {
                helm: helm.clone(),
                running: u64::try_from(instances.len()).unwrap_or(u64::MAX),
            }
        }
        _ => ProbeRunBy::NotTheChart,
    };
    (prefix, run_by)
}

/// A fix and what fills it in (`ProbeFixWords`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeFix {
    fix: String,
    values: Vec<(&'static str, String)>,
}

/// `probes.<name>.keda` or `probes.<name>.autoscaling`: where its autoscaler
/// is set (`autoscalerPath`).
fn autoscaler_path(helm: &HelmDeployment) -> String {
    match helm.autoscaler {
        Autoscaler::Keda => format!("{}.keda", helm.values_path),
        _ => format!("{}.autoscaling", helm.values_path),
    }
}

/// A behind probe's fix in the words of how it is run, when the chart runs
/// it or nobody does; `None` when OneUptime cannot tell. On the standalone
/// quickstart, which has no Helm chart, a probe the chart says it runs
/// reads as one run by hand (`getProbeFixOnDeployment`).
fn fix_on_deployment(
    run_by: &ProbeRunBy,
    is_device_polls: bool,
    install_kind: InstallKind,
) -> Option<ProbeFix> {
    let catalogue = catalogue();
    let custom = || ProbeFix {
        fix: catalogue
            .word(if is_device_polls {
                "customProbeFix.devicePolls"
            } else {
                "customProbeFix.monitorChecks"
            })
            .to_string(),
        values: Vec::new(),
    };
    let (helm, running) = match run_by {
        ProbeRunBy::Unknown => return None,
        ProbeRunBy::NotTheChart => return Some(custom()),
        ProbeRunBy::Chart { .. } if install_kind == InstallKind::DockerComposeQuickstart => {
            return Some(custom())
        }
        ProbeRunBy::Chart { helm, running } => (helm, *running),
    };
    if is_device_polls {
        return Some(ProbeFix {
            fix: catalogue.word("helmProbeFix.devicePolls").to_string(),
            values: vec![(
                "setting",
                format!("{}.networkDevicePollConcurrency", helm.values_path),
            )],
        });
    }
    let setting = format!("{}.monitoringWorkers", helm.values_path);
    // Its monitors' backlog scales it: at its maximum, only a higher one helps.
    if let Some(max) = helm
        .max_replicas
        .filter(|max| helm.autoscaler != Autoscaler::None && running >= *max)
    {
        return Some(ProbeFix {
            fix: catalogue
                .word("helmProbeFix.monitorChecksAtMax")
                .to_string(),
            values: vec![
                ("setting", setting),
                ("max", max.to_string()),
                (
                    "maxSetting",
                    format!("{}.maxReplicas", autoscaler_path(helm)),
                ),
            ],
        });
    }
    Some(ProbeFix {
        fix: catalogue.word("helmProbeFix.monitorChecks").to_string(),
        values: vec![("setting", setting)],
    })
}

/// A probe run by hand, sized: `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, on
/// each of `copies` copies (`getCustomDevicePollFix`).
fn custom_device_poll_fix(copies: u64, value: &str) -> ProbeFix {
    let catalogue = catalogue();
    if copies > 1 {
        ProbeFix {
            fix: catalogue
                .word("customProbeFix.devicePollsCopies")
                .to_string(),
            values: vec![("copies", copies.to_string()), ("value", value.to_string())],
        }
    } else {
        ProbeFix {
            fix: catalogue
                .word("customProbeFix.devicePollsOneCopy")
                .to_string(),
            values: vec![("value", value.to_string())],
        }
    }
}

/// A behind probe's fix sized to what it needs: `copies` copies, each
/// polling `value` at once, in the words of how it is run. `None` for one
/// copy of a Docker Compose probe (`setting`, its own, has its fix) and for
/// a probe OneUptime cannot tell (`getDevicePollFixOnDeployment`).
fn device_poll_fix_on_deployment(
    run_by: &ProbeRunBy,
    setting: Option<&str>,
    copies: u64,
    value: &str,
    install_kind: InstallKind,
) -> Option<ProbeFix> {
    let catalogue = catalogue();
    let more = |key: &str, setting: &str| ProbeFix {
        fix: catalogue.word(key).to_string(),
        values: vec![
            ("setting", setting.to_string()),
            ("copies", copies.to_string()),
            ("value", value.to_string()),
        ],
    };
    if install_kind == InstallKind::DockerComposeQuickstart {
        if let Some(setting) = setting.filter(|setting| {
            setting.starts_with(&format!("{QUICKSTART_PROBE_CONFIG_ENV_PREFIX}_"))
        }) {
            return (copies > 1).then(|| more("quickstartProbeMoreFix.devicePollsCopies", setting));
        }
        // Run by hand, or set by what the quickstart does not read: the
        // PROBE_* variables. One nobody heard from keeps the fix as it was.
        let is_told = setting.is_some() || *run_by != ProbeRunBy::Unknown;
        return is_told.then(|| custom_device_poll_fix(copies, value));
    }
    if let Some(setting) = setting {
        return (copies > 1).then(|| more("composeProbeMoreFix.devicePollsCopies", setting));
    }
    let helm = match run_by {
        ProbeRunBy::Unknown => return None,
        ProbeRunBy::NotTheChart => return Some(custom_device_poll_fix(copies, value)),
        ProbeRunBy::Chart { helm, .. } => helm,
    };
    let setting = format!("{}.networkDevicePollConcurrency", helm.values_path);
    if copies <= 1 {
        return Some(ProbeFix {
            fix: catalogue
                .word("helmProbeFix.devicePollsOneCopy")
                .to_string(),
            values: vec![("setting", setting), ("value", value.to_string())],
        });
    }
    if helm.autoscaler == Autoscaler::None {
        return Some(ProbeFix {
            fix: catalogue.word("helmProbeFix.devicePollsCopies").to_string(),
            values: vec![
                ("setting", setting),
                ("value", value.to_string()),
                ("copies", copies.to_string()),
                (
                    "copiesSetting",
                    format!("{}.replicaCount", helm.values_path),
                ),
            ],
        });
    }
    // The chart sets no replicas while an autoscaler runs them: its minimum
    // keeps the copies running, and its maximum must allow them.
    let mut values = vec![
        ("setting", setting),
        ("value", value.to_string()),
        ("copies", copies.to_string()),
        (
            "minSetting",
            format!("{}.minReplicas", autoscaler_path(helm)),
        ),
        (
            "maxSetting",
            format!("{}.maxReplicas", autoscaler_path(helm)),
        ),
    ];
    match helm.max_replicas.filter(|max| *max >= copies) {
        Some(max) => {
            values.push(("max", max.to_string()));
            Some(ProbeFix {
                fix: catalogue
                    .word("helmProbeFix.devicePollsAutoscaled")
                    .to_string(),
                values,
            })
        }
        None => Some(ProbeFix {
            fix: catalogue
                .word("helmProbeFix.devicePollsAutoscaledRaiseMax")
                .to_string(),
            values,
        }),
    }
}

/// A behind probe's fix that says what to set, and what fills it in
/// (`InstallationHealthDevicePollFix`).
struct SizedFix {
    fix: ProbeFix,
    plurals: Vec<(&'static str, HealthPlural)>,
}

/// A global probe behind on its network devices, in its fix: how many
/// devices it polls a minute against how many it needs to, and what to set,
/// in the words of how it runs; `None` when OneUptime cannot tell, or its
/// copies did not say how many they may poll at once (`getDevicePollFix`).
fn device_poll_fix(
    capacity: Option<&DevicePollCapacity>,
    setting: Option<&str>,
    run_by: &ProbeRunBy,
    install_kind: InstallKind,
) -> Option<SizedFix> {
    let capacity = capacity?;
    let catalogue = catalogue();
    let plurals = vec![
        (
            "polls",
            catalogue.plural("aboutDevices", roughly(capacity.polls_per_minute)),
        ),
        (
            "due",
            catalogue.plural("aboutDevices", roughly(capacity.polls_due_per_minute)),
        ),
    ];
    if capacity.is_catching_up {
        return Some(SizedFix {
            fix: ProbeFix {
                fix: catalogue.word("probeDevicePollFix.catchingUp").to_string(),
                values: Vec::new(),
            },
            plurals,
        });
    }
    let (copies, each) = (
        capacity.suggested_copies?,
        capacity.suggested_polls_at_once_each?,
    );
    let value = each.to_string();
    if let Some(fix) = device_poll_fix_on_deployment(run_by, setting, copies, &value, install_kind)
    {
        return Some(SizedFix { fix, plurals });
    }
    let fix = match (copies, setting) {
        (1, Some(setting)) => ProbeFix {
            fix: catalogue.install_words("composeProbeFix.devicePollsOneCopy", install_kind),
            values: vec![("setting", setting.to_string()), ("value", value)],
        },
        (1, None) => ProbeFix {
            fix: catalogue.install_words("probeDevicePollFix.oneCopy", install_kind),
            values: vec![("value", value)],
        },
        _ => ProbeFix {
            fix: catalogue.install_words("probeDevicePollFix.copies", install_kind),
            values: vec![("copies", copies.to_string()), ("value", value)],
        },
    };
    Some(SizedFix { fix, plurals })
}

/// The findings of the global probes that are behind (`probeFindings`), the
/// one behind longest first. `is_work_refused`: App replicas refuse the
/// probes their work now (`ProbeWorkRefusalsUtil.isRefusingNow`).
pub fn probe_behind_findings(
    probes: &[BehindProbe],
    is_work_refused: bool,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut behind: Vec<&BehindProbe> = probes.iter().collect();
    behind.sort_by_key(|probe| probe.behind.since);
    behind
        .into_iter()
        .map(|probe| {
            let is_device_polls = probe.behind.work == BEHIND_ON_DEVICE_POLLS;
            let id = if is_device_polls {
                GLOBAL_PROBE_DEVICES_BEHIND
            } else {
                GLOBAL_PROBE_BEHIND
            };
            let behind_by = probe
                .behind
                .behind_by_ms
                .filter(|ms| *ms > 0)
                .map(|ms| behind_by_amount(u64::try_from(ms).unwrap_or(0)));
            // Its own setting in config.env, to raise in place; none while
            // nothing on the probe would help (`getComposeProbeSetting`).
            let compose_setting = probe
                .config_env_prefix
                .as_deref()
                .filter(|_| !is_work_refused)
                .map(|prefix| {
                    let suffix = if is_device_polls {
                        "_NETWORK_DEVICE_POLL_CONCURRENCY"
                    } else {
                        "_MONITORING_WORKERS"
                    };
                    format!("{prefix}{suffix}")
                });
            // The standalone quickstart reads probe-1's alone: one set by
            // another's is a probe it does not run.
            let own_setting = compose_setting.clone().filter(|setting| {
                install_kind != InstallKind::DockerComposeQuickstart
                    || setting.starts_with(&format!("{QUICKSTART_PROBE_CONFIG_ENV_PREFIX}_"))
            });
            let own_fix = own_setting.as_ref().map(|_| {
                catalogue.install_words(
                    if is_device_polls {
                        "composeProbeFix.devicePolls"
                    } else {
                        "composeProbeFix.monitorChecks"
                    },
                    install_kind,
                )
            });
            // What it needs to keep up, for one behind on its devices.
            let sized = if is_device_polls && !is_work_refused {
                device_poll_fix(
                    probe.capacity.as_ref(),
                    compose_setting.as_deref(),
                    &probe.run_by,
                    install_kind,
                )
            } else {
                None
            };
            // The chart's probe, or one run by hand; one set by settings the
            // quickstart does not read is one run by hand.
            let deployed = if own_setting.is_some() || is_work_refused {
                None
            } else if compose_setting.is_some() {
                fix_on_deployment(&ProbeRunBy::NotTheChart, is_device_polls, install_kind)
            } else {
                fix_on_deployment(&probe.run_by, is_device_polls, install_kind)
            };
            let mut built = finding(id, InstallationHealthLevel::Warn, install_kind)
                .value("probe", probe.behind.name.clone())
                .time("time", probe.behind.since)
                .admin_path(catalogue.admin_path("probes"))
                .guide_path(catalogue.guide("probeBehind"));
            if let Some(behind_by) = behind_by {
                built = built
                    .words(catalogue.word(if is_device_polls {
                        "probeBehindBy.devicePolls"
                    } else {
                        "probeBehindBy.monitorChecks"
                    }))
                    .plural("behindBy", behind_by);
            }
            if is_work_refused {
                built = built.fix(catalogue.sentence("probeWorkRefusedFix"));
            } else if let Some(sized) = sized {
                built = built.fix(&sized.fix.fix);
                for (key, value) in sized.fix.values {
                    built = built.value(key, value);
                }
                for (key, plural) in sized.plurals {
                    built = built.plural(key, plural);
                }
            } else if let (Some(fix), Some(setting)) = (&own_fix, &own_setting) {
                built = built.fix(fix).value("setting", setting.clone());
            } else if let Some(deployed) = deployed {
                built = built.fix(&deployed.fix);
                for (key, value) in deployed.values {
                    built = built.value(key, value);
                }
            }
            let mut found = built.build();
            found.id = format!("{id}-{}", probe.behind.id);
            found
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;
    use uuid::Uuid;

    use crate::probe_behind::BEHIND_ON_MONITOR_CHECKS;
    use crate::probe_fleet::parse_replica;

    fn behind(work: &'static str, behind_by_ms: Option<i64>) -> GlobalProbeBehind {
        GlobalProbeBehind {
            id: Uuid::nil(),
            name: "US-East".to_string(),
            since: Utc::now() - Duration::minutes(30),
            work,
            behind_by_ms,
        }
    }

    fn probe(work: &'static str, prefix: Option<&str>, run_by: ProbeRunBy) -> BehindProbe {
        BehindProbe {
            behind: behind(work, None),
            config_env_prefix: prefix.map(str::to_string),
            run_by,
            capacity: None,
        }
    }

    fn fix_of(probe: BehindProbe, install_kind: InstallKind) -> Option<String> {
        probe_behind_findings(&[probe], false, install_kind)
            .into_iter()
            .next()
            .and_then(|found| found.fix_sentence)
    }

    fn chart(autoscaler: Autoscaler, max: Option<u64>, running: u64) -> ProbeRunBy {
        ProbeRunBy::Chart {
            helm: HelmDeployment {
                values_path: "probes.one".to_string(),
                autoscaler,
                max_replicas: max,
            },
            running,
        }
    }

    #[test]
    fn a_probe_behind_is_worth_a_look_with_how_far_once_that_is_known() {
        let found = probe_behind_findings(
            &[
                BehindProbe {
                    behind: behind(BEHIND_ON_MONITOR_CHECKS, Some(11 * 60 * 60 * 1000)),
                    config_env_prefix: None,
                    run_by: ProbeRunBy::Unknown,
                    capacity: None,
                },
                BehindProbe {
                    behind: GlobalProbeBehind {
                        since: Utc::now() - Duration::hours(2),
                        ..behind(BEHIND_ON_DEVICE_POLLS, None)
                    },
                    config_env_prefix: None,
                    run_by: ProbeRunBy::Unknown,
                    capacity: None,
                },
            ],
            false,
            InstallKind::Unknown,
        );
        let said: Vec<(&str, InstallationHealthLevel)> = found
            .iter()
            .map(|finding| (finding.id.as_str(), finding.level))
            .collect();
        // Behind longest first.
        assert_eq!(
            said,
            vec![
                (
                    "global-probe-devices-behind-00000000-0000-0000-0000-000000000000",
                    InstallationHealthLevel::Warn
                ),
                (
                    "global-probe-behind-00000000-0000-0000-0000-000000000000",
                    InstallationHealthLevel::Warn
                ),
            ]
        );
        assert!(found[0]
            .sentence
            .starts_with("US-East is behind on its network devices: since "));
        assert!(found[1]
            .sentence
            .starts_with("US-East is behind by 11 hours: since "));
        // Nobody heard from it: the install's own fix, both probes' settings.
        assert!(found[1]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("GLOBAL_PROBE_2_MONITORING_WORKERS")));
        assert_eq!(found[1].admin_path.as_deref(), Some("/admin/health/probes"));
        assert_eq!(
            found[1].guide_path.as_deref(),
            Some("/docs/probe/custom-probe#a-probe-is-behind")
        );
    }

    #[test]
    fn a_compose_probe_is_told_its_own_setting() {
        assert_eq!(
            fix_of(
                probe(BEHIND_ON_MONITOR_CHECKS, Some("GLOBAL_PROBE_2"), ProbeRunBy::NotTheChart),
                InstallKind::DockerCompose
            ),
            Some("Give the probe more CPU and memory, or let it check more monitors at once: raise GLOBAL_PROBE_2_MONITORING_WORKERS in config.env.".to_string())
        );
        assert_eq!(
            fix_of(
                probe(BEHIND_ON_DEVICE_POLLS, Some("GLOBAL_PROBE_1"), ProbeRunBy::NotTheChart),
                InstallKind::DockerComposeQuickstart
            ),
            Some("Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.".to_string())
        );
        // The quickstart reads probe-1's settings alone: probe-2 is run by hand there.
        assert_eq!(
            fix_of(
                probe(BEHIND_ON_MONITOR_CHECKS, Some("GLOBAL_PROBE_2"), ProbeRunBy::NotTheChart),
                InstallKind::DockerComposeQuickstart
            ),
            Some("Give the probe more CPU and memory, or let it check more monitors at once: raise PROBE_MONITORING_WORKERS where it runs.".to_string())
        );
    }

    #[test]
    fn a_chart_probe_is_told_its_own_values_and_its_autoscalers_maximum() {
        assert_eq!(
            fix_of(
                probe(BEHIND_ON_MONITOR_CHECKS, None, chart(Autoscaler::None, None, 1)),
                InstallKind::Kubernetes
            ),
            Some("Give the probe more CPU and memory, or let it check more monitors at once: raise probes.one.monitoringWorkers in the Helm values.".to_string())
        );
        assert_eq!(
            fix_of(
                probe(BEHIND_ON_MONITOR_CHECKS, None, chart(Autoscaler::Keda, Some(4), 4)),
                InstallKind::Kubernetes
            ),
            Some("Its autoscaler already runs as many replicas as it may (4): raise probes.one.keda.maxReplicas in the Helm values, or let each check more monitors at once with probes.one.monitoringWorkers, and give them the CPU and memory to match.".to_string())
        );
        assert_eq!(
            fix_of(
                probe(BEHIND_ON_DEVICE_POLLS, None, chart(Autoscaler::Hpa, Some(4), 2)),
                InstallKind::Kubernetes
            ),
            Some("Let the probe poll more devices at once, and give it the CPU to match: raise probes.one.networkDevicePollConcurrency in the Helm values.".to_string())
        );
    }

    #[test]
    fn while_app_replicas_refuse_the_probes_work_nothing_on_the_probe_would_help() {
        let found = probe_behind_findings(
            &[probe(
                BEHIND_ON_MONITOR_CHECKS,
                Some("GLOBAL_PROBE_1"),
                ProbeRunBy::NotTheChart,
            )],
            true,
            InstallKind::DockerCompose,
        );
        assert_eq!(
            found.first().and_then(|found| found.fix_sentence.as_deref()),
            Some("Nothing on the probe needs to change: the App replicas are not handing it its work (see Probe scheduling above), and it catches up once they do.")
        );
    }

    fn needs(copies: u64, each: u64) -> DevicePollCapacity {
        DevicePollCapacity {
            is_catching_up: false,
            device_count: 0,
            polls_per_minute: 190.4,
            polls_due_per_minute: 1234.0,
            suggested_copies: Some(copies),
            suggested_polls_at_once_each: Some(each),
        }
    }

    fn sized(
        prefix: Option<&str>,
        run_by: ProbeRunBy,
        capacity: DevicePollCapacity,
        install_kind: InstallKind,
    ) -> Option<String> {
        fix_of(
            BehindProbe {
                capacity: Some(capacity),
                ..probe(BEHIND_ON_DEVICE_POLLS, prefix, run_by)
            },
            install_kind,
        )
    }

    #[test]
    fn a_probe_behind_on_its_devices_is_told_what_to_set_when_that_is_known() {
        assert_eq!(roughly(190.4), 190);
        assert_eq!(roughly(1234.0), 1200);
        assert_eq!(roughly(0.4), 1);
        assert_eq!(
            sized(None, chart(Autoscaler::None, None, 1), needs(3, 85), InstallKind::Kubernetes),
            Some("It polls about 190 devices a minute, and needs to poll about 1200 devices a minute to poll each as often as set. To keep up, set probes.one.replicaCount to 3 and probes.one.networkDevicePollConcurrency to 85 in the Helm values, and give it the CPU to match.".to_string())
        );
        assert_eq!(
            sized(None, chart(Autoscaler::Keda, Some(2), 1), needs(3, 85), InstallKind::Kubernetes),
            Some("It polls about 190 devices a minute, and needs to poll about 1200 devices a minute to poll each as often as set. To keep up, set probes.one.keda.maxReplicas and probes.one.keda.minReplicas to 3 and probes.one.networkDevicePollConcurrency to 85 in the Helm values, and give them the CPU to match.".to_string())
        );
        assert_eq!(
            sized(Some("GLOBAL_PROBE_2"), ProbeRunBy::NotTheChart, needs(1, 85), InstallKind::DockerCompose),
            Some("It polls about 190 devices a minute, and needs to poll about 1200 devices a minute to poll each as often as set. To keep up, set GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to 85, and give it the CPU to match.".to_string())
        );
        assert_eq!(
            sized(Some("GLOBAL_PROBE_2"), ProbeRunBy::NotTheChart, needs(4, 250), InstallKind::DockerCompose),
            Some("It polls about 190 devices a minute, and needs to poll about 1200 devices a minute to poll each as often as set, which takes more than one copy of it. To keep up, set GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to 250 and give it the CPU to match, then run more copies of it on other hosts, 4 in all, as custom probes with its ID and key and PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to 250.".to_string())
        );
        assert_eq!(
            sized(None, ProbeRunBy::NotTheChart, needs(4, 250), InstallKind::Unknown),
            Some("It polls about 190 devices a minute, and needs to poll about 1200 devices a minute to poll each as often as set. To keep up, run 4 copies of it, each with PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to 250, and give them the CPU to match.".to_string())
        );
        // Nobody heard from it: what to set on its one copy, both probes' settings.
        assert!(sized(
            None,
            ProbeRunBy::Unknown,
            needs(1, 85),
            InstallKind::DockerCompose
        )
        .is_some_and(|fix| fix
            .contains("set the probe's networkDevicePollConcurrency in the Helm values to 85")));
        let catching_up = DevicePollCapacity {
            is_catching_up: true,
            polls_due_per_minute: 120.0,
            suggested_copies: None,
            suggested_polls_at_once_each: None,
            ..needs(1, 1)
        };
        assert_eq!(
            sized(None, ProbeRunBy::Unknown, catching_up, InstallKind::Kubernetes),
            Some("It polls about 190 devices a minute and needs to poll only about 120 devices a minute to poll each as often as set, so it is catching up: nothing on it needs to change.".to_string())
        );
        // The copies said not how many they may poll at once: raise the setting, as before.
        let without_size = DevicePollCapacity {
            suggested_polls_at_once_each: None,
            ..needs(2, 1)
        };
        assert_eq!(
            sized(None, chart(Autoscaler::None, None, 1), without_size, InstallKind::Kubernetes),
            Some("Let the probe poll more devices at once, and give it the CPU to match: raise probes.one.networkDevicePollConcurrency in the Helm values.".to_string())
        );
        assert_eq!(
            DevicePollCapacity::read(&json!({"verdict": "Unknown"})),
            None
        );
        assert_eq!(
            DevicePollCapacity::read(&json!({
                "verdict": "NeedsMore", "pollsPerMinute": 190.4, "pollsDuePerMinute": 1234.0,
                "suggestedCopies": 3, "suggestedPollsAtOnceEach": 85
            })),
            Some(needs(3, 85))
        );
    }

    #[test]
    fn how_a_probe_runs_is_read_from_its_copies_heard_from_lately() {
        let now = Utc::now();
        let copy =
            |instance: &str, prefix: Option<&str>, helm: Option<serde_json::Value>, ago: i64| {
                let mut report = json!({
                    "instanceId": instance,
                    "hostname": instance,
                    "reportedAt": (now - Duration::seconds(ago)).to_rfc3339(),
                    "receivedAt": (now - Duration::seconds(ago)).to_rfc3339(),
                });
                if let Some(prefix) = prefix {
                    report["configEnvPrefix"] = json!(prefix);
                }
                if let Some(helm) = helm {
                    report["helmDeployment"] = helm;
                }
                parse_replica(&report, now)
            };
        let helm = json!({"valuesPath": "probes.one", "autoscaler": "none"});
        let alike: Vec<ReplicaDiagnostics> = [
            copy("a", None, Some(helm.clone()), 10),
            copy("b", None, Some(helm.clone()), 20),
            // Gone four minutes ago: not counted.
            copy("c", Some("GLOBAL_PROBE_2"), None, 240),
        ]
        .into_iter()
        .flatten()
        .collect();
        let (prefix, run) = run_by(&alike, now);
        assert_eq!(prefix, None);
        assert!(
            matches!(run, ProbeRunBy::Chart { running: 2, .. }),
            "{run:?}"
        );
        let compose: Vec<ReplicaDiagnostics> = [copy("a", Some("GLOBAL_PROBE_2"), None, 10)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(
            run_by(&compose, now),
            (Some("GLOBAL_PROBE_2".to_string()), ProbeRunBy::NotTheChart)
        );
        assert_eq!(run_by(&[], now), (None, ProbeRunBy::Unknown));
    }
}
