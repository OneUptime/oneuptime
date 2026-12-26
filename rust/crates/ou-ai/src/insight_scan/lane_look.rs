//! One look a telemetry lane's detectors share in a scan (Node's per-scan-context `looks` of
//! `TraceProblemDetector`, `LogProblemDetector` and `MetricProblemDetector`).
//!
//! A lane that files several kinds of finding reads the project's telemetry once a scan, for
//! every kind at once, so the same reads serve them all and an operation is one finding of the
//! kind that fits it best. The scanner still runs one detector per insight type: each hands back
//! its own kind of the shared look's findings. The look runs on the first detector's call; a
//! look that fails finds nothing, and says why in the log.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::OnceCell;

use super::{DetectorContext, InsightCandidate, InsightDetector};

/// What a lane reads a project's telemetry for, once a scan (`lookNow`).
#[async_trait]
pub trait LaneLook: Send + Sync + std::fmt::Debug {
    /// The look's name in the log.
    fn name(&self) -> &'static str;

    /// Every finding of every kind the lane files, for the project now.
    async fn look(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String>;
}

/// A lane's look for one project's scan, run once (`look`).
#[derive(Debug)]
pub struct SharedLook {
    look: Box<dyn LaneLook>,
    found: OnceCell<Vec<InsightCandidate>>,
}

impl SharedLook {
    /// A look not run yet.
    pub fn new(look: impl LaneLook + 'static) -> Arc<Self> {
        Arc::new(Self {
            look: Box::new(look),
            found: OnceCell::new(),
        })
    }

    /// The look's findings for this scan: run on the first call, handed to the later ones.
    /// Never fails: a look that failed finds nothing.
    pub async fn findings(&self, ctx: &DetectorContext<'_>) -> &[InsightCandidate] {
        self.found
            .get_or_init(|| async {
                match self.look.look(ctx).await {
                    Ok(found) => found,
                    Err(error) => {
                        tracing::error!(
                            project_id = %ctx.project_id,
                            look = self.look.name(),
                            error = %error,
                            "AI Insights: a lane's look failed; it finds nothing this scan"
                        );
                        Vec::new()
                    }
                }
            })
            .await
    }
}

/// One kind of a shared look's findings (Node's `TraceProblemKindDetector`).
#[derive(Debug, Clone)]
pub struct LookKindDetector {
    insight_type: &'static str,
    look: Arc<SharedLook>,
}

impl LookKindDetector {
    /// The `insight_type` findings of `look`.
    pub fn new(insight_type: &'static str, look: &Arc<SharedLook>) -> Self {
        Self {
            insight_type,
            look: Arc::clone(look),
        }
    }
}

#[async_trait]
impl InsightDetector for LookKindDetector {
    fn insight_type(&self) -> &'static str {
        self.insight_type
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        Ok(self
            .look
            .findings(ctx)
            .await
            .iter()
            .filter(|candidate| candidate.insight_type == self.insight_type)
            .cloned()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insight_scan::SetApart;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::Utc;
    use serde_json::json;
    use uuid::Uuid;

    #[derive(Debug, Default)]
    struct Counting {
        looks: Arc<AtomicUsize>,
        fails: bool,
    }

    fn candidate(insight_type: &'static str) -> InsightCandidate {
        InsightCandidate {
            insight_type,
            fingerprint: insight_type.to_string(),
            title: String::new(),
            detail_markdown: String::new(),
            severity: "Low",
            evidence: json!({}),
            service_name: None,
            resource_id: None,
            telemetry_service_id: None,
            telemetry_exception_id: None,
            trace_id: None,
            metric_name: None,
        }
    }

    #[async_trait]
    impl LaneLook for Counting {
        fn name(&self) -> &'static str {
            "counting"
        }

        async fn look(&self, _ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
            self.looks.fetch_add(1, Ordering::SeqCst);
            if self.fails {
                return Err("ClickHouse is down".to_string());
            }
            Ok(vec![candidate("A"), candidate("B"), candidate("A")])
        }
    }

    #[tokio::test]
    async fn the_kinds_share_one_look_and_a_failed_look_finds_nothing() -> Result<(), String> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .map_err(|error| error.to_string())?;
        let ctx = DetectorContext {
            pool: &pool,
            clickhouse: None,
            project_id: Uuid::from_u128(1),
            now: Utc::now(),
            telemetry: None,
            cache: None,
            kept: None,
            sensitivity_multiplier: 1.0,
            suppressed_fingerprints: &[],
            set_apart: &SetApart::default(),
        };
        let looks = Arc::new(AtomicUsize::new(0));
        let look = SharedLook::new(Counting {
            looks: Arc::clone(&looks),
            fails: false,
        });
        let a = LookKindDetector::new("A", &look);
        let b = LookKindDetector::new("B", &look);
        assert_eq!(a.detect(&ctx).await?.len(), 2);
        assert_eq!(b.detect(&ctx).await?.len(), 1);
        assert_eq!(
            LookKindDetector::new("C", &look).detect(&ctx).await?.len(),
            0
        );
        assert_eq!(looks.load(Ordering::SeqCst), 1);

        // A new scan looks again.
        let again = SharedLook::new(Counting {
            looks: Arc::clone(&looks),
            fails: false,
        });
        LookKindDetector::new("A", &again).detect(&ctx).await?;
        assert_eq!(looks.load(Ordering::SeqCst), 2);

        let failing = SharedLook::new(Counting {
            looks: Arc::clone(&looks),
            fails: true,
        });
        assert!(LookKindDetector::new("A", &failing)
            .detect(&ctx)
            .await?
            .is_empty());
        assert!(LookKindDetector::new("B", &failing)
            .detect(&ctx)
            .await?
            .is_empty());
        assert_eq!(looks.load(Ordering::SeqCst), 3);
        Ok(())
    }
}
