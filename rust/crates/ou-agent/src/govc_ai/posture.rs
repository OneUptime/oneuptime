//! What the agent sees of its vCenter (Node's `probePosture`): which product it is and its
//! version (`govc about -json`), or why the agent cannot reach it.

use super::failures::GovcFailure;
use super::{resolve_govc_settings, run, GovcSettings, VCENTER_ENDPOINT_ENV};
use crate::posture::{shown_limit, RawProbe};
use crate::resource_ai::{exec_result_from_capture, redact_output};
use crate::spawn_sandbox::{last_stderr_line, SandboxCapture};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;
use serde_json::{json, Value};
use std::time::Duration;

/// The program that looks.
const GOVC_PROGRAM: &str = "govc";

/// How long the look's command may take, so that the look ends with a reason of its own before
/// the agent gives it up.
const LOOK_LIMIT: Duration = Duration::from_secs(10);

/// The most characters of one fact about the product.
const MAX_FACT_LENGTH: usize = 128;

/// The look at the vCenter that these settings name.
pub(crate) async fn probe_posture(env: &EnvSource) -> RawProbe {
    look(env, GOVC_PROGRAM, LOOK_LIMIT).await
}

async fn look(env: &EnvSource, binary: &str, limit: Duration) -> RawProbe {
    let settings = resolve_govc_settings(env);
    let mut details = how_it_connects(&settings);
    let answer = match settings.configuration_problem() {
        Some(problem) => Err(problem),
        None => ask(&settings, binary, limit).await,
    };
    let about = match answer {
        Ok(about) => about,
        Err(reason) => {
            return RawProbe {
                reach_error: Some(reason),
                details,
                ..RawProbe::default()
            }
        }
    };
    details.extend(about.iter().flat_map(About::details));
    RawProbe {
        tool_version: about.and_then(|about| about.version_shown()),
        reachable: true,
        details,
        ..RawProbe::default()
    }
}

/// How the agent connects: which variable its login comes from, never the login.
fn how_it_connects(settings: &GovcSettings) -> Vec<(String, Value)> {
    let verification = match (settings.insecure_skip_verify, &settings.ca_file) {
        (true, _) => "skipped",
        (false, Some(_)) => "custom-ca",
        (false, None) => "system-ca",
    };
    [
        ("vcenterHost", json!(settings.host)),
        ("credentialSource", json!(settings.username_variable)),
        ("tlsVerification", json!(verification)),
        ("datacenter", json!(settings.datacenter)),
    ]
    .map(|(name, value)| (name.to_string(), value))
    .to_vec()
}

/// What vCenter says of itself (nothing when govc's answer is not what this agent knows), or why
/// the agent cannot reach it.
async fn ask(
    settings: &GovcSettings,
    binary: &str,
    limit: Duration,
) -> Result<Option<About>, String> {
    let kind = AiResourceType::VMwareVCenter;
    let words = ["about", "-json"].map(str::to_string);
    match run(settings, binary, &words, limit).await {
        SandboxCapture {
            timed_out: true, ..
        } => {
            let limit = shown_limit(limit);
            let address = settings.url.as_deref().unwrap_or("not set");
            Err(format!("vCenter did not answer within {limit}: check {VCENTER_ENDPOINT_ENV} ({address}) and the network to it (TCP 443)."))
        }
        SandboxCapture {
            exit_code: Some(0),
            stdout,
            ..
        } => Ok(About::read(&stdout)),
        SandboxCapture {
            exit_code: Some(code),
            stderr,
            ..
        } => {
            if let Some(failure) = GovcFailure::of(&stderr) {
                return Err(failure.advice(settings, false));
            }
            let printed = redact_output(kind, GOVC_PROGRAM, &stderr);
            let reason = match last_stderr_line(&printed) {
                reason if reason.is_empty() => ".".to_string(),
                reason => format!(": {reason}"),
            };
            Err(format!("govc about failed (exit code {code}){reason}"))
        }
        // It never started, or was ended by a signal: said as for a command.
        ended => {
            let told = exec_result_from_capture(kind, GOVC_PROGRAM, binary, limit, ended);
            Err(told.error.unwrap_or_default())
        }
    }
}

/// The facts of `govc about -json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct About {
    /// `VMware vCenter Server 8.0.2 build-22385739`.
    full_name: Option<String>,
    name: Option<String>,
    version: Option<String>,
    build: Option<String>,
    /// `VirtualCenter` (a vCenter) or `HostAgent` (an ESXi host by itself).
    api_type: Option<String>,
    api_version: Option<String>,
}

/// An entry of a JSON object by its name, in small or capital letters: govc went from
/// `FullName` to `fullName`.
fn entry<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    let mut entries = object.as_object()?.iter();
    let found = entries.find(|(key, _)| key.eq_ignore_ascii_case(name));
    found.map(|(_, value)| value)
}

impl About {
    /// The facts in govc's answer: none when it is another answer.
    fn read(answer: &str) -> Option<Self> {
        let answer: Value = serde_json::from_str(answer).ok()?;
        let about = entry(&answer, "about").filter(|about| about.is_object());
        let about = about.unwrap_or(&answer);
        let fact = |name: &str| {
            let fact = entry(about, name)?.as_str()?.trim();
            (!fact.is_empty()).then(|| fact.chars().take(MAX_FACT_LENGTH).collect::<String>())
        };
        let read = Self {
            full_name: fact("fullName"),
            name: fact("name"),
            version: fact("version"),
            build: fact("build"),
            api_type: fact("apiType"),
            api_version: fact("apiVersion"),
        };
        (read != Self::default()).then_some(read)
    }

    /// What the agent reports as the version: the full name, or the name, the version and the
    /// build that there are.
    fn version_shown(&self) -> Option<String> {
        let build = self.build.as_ref().map(|build| format!("build-{build}"));
        let parts = [self.name.clone(), self.version.clone(), build];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        let put_together = (!parts.is_empty()).then(|| parts.join(" "));
        self.full_name.clone().or(put_together)
    }

    fn details(&self) -> [(String, Value); 5] {
        [
            ("vcenterProduct", &self.name),
            ("vcenterVersion", &self.version),
            ("vcenterBuild", &self.build),
            ("vcenterApiType", &self.api_type),
            ("vcenterApiVersion", &self.api_version),
        ]
        .map(|(name, fact)| (name.to_string(), json!(fact)))
    }
}

#[cfg(all(test, unix))]
mod tests;
