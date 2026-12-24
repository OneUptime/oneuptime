//! What the gate answers (`ProgressiveDelivery.ts`): whether to promote, hold or abort the canary,
//! with the scorecard behind it, in the shapes Argo Rollouts and Flagger read. Flagger, and a
//! caller that asks for it, read the decision from the status alone, so nothing but a promotion is
//! ever answered with a 2xx there.

use super::analyzer::{Analysis, Finding, MetricStatus, Verdict};
use super::evaluation::Comparison;
use super::payload::{GateRequest, Rollout};
use crate::oncall_calendar_feed::iso_millis;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_config::js::json_number;
use serde_json::{json, Map, Value};

/// What to do with the canary (`CanaryGateDecision`), and what a request may ask for when it
/// neither passes nor fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    Promote,
    Hold,
    Abort,
}

impl Decision {
    pub(super) fn named(name: &str) -> Option<Self> {
        [Self::Promote, Self::Hold, Self::Abort]
            .into_iter()
            .find(|decision| decision.as_str() == name)
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Promote => "promote",
            Self::Hold => "hold",
            Self::Abort => "abort",
        }
    }

    /// Its name to Flagger.
    const fn flagger_status(self) -> &'static str {
        match self {
            Self::Promote => "ok",
            Self::Hold => "hold",
            Self::Abort => "fail",
        }
    }

    /// What is decided of a canary with this verdict (`mapCanaryVerdictToGateDecision`).
    const fn of(verdict: Verdict, request: &GateRequest) -> Self {
        match verdict {
            Verdict::Pass => Self::Promote,
            Verdict::Fail => Self::Abort,
            Verdict::InsufficientData => request.on_insufficient_data,
            Verdict::Marginal => request.on_marginal,
        }
    }

    /// The status that says it (`resolveFlaggerHttpStatusCode`).
    fn status(self, request: &GateRequest) -> StatusCode {
        let status = match self {
            Self::Promote => Some(StatusCode::OK),
            Self::Hold => request.hold_status.or(request.fail_status),
            Self::Abort => request.fail_status,
        };
        status.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

/// The gate's decision and its body (`CanaryGateResponse`).
pub(super) struct Gate {
    decision: Decision,
    /// The status that says the decision.
    status: StatusCode,
    summary: String,
    body: Map<String, Value>,
}

fn number_or_null(value: Option<f64>) -> Value {
    value.map_or(Value::Null, json_number)
}

fn metric(finding: &Finding) -> Value {
    json!({
        "id": finding.id,
        "name": finding.name,
        "status": finding.status.as_str(),
        "score": match finding.status {
            MetricStatus::Pass | MetricStatus::Improved => json!(100),
            MetricStatus::Degraded => json!(0),
            MetricStatus::InsufficientData => Value::Null,
        },
        "weight": json_number(finding.weight),
        "critical": finding.is_critical,
        "pValue": number_or_null(finding.p_value),
        "effectSize": number_or_null(finding.effect_size),
        "relativeShift": number_or_null(finding.relative_shift),
        "explanation": finding.explanation,
    })
}

/// Adds the canary's names, those that are known.
fn add_names(body: &mut Map<String, Value>, rollout: &Rollout) {
    for (field, name) in [
        ("name", &rollout.name),
        ("namespace", &rollout.namespace),
        ("phase", &rollout.phase),
    ] {
        if let Some(name) = name {
            body.insert(field.to_string(), json!(name));
        }
    }
}

impl Gate {
    /// The answer to `request`, which `analysis` was made for at `now`
    /// (`formatCanaryGateResponse`).
    pub(super) fn of(
        request: &GateRequest,
        comparison: &Comparison,
        analysis: &Analysis,
        now: DateTime<Utc>,
    ) -> Self {
        let decision = Decision::of(analysis.verdict, request);
        let status = decision.status(request);
        let is_promoted = decision == Decision::Promote;
        let score = json_number(analysis.score);
        let verdict = analysis.verdict.as_str();
        let summary = &analysis.summary;
        let mut flagger = Map::new();
        flagger.insert("status".to_string(), json!(decision.flagger_status()));
        flagger.insert("httpStatusCode".to_string(), json!(status.as_u16()));
        flagger.insert("pass".to_string(), json!(is_promoted));
        flagger.insert("decision".to_string(), json!(decision.as_str()));
        flagger.insert("score".to_string(), score.clone());
        flagger.insert("verdict".to_string(), json!(verdict));
        flagger.insert("message".to_string(), json!(summary));
        add_names(&mut flagger, &request.rollout);

        let counts = analysis.counts;
        let body = json!({
            "decision": decision.as_str(),
            "pass": is_promoted,
            "score": score,
            "rawScore": json_number(analysis.raw_score),
            "verdict": verdict,
            "summary": summary,
            "serviceId": request.service_id,
            "baselineVersion": request.baseline_version,
            "canaryVersion": request.canary_version,
            "evaluatedAt": iso_millis(now),
            "window": {
                "startTime": iso_millis(request.start),
                "endTime": iso_millis(request.end),
                "bucketSizeInSeconds": json_number(comparison.bucket_seconds),
            },
            "criticalFailures": analysis.critical_failures,
            "insufficientCriticalMetrics": analysis.critical_without_data,
            "counts": {
                "total": counts.total,
                "passed": counts.passed,
                "improved": counts.improved,
                "degraded": counts.degraded,
                "insufficientData": counts.insufficient_data,
            },
            "metrics": analysis.findings.iter().map(metric).collect::<Vec<Value>>(),
            "argoRollouts": {
                "ok": is_promoted,
                "pass": is_promoted,
                "promote": is_promoted,
                "abort": decision == Decision::Abort,
                "hold": decision == Decision::Hold,
                "decision": decision.as_str(),
                "score": score,
                "verdict": verdict,
                "summary": summary,
            },
            "flagger": flagger,
        });
        Self {
            decision,
            status,
            summary: summary.clone(),
            body: match body {
                Value::Object(body) => body,
                _ => Map::new(),
            },
        }
    }

    /// The answer of `/evaluate`: by its status too only when the request asked for that.
    pub(super) fn into_answer(self, request: &GateRequest) -> (StatusCode, Map<String, Value>) {
        let stops = self.decision != Decision::Promote;
        let status = if request.says_by_status && stops {
            self.status
        } else {
            StatusCode::OK
        };
        (status, self.body)
    }

    /// The answer of `/flagger`, whose webhook reads its status alone.
    pub(super) fn into_flagger_answer(self, rollout: &Rollout) -> (StatusCode, Map<String, Value>) {
        let mut body = self.body;
        body.insert("status".to_string(), json!(self.decision.flagger_status()));
        body.insert("httpStatusCode".to_string(), json!(self.status.as_u16()));
        body.insert("message".to_string(), json!(self.summary));
        add_names(&mut body, rollout);
        (self.status, body)
    }
}
