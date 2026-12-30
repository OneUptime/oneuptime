//! What a step says of a host name that its workflow asks for (`#17279`). Where the installation
//! blocks private addresses for everyone, a name of the server's own network reads as one that
//! does not exist: a step could otherwise find out which names that network has. Elsewhere the
//! reason is told, with the setting that would allow it. The address is only in the debug log.

use std::io;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock};

use ou_config::EnvSource;
use ou_http_kit::WEBHOOK_PRIVATE_NETWORK_HINT;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::tries::WayOut;
use ou_sandbox::PinnedHttpBridge;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tracing::Level;

use crate::api_step::run_api_step;
use crate::components::ComponentRunOutcome;
use crate::javascript::run_javascript;
use crate::mattermost::{run_mattermost_send_message, MattermostSender};
use crate::test_step_context::{StaticDns, StepHarness};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const URL: &str = "https://db.internal.example.com/health";

/// The name's address in the server's own network.
const INTERNAL: [u8; 4] = [10, 0, 3, 7];

#[derive(Debug, Clone, Copy)]
enum Step {
    Api,
    Mattermost,
    JavaScript,
}

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logs {
    type Writer = Logs;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// The debug log of this process: a script runs, and writes to it, on a thread of its own.
static LOG: LazyLock<Logs> = LazyLock::new(|| {
    let log = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(Level::DEBUG)
        .with_ansi(false)
        .finish();
    // Nothing else in this test binary sets one.
    let _ = tracing::subscriber::set_global_default(subscriber);
    log
});

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn error_of(outcome: ComponentRunOutcome) -> String {
    let error = outcome.return_values["error"].as_str();
    error.unwrap_or("no error").to_string()
}

/// What `step` says of [`URL`] on an installation with this one setting, whose DNS finds the name
/// at `address`; and the server's debug log.
async fn said(
    step: Step,
    setting: (&str, &str),
    address: Option<[u8; 4]>,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let mut harness = StepHarness::new();
    let policy = webhook_ssrf_policy(&EnvSource::from_pairs([setting]));
    let addresses = address.map(|address| vec![IpAddr::from(address)]);
    let dns = Arc::new(StaticDns(addresses));
    harness.policy = policy.clone();
    harness.dns = dns.clone();
    let mut ctx = harness.context();
    let running = async {
        match step {
            Step::Api => {
                let args = object(json!({ "url": URL }));
                let ran = run_api_step("api-get", &args.into(), &mut ctx).await;
                ran.err()
                    .map(|error| error.to_string())
                    .ok_or("it was sent")
            }
            Step::Mattermost => {
                let sender = MattermostSender {
                    policy: &policy,
                    dns_lookup: dns.as_ref(),
                    user_agent: "OneUptime-Test",
                    tries: WayOut::OwnChatPost.tries(),
                };
                let url = "https://db.internal.example.com/hooks/3fd8pjcne7ry5bauiz8kpfo3hy";
                let args = object(json!({ "webhook-url": url, "text": "Deploy finished" }));
                let ran = run_mattermost_send_message(&args, &sender, &mut ctx).await;
                ran.map(error_of).map_err(|_| "it did not run")
            }
            Step::JavaScript => {
                let bridge = PinnedHttpBridge::with_dns(policy.clone(), dns.clone())
                    .with_private_network_hint(WEBHOOK_PRIVATE_NETWORK_HINT);
                ctx.sandbox_http_bridge = Some(Arc::new(bridge));
                let args = object(json!({ "code": format!("await axios.get('{URL}');") }));
                let ran = run_javascript(&args.into(), &mut ctx).await;
                ran.map(error_of).map_err(|_| "it did not run")
            }
        }
    };
    let log = LazyLock::force(&LOG);
    let before = log.0.lock().len();
    let said = running.await?;
    let logged =
        String::from_utf8_lossy(log.0.lock().get(before..).unwrap_or_default()).to_string();
    Ok((said, logged))
}

/// `step` calls the address it was given `label`.
async fn assert_tells_of_its_own_network_only(step: Step, label: &str) -> TestResult {
    for setting in [
        ("BILLING_ENABLED", "true"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true"),
    ] {
        let (missing, missing_log) = said(step, setting, None).await?;
        let (internal, internal_log) = said(step, setting, Some(INTERNAL)).await?;
        let (local, _) = said(step, setting, Some([127, 0, 0, 1])).await?;
        let not_reached = format!("{label} could not be reached.");
        assert_eq!(
            [missing, internal, local],
            [not_reached.as_str(); 3],
            "{step:?} with {setting:?}"
        );
        // Whoever runs the server finds the cause in its debug log.
        assert!(
            missing_log.contains("db.internal.example.com could not be resolved"),
            "{missing_log}"
        );
        assert!(
            internal_log.contains("resolved to 10.0.3.7"),
            "{internal_log}"
        );
    }

    let own_network = ("BILLING_ENABLED", "false");
    let (missing, _) = said(step, own_network, None).await?;
    let (internal, _) = said(step, own_network, Some(INTERNAL)).await?;
    assert_eq!(
        [missing, internal],
        [
            format!("{label} hostname could not be resolved via DNS."),
            format!("{label} resolves to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"),
        ],
        "{step:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_api_step_tells_of_its_own_network_only() -> TestResult {
    assert_tells_of_its_own_network_only(Step::Api, "Webhook URL").await
}

#[tokio::test]
async fn a_mattermost_step_tells_of_its_own_network_only() -> TestResult {
    assert_tells_of_its_own_network_only(Step::Mattermost, "Mattermost Incoming Webhook URL").await
}

#[tokio::test]
async fn a_javascript_step_tells_of_its_own_network_only() -> TestResult {
    assert_tells_of_its_own_network_only(Step::JavaScript, "Request URL").await
}
