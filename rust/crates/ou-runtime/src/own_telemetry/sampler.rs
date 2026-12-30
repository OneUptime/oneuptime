//! Which of OneUptime's own traces are sent when OpenTelemetry's own settings say it:
//! `OTEL_TRACES_SAMPLER` and `OTEL_TRACES_SAMPLER_ARG`. They decide alone then, and the two shares
//! of OneUptime (`OPENTELEMETRY_TRACES_SAMPLE_RATIO` and the one of ingest) are not used.

use ou_config::{parse_number_env_var, ConfigWarning, EnvSource};
use serde::{Deserialize, Serialize};

use super::is_trace_id_under_ratio;

/// OpenTelemetry's setting of the sampler.
const TRACES_SAMPLER_SETTING: &str = "OTEL_TRACES_SAMPLER";
/// OpenTelemetry's setting of the share that a sampler by share sends.
const TRACES_SAMPLER_ARG_SETTING: &str = "OTEL_TRACES_SAMPLER_ARG";
/// How the samplers begin that send what a caller's trace says it sends.
const PARENT_BASED: &str = "parentbased_";

/// One of the samplers of OpenTelemetry's specification.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TracesSampler {
    /// The share of the traces that is sent, of those it decides about itself.
    ratio: f64,
    /// Whether a request that goes on with a caller's trace is sent as the caller's is.
    follows_caller: bool,
}

impl TracesSampler {
    /// The sampler that `OTEL_TRACES_SAMPLER` names, in any case; `None` when it is not set, or
    /// names none that OneUptime has, which `warnings` says then.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Option<Self> {
        let named = env.parse_enum(
            TRACES_SAMPLER_SETTING,
            &[
                "always_on",
                "always_off",
                "traceidratio",
                "parentbased_always_on",
                "parentbased_always_off",
                "parentbased_traceidratio",
            ],
            "",
            warnings,
        );
        let ratio = match named.strip_prefix(PARENT_BASED).unwrap_or(named) {
            "always_on" => 1.0,
            "always_off" => 0.0,
            "traceidratio" => {
                parse_number_env_var(env, TRACES_SAMPLER_ARG_SETTING, 1.0, 0.0, warnings)
            }
            _ => return None,
        };
        Some(Self {
            ratio: ratio.min(1.0),
            follows_caller: named.starts_with(PARENT_BASED),
        })
    }

    /// The share it sends of the traces that begin here.
    pub fn ratio(self) -> f64 {
        self.ratio
    }

    /// Whether the trace is sent. `is_callers_sent` is what a caller says of its own trace, which
    /// this one goes on with; `None` for a trace that begins here.
    pub(super) fn sends(self, trace_id: &str, is_callers_sent: Option<bool>) -> bool {
        match is_callers_sent.filter(|_| self.follows_caller) {
            Some(is_sent) => is_sent,
            None => is_trace_id_under_ratio(trace_id, self.ratio),
        }
    }
}
