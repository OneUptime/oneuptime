//! Where a run of AI Insights' scan got to is kept for the next one at the moment it starts no
//! further project (#17621): a project whose scan never ends holds up none after it.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::insight_scan::InsightScanner;
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use parking_lot::Mutex;
use sqlx::PgPool;
use uuid::Uuid;

type Failure = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), Failure>;

/// The projects of a run, seen as each has its looks claimed. A run has time for `most` of them,
/// and until then the looks of those in `quick` alone are answered: no other is done before.
#[derive(Debug, Default)]
struct Looks {
    most: usize,
    quick: Vec<Uuid>,
    /// Whose looks are never answered: their scans never end.
    never: Vec<Uuid>,
    seen: Mutex<Vec<Uuid>>,
}

impl Looks {
    fn is_out_of_time(&self) -> bool {
        self.seen.lock().len() >= self.most
    }

    /// The projects that were started, in id order.
    fn started(&self) -> Vec<Uuid> {
        let mut started = self.seen.lock().clone();
        started.sort_unstable();
        started
    }
}

#[async_trait]
impl AtomicCacheBackend for Looks {
    async fn set_if_absent(
        &self,
        key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, CacheError> {
        let id = key.strip_prefix("ai-insight-scan-look-");
        let id = id.and_then(|rest| Uuid::parse_str(rest.get(..36)?).ok());
        let project = id.ok_or_else(|| CacheError::Backend(format!("{key} is no look")))?;
        if !self.seen.lock().contains(&project) {
            self.seen.lock().push(project);
        }
        if self.never.contains(&project) {
            std::future::pending::<()>().await;
        }
        while !self.quick.contains(&project) && !self.is_out_of_time() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(false)
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Ok(false)
    }
}

/// A server whose projects are looked through by one run after the other.
struct Server {
    pool: PgPool,
    cache: Arc<dyn CacheBackend>,
    /// Its projects, in id order.
    projects: Vec<Uuid>,
}

impl Server {
    async fn with_projects(pool: PgPool, count: usize) -> Result<Self, Failure> {
        let mut projects: Vec<Uuid> = (0..count).map(|_| Uuid::new_v4()).collect();
        projects.sort_unstable();
        for project in &projects {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAiInsights",
                       "enableProfileInsights", "enableTraceInsights", "enableExceptionInsights",
                       "enableLogInsights", "enableMetricInsights")
                   VALUES ($1, 1, 'Shop', $1::text, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
            )
            .bind(project)
            .execute(&pool)
            .await?;
        }
        Ok(Self {
            pool,
            cache: Arc::new(LocalCacheBackend::new(16)),
            projects,
        })
    }

    fn scanner(&self, looks: &Arc<Looks>) -> InsightScanner {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let products = ServerProducts::new(Arc::new(service), "", false);
        let cache = Some(Arc::clone(&self.cache));
        InsightScanner::new(self.pool.clone(), None, products, cache)
            .with_look_claims(Arc::clone(looks) as Arc<dyn AtomicCacheBackend>)
    }

    /// Where the next run goes on: after this project, or from the first one.
    async fn place(&self) -> Result<Option<Uuid>, Failure> {
        let place = self.cache.get("ai-insight-scan-cursor").await?;
        Ok(place.map(|place| Uuid::parse_str(&place)).transpose()?)
    }

    /// A run in which a project's scan never ends, dropped as its job's time is over: which
    /// projects it started, and the place it had kept by then.
    async fn run_cut_off(&self, looks: Looks) -> Result<(Vec<Uuid>, Uuid), Failure> {
        let before = self.place().await?;
        let looks = Arc::new(looks);
        let (scanner, time) = (self.scanner(&looks), Arc::clone(&looks));
        let run = tokio::spawn(async move {
            let out_of_time = move || time.is_out_of_time();
            scanner.scan_all_projects(&out_of_time).await
        });
        let kept = async {
            loop {
                let place = self.place().await?;
                if let Some(place) = place.filter(|_| place != before) {
                    return Ok::<Uuid, Failure>(place);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let kept = tokio::time::timeout(Duration::from_secs(60), kept).await??;
        assert!(!run.is_finished(), "a project's scan has not ended");
        run.abort();
        Ok((looks.started(), kept))
    }
}

#[tokio::test]
async fn the_next_run_goes_on_after_the_last_project_started_though_one_never_ends() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::with_projects(pool, 9).await?;
    let projects = &server.projects;

    // Five are looked at together. As the first is done the sixth is, and then the seventh; the
    // third never ends.
    let (started, kept) = server
        .run_cut_off(Looks {
            most: 7,
            quick: vec![projects[0], projects[5]],
            never: vec![projects[2]],
            ..Looks::default()
        })
        .await?;
    assert_eq!(started, projects[..7]);
    assert_eq!(kept, projects[6]);

    // The next run goes on after them to the last ones, and from there with the first ones.
    let looks = Arc::new(Looks {
        most: 7,
        quick: projects[7..].to_vec(),
        ..Looks::default()
    });
    let time = Arc::clone(&looks);
    let summary = server
        .scanner(&looks)
        .scan_all_projects(&move || time.is_out_of_time())
        .await;
    assert!(summary.stopped_early);
    assert_eq!(summary.projects_scanned, 7);
    assert_eq!(looks.started(), [&projects[..5], &projects[7..]].concat());
    assert_eq!(server.place().await?, Some(projects[4]));

    // One that has time for the rest of the round leaves the next to start from the first.
    let looks = Arc::new(Looks {
        most: usize::MAX,
        quick: projects.clone(),
        ..Looks::default()
    });
    let summary = server.scanner(&looks).scan_all_projects(&|| false).await;
    assert!(!summary.stopped_early);
    assert_eq!(looks.started(), [&projects[..4], &projects[5..]].concat());
    assert_eq!(server.place().await?, None);
    Ok(())
}

/// None of the projects it looks at is done when its time is up: the run says where it got to all
/// the same.
#[tokio::test]
async fn a_run_keeps_its_place_as_its_time_is_up_though_none_of_its_projects_is_done() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::with_projects(pool, 7).await?;
    let projects = &server.projects;
    let (started, kept) = server
        .run_cut_off(Looks {
            most: 5,
            never: projects[..5].to_vec(),
            ..Looks::default()
        })
        .await?;
    assert_eq!(started, projects[..5]);
    assert_eq!(kept, projects[4]);

    let looks = Arc::new(Looks {
        most: 2,
        ..Looks::default()
    });
    let time = Arc::clone(&looks);
    server
        .scanner(&looks)
        .scan_all_projects(&move || time.is_out_of_time())
        .await;
    assert_eq!(looks.started(), projects[5..]);
    assert_eq!(server.place().await?, Some(projects[6]));
    Ok(())
}
