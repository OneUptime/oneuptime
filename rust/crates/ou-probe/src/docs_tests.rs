//! What the docs say of the probe's settings and of the lines in its log, beside what the probe
//! does (`Docs/Content/en/probe`, which the other languages follow).

use crate::check_slots::SyntheticLane;
use crate::config::ProbeConfig;
use crate::daemon::ProbeDaemon;
use crate::recent_problems::{
    STALL_REQUEST_SEND, STALL_RESPONSE_BODY, STALL_SOCKET_ASSIGNMENT, STALL_TCP_CONNECT,
    STALL_TLS_HANDSHAKE, STALL_UNKNOWN, STALL_WAITING_FOR_RESPONSE,
};
use crate::test_support::{capture_logs, joined, port_free_on_both_loopbacks, wait_until};
use ou_config::EnvSource;
use ou_runtime::{RuntimeState, ShutdownController};
use serde_json::Value;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The settings that a probe does not start without.
const REQUIRED: [(&str, &str); 3] = [
    ("ONEUPTIME_URL", "https://oneuptime.example.com"),
    ("PROBE_KEY", "a-strong-random-key-for-tests"),
    ("PROBE_ID", "probe-1"),
];

fn page(name: &str) -> std::io::Result<String> {
    let folder = "../../../packages/App/FeatureSet/Docs/Content/en/probe";
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
    std::fs::read_to_string(folder.join(format!("{name}.md")))
}

/// What `text` has in backticks.
fn quoted(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .flat_map(|line| line.split('`').skip(1).step_by(2))
}

/// The settings that `page` lists with a default: the name, the default and what it says of them.
fn listed(page: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let rows = page.lines().filter(|line| line.starts_with("| `PROBE_"));
    rows.filter_map(|row| {
        let mut cells = row.trim_matches(['|', ' ']).splitn(3, " | ");
        let name = cells.next()?.trim_matches('`');
        Some((name, cells.next()?, cells.next()?))
    })
}

/// The least value that `text` allows, and the most where it names one.
fn range_in(text: &str) -> Option<(i64, Option<i64>)> {
    let text = text.replace('`', "");
    let number = |text: &str| -> Option<i64> {
        let digits = text.split(|c: char| !c.is_ascii_digit()).next()?;
        digits.parse().ok()
    };
    let from_to = text.split("from ").skip(1).find_map(|range| {
        let (least, most) = range.split_once(" to ")?;
        Some((least.parse().ok()?, Some(number(most)?)))
    });
    from_to.or_else(|| {
        let least = ["inimum ", "value below "];
        let least = least.iter().find_map(|words| text.split_once(words));
        Some((number(least?.1)?, None))
    })
}

/// The settings of a probe that has `setting` beside those it needs.
fn settings_with(setting: Option<(&str, &str)>) -> TestResult<Value> {
    let env = EnvSource::from_pairs(REQUIRED.into_iter().chain(setting));
    let mut config = ProbeConfig::from_env(&env, None)?;
    config.warnings.clear();
    config.packet_capture.warnings.clear();
    let at_once = config.synthetic_max_concurrency;
    let lane = SyntheticLane::new(at_once, config.synthetic_max_queue_size);
    config.synthetic_max_queue_size = Some(lane.max_waiters());
    Ok(serde_json::to_value(&config)?)
}

#[test]
fn a_setting_has_the_default_and_the_range_that_the_docs_give_it() -> TestResult {
    let unset = settings_with(None)?;
    let mut looked_at = 0;
    for page in [page("custom-probe")?, page("incoming-request-ingress")?] {
        for (name, default, text) in listed(&page) {
            looked_at += 1;
            let default = match default.split('`').nth(1) {
                Some(default) => default,
                None if default == "off" => "false",
                None => continue,
            };
            let with = |value: &str| settings_with(Some((name, value)));
            assert_eq!(with(default)?, unset, "{name} is not {default} by itself");
            if text.starts_with("A setting of the browser runner") {
                continue;
            }
            let Ok(default) = default.parse::<i64>() else {
                let other = if default == "true" { "false" } else { "true" };
                assert_ne!(with(other)?, unset, "{name}={other} does nothing");
                continue;
            };
            // Some ranges are in the text below the table.
            let below = format!("`{name}`: ");
            let below = page.lines().find_map(|line| line.strip_prefix(&below));
            let range = range_in(text).or_else(|| range_in(below?));
            let is_the_most = range.is_some_and(|(_, most)| most == Some(default));
            let other = if is_the_most {
                default - 1
            } else {
                default + 1
            };
            let (least, most) = range.unwrap_or((other, None));
            let with = |value: i64| with(&value.to_string());
            for taken in [Some(other), Some(least), most].into_iter().flatten() {
                let is_said = taken != default && taken >= least;
                let is_taken = with(taken)? != unset;
                assert!(is_taken || !is_said, "{name}={taken} is not taken");
            }
            if range.is_none() {
                continue;
            }
            let above = most.map(|most| (most, most + 1));
            for (end, outside) in [Some((least, least - 1)), above].into_iter().flatten() {
                let settings = with(outside)?;
                let is_taken = settings != unset && settings != with(end)?;
                assert!(!is_taken, "{name}={outside} is taken");
            }
        }
    }
    assert!(looked_at > 35, "{looked_at}");
    Ok(())
}

/// Whether `line` holds `quote`, in which `<port>`, `<url>`, `N` and the page's own port stand for
/// what they are.
fn says(line: &str, quote: &str) -> bool {
    let quote = quote.replace("3875", "<port>").replace(" N ", " <n> ");
    let mut rest = line;
    let mut pieces = quote.split(['<', '>']).step_by(2);
    pieces.all(|piece| match rest.split_once(piece) {
        Some((_, after)) => {
            rest = after;
            true
        }
        None => false,
    })
}

/// The docs tell people to look for these lines in the probe's log.
#[tokio::test]
async fn the_probe_writes_the_lines_that_the_docs_quote() -> TestResult {
    let custom_probes = page("custom-probe")?;
    let (_, stops) = custom_probes
        .split_once(":::details The probe stops right after it starts")
        .ok_or("what a probe says that stops")?;
    let stops = stops.split(":::").next().unwrap_or_default();
    let mut errors = Vec::new();
    for (left_out, _) in REQUIRED {
        let env = REQUIRED.into_iter().filter(|(name, _)| *name != left_out);
        let config = ProbeConfig::from_env(&EnvSource::from_pairs(env), None);
        let refused = config.and_then(|config| config.validate_secrets()).err();
        errors.push(refused.ok_or(left_out)?.to_string());
    }
    let quotes: Vec<&str> = quoted(stops)
        .filter(|quote| quote.ends_with(" is set") || quote.ends_with(" is not set"))
        .collect();
    assert_eq!(quotes.len(), errors.len(), "{quotes:?}");
    for quote in quotes {
        assert!(errors.iter().any(|error| error.contains(quote)), "{quote}");
    }
    for place in [
        STALL_SOCKET_ASSIGNMENT,
        STALL_TCP_CONNECT,
        STALL_TLS_HANDSHAKE,
        STALL_REQUEST_SEND,
        STALL_WAITING_FOR_RESPONSE,
        STALL_RESPONSE_BODY,
        STALL_UNKNOWN,
    ] {
        assert!(custom_probes.contains(&format!("\n| `{place}` | ")));
    }

    // A probe that is not registered yet, as nothing listens where it looks for OneUptime.
    let port = port_free_on_both_loopbacks().ok_or("a free port")?;
    let ingress_port = port.to_string();
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://127.0.0.1:1"),
        ("PROBE_KEY", "a-strong-random-key-for-tests"),
        ("REGISTER_PROBE_KEY", "another-strong-random-key-for-tests"),
        ("BIND_HOST", "127.0.0.1"),
        ("PROBE_INGRESS_PORT", ingress_port.as_str()),
        ("PROBE_INGRESS_FORWARD_RETRY_LIMIT", "0"),
    ]);
    let mut config = ProbeConfig::from_env(&env, None)?;
    config.port = 0;
    let probe = ProbeDaemon::new(config)?.with_passive_receivers(false);
    let runtime = RuntimeState::new("probe", "OneUptime", "18.8.0", "dev");
    let gate = runtime.gate().clone();
    let shutdown = ShutdownController::new();
    let (logs, _guard) = capture_logs();
    let running = tokio::spawn(probe.run_with_shutdown(runtime, shutdown.subscribe()));
    wait_until(&|| logs.count("ingress listener started") > 0).await?;
    let service = reqwest::Client::builder().no_proxy().build()?;
    let url = format!("http://127.0.0.1:{port}/heartbeat/0f1e2d3c4b5a69788796");
    assert_eq!(service.get(url).send().await?.status(), 200);
    wait_until(&|| logs.count("failed to forward") > 0).await?;
    shutdown.trigger(&gate);
    joined(running).await??;

    let lines = logs.lines();
    let ingress = page("incoming-request-ingress")?;
    let quotes: Vec<&str> = quoted(&ingress)
        .filter(|quote| quote.starts_with("Probe ingress"))
        .collect();
    assert!(quotes.len() > 3, "{quotes:?}");
    for quote in quotes {
        assert!(lines.iter().any(|line| says(line, quote)), "{quote}");
    }
    assert_eq!(logs.count("0f1e2d3c4b5a69788796"), 0);
    Ok(())
}
