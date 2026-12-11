//! Background GitHub repository stats cache (`FetchGitHubStars` + `FetchGitHubStats`, `#13773`).

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use url::Url;

/// Floor contributor count shown before the first GitHub walk finishes.
pub const DEFAULT_CONTRIBUTORS: u64 = 120;
/// Floor commit count shown before the first GitHub fetch finishes.
pub const DEFAULT_COMMITS: u64 = 52_000;

/// Public GitHub contributor record rendered on `/about`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubContributor {
    pub login: String,
    pub avatar_url: String,
    pub html_url: String,
    pub contributions: u64,
}

/// Result of walking GitHub's contributors endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubContributorsWalk {
    pub contributors: Vec<GitHubContributor>,
    pub complete: bool,
}

/// Thread-safe in-memory cache of GitHub stars, commits, and contributors.
#[derive(Debug)]
pub struct GitHubStatsStore {
    inner: RwLock<StatsInner>,
}

#[derive(Debug)]
struct StatsInner {
    stars: Option<u64>,
    contributors_count: Option<u64>,
    commits_count: Option<u64>,
    contributors: Vec<GitHubContributor>,
}

impl Default for GitHubStatsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl GitHubStatsStore {
    /// Creates a new empty `GitHubStatsStore` initialized with safe floor defaults.
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(StatsInner {
                stars: None,
                contributors_count: None,
                commits_count: None,
                contributors: Vec::new(),
            }),
        }
    }

    /// Cached GitHub stars count, or `None` before the first successful fetch.
    pub fn stars_count(&self) -> Option<u64> {
        self.inner.read().stars
    }

    /// Cached formatted GitHub stars string (e.g. `"12.3k+"`), or `None`.
    pub fn formatted_stars(&self) -> Option<String> {
        format_star_count(self.stars_count())
    }

    /// Cached contributor count (falling back to `DEFAULT_CONTRIBUTORS`).
    pub fn contributors_count(&self) -> u64 {
        self.inner
            .read()
            .contributors_count
            .filter(|&c| c > 0)
            .unwrap_or(DEFAULT_CONTRIBUTORS)
    }

    /// Cached formatted contributor count (e.g. `"120+"`).
    pub fn formatted_contributors(&self) -> String {
        format_rounded_count(self.contributors_count())
    }

    /// Cached commits count (falling back to `DEFAULT_COMMITS`).
    pub fn commits_count(&self) -> u64 {
        self.inner
            .read()
            .commits_count
            .filter(|&c| c > 0)
            .unwrap_or(DEFAULT_COMMITS)
    }

    /// Cached formatted commits count (e.g. `"52k+"`).
    pub fn formatted_commits(&self) -> String {
        format_rounded_count(self.commits_count())
    }

    /// Cached contributor list rendered on `/about`.
    pub fn contributors(&self) -> Vec<GitHubContributor> {
        self.inner.read().contributors.clone()
    }

    /// Updates cached star count when `count > 0`.
    pub fn set_stars(&self, count: u64) {
        if count > 0 {
            self.inner.write().stars = Some(count);
        }
    }

    /// Updates cached commit count when `count > 0`.
    pub fn set_commits(&self, count: u64) {
        if count > 0 {
            self.inner.write().commits_count = Some(count);
        }
    }

    /// Keeps a contributors walk when complete or strictly larger than what is already kept.
    pub fn keep_contributors(&self, walk: GitHubContributorsWalk) {
        if walk.contributors.is_empty() {
            return;
        }
        let mut guard = self.inner.write();
        if !walk.complete && walk.contributors.len() <= guard.contributors.len() {
            return;
        }
        guard.contributors_count = Some(walk.contributors.len() as u64);
        guard.contributors = walk.contributors;
    }

    /// Fetches `stargazers_count` from `<api_base>/repos/oneuptime/oneuptime`.
    pub async fn refresh_stars(&self, api_base: &str) -> Result<Option<u64>, String> {
        let client = github_http_client()?;
        let url = format!(
            "{}/repos/oneuptime/oneuptime",
            api_base.trim_end_matches('/')
        );
        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("github stars fetch failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("github stars HTTP {}", resp.status()));
        }
        let json: Value = resp.json().await.map_err(map_reqwest_err)?;
        if let Some(count) = json.get("stargazers_count").and_then(Value::as_u64) {
            if count > 0 {
                self.set_stars(count);
                return Ok(Some(count));
            }
        }
        Ok(None)
    }

    /// Fetches contributors (paginated) and commit count (via `Link` header) from `api_base`.
    pub async fn refresh_stats(&self, api_base: &str) -> Result<(), String> {
        let client = github_http_client()?;
        let base = api_base.trim_end_matches('/');

        // 1. Contributors walk (bounded to 10 pages of 100)
        let mut collected = Vec::new();
        let mut complete = false;
        let mut next_url = Some(format!(
            "{base}/repos/oneuptime/oneuptime/contributors?per_page=100&page=1"
        ));
        for _ in 0..10 {
            let url = match next_url.take() {
                Some(u) => u,
                None => break,
            };
            let Ok(resp) = client.get(&url).send().await else {
                break;
            };
            if !resp.status().is_success() {
                break;
            }
            let link_hdr = resp
                .headers()
                .get("link")
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            let Ok(page_items) = resp.json::<Vec<GitHubContributor>>().await else {
                break;
            };
            let is_empty = page_items.is_empty();
            collected.extend(page_items);
            if is_empty {
                complete = true;
                break;
            }
            next_url = link_header_rel_url(link_hdr.as_deref(), "next");
            if next_url.is_none() {
                complete = true;
                break;
            }
        }
        self.keep_contributors(GitHubContributorsWalk {
            contributors: collected,
            complete,
        });

        // 2. Commits count via `Link: ... rel="last"` header
        let commits_url =
            format!("{base}/repos/oneuptime/oneuptime/commits?sha=master&per_page=1&page=1");
        if let Ok(resp) = client.get(&commits_url).send().await {
            if resp.status().is_success() {
                let link_hdr = resp.headers().get("link").and_then(|v| v.to_str().ok());
                if let Some(count) = commit_count_from_link_header(link_hdr) {
                    self.set_commits(count);
                }
            }
        }
        Ok(())
    }
}

fn map_reqwest_err(err: reqwest::Error) -> String {
    err.to_string()
}

fn github_http_client() -> Result<reqwest::Client, String> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/vnd.github.v3+json"),
    );
    headers.insert(
        reqwest::header::USER_AGENT,
        reqwest::header::HeaderValue::from_static("OneUptime-Home"),
    );
    reqwest::Client::builder()
        .default_headers(headers)
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(map_reqwest_err)
}

/// Formats GitHub stars matching `packages/Home/Jobs/FetchGitHubStars.ts` (floor to 0.1k).
pub fn format_star_count(count: Option<u64>) -> Option<String> {
    let c = count?;
    if c >= 1000 {
        let tenths = c / 100;
        let whole = tenths / 10;
        let frac = tenths % 10;
        if frac == 0 {
            Some(format!("{whole}k+"))
        } else {
            Some(format!("{whole}.{frac}k+"))
        }
    } else {
        Some(format!("{c}+"))
    }
}

/// Formats commit/contributor counts matching `packages/Home/Jobs/FetchGitHubStats.ts` (floor to 1k).
pub fn format_rounded_count(count: u64) -> String {
    if count >= 1000 {
        format!("{}k+", count / 1000)
    } else {
        format!("{count}+")
    }
}

/// Extracts the URL for a given `rel` (e.g. `"last"` or `"next"`) from an RFC 5988 `Link` header.
pub fn link_header_rel_url(link: Option<&str>, target_rel: &str) -> Option<String> {
    let raw = link?;
    for part in raw.split(',') {
        let trimmed = part.trim();
        let Some(start) = trimmed.find('<') else {
            continue;
        };
        let Some(end) = trimmed[start + 1..].find('>') else {
            continue;
        };
        let url_part = &trimmed[start + 1..start + 1 + end];
        let params = &trimmed[start + 1 + end + 1..];
        let wanted = format!("rel=\"{target_rel}\"");
        let wanted_bare = format!("rel={target_rel}");
        if params.contains(&wanted) || params.contains(&wanted_bare) {
            return Some(url_part.to_string());
        }
    }
    None
}

/// Extracts total commit count from GitHub's `Link: <...?page=N>; rel="last"` header.
pub fn commit_count_from_link_header(link: Option<&str>) -> Option<u64> {
    let last_url = link_header_rel_url(link, "last")?;
    let parsed = Url::parse(&last_url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == "page" {
            if let Ok(n) = v.parse::<u64>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderValue, routing::get, Json, Router};
    use tokio::net::TcpListener;

    #[test]
    fn star_commit_and_link_header_formatting_match_node() {
        assert_eq!(format_star_count(None), None);
        assert_eq!(format_star_count(Some(950)), Some("950+".into()));
        assert_eq!(format_star_count(Some(1000)), Some("1k+".into()));
        assert_eq!(format_star_count(Some(12390)), Some("12.3k+".into()));
        assert_eq!(format_star_count(Some(12099)), Some("12k+".into()));

        assert_eq!(format_rounded_count(122), "122+");
        assert_eq!(format_rounded_count(28_001), "28k+");
        assert_eq!(format_rounded_count(52_979), "52k+");

        let link = "<https://api.github.com/repositories/1/commits?sha=master&per_page=1&page=2>; rel=\"next\", <https://api.github.com/repositories/1/commits?sha=master&per_page=1&page=53120>; rel=\"last\"";
        assert_eq!(commit_count_from_link_header(Some(link)), Some(53_120));
        assert_eq!(commit_count_from_link_header(None), None);
        assert_eq!(commit_count_from_link_header(Some("malformed")), None);
        assert_eq!(
            commit_count_from_link_header(Some("<not-a-url>; rel=\"last\"")),
            None
        );
        assert_eq!(
            commit_count_from_link_header(Some("<https://api.github.com/c?page=0>; rel=\"last\"")),
            None
        );
    }

    #[tokio::test]
    async fn github_stats_store_fetches_and_preserves_complete_walks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = GitHubStatsStore::default();
        assert_eq!(store.contributors_count(), DEFAULT_CONTRIBUTORS);
        assert_eq!(store.commits_count(), DEFAULT_COMMITS);
        assert_eq!(store.formatted_contributors(), "120+");
        assert_eq!(store.formatted_commits(), "52k+");
        assert_eq!(store.formatted_stars(), None);

        // Keep contributors guardrails
        store.keep_contributors(GitHubContributorsWalk {
            contributors: vec![],
            complete: true,
        });
        assert!(store.contributors().is_empty());

        let alice = GitHubContributor {
            login: "alice".into(),
            avatar_url: "https://example.com/a.png".into(),
            html_url: "https://github.com/alice".into(),
            contributions: 42,
        };
        let bob = GitHubContributor {
            login: "bob".into(),
            avatar_url: "https://example.com/b.png".into(),
            html_url: "https://github.com/bob".into(),
            contributions: 10,
        };
        store.keep_contributors(GitHubContributorsWalk {
            contributors: vec![alice.clone(), bob.clone()],
            complete: true,
        });
        // Incomplete shorter walk does not replace complete longer walk
        store.keep_contributors(GitHubContributorsWalk {
            contributors: vec![alice.clone()],
            complete: false,
        });
        assert_eq!(store.contributors().len(), 2);

        // Local mock GitHub API
        let app = Router::new()
            .route(
                "/repos/oneuptime/oneuptime",
                get(|| async { Json(serde_json::json!({ "stargazers_count": 15432 })) }),
            )
            .route(
                "/repos/oneuptime/oneuptime/contributors",
                get({
                    let a = alice.clone();
                    move || {
                        let items = vec![a.clone()];
                        async move { Json(items) }
                    }
                }),
            )
            .route(
                "/repos/oneuptime/oneuptime/commits",
                get(|| async {
                    let mut hdrs = axum::http::HeaderMap::new();
                    hdrs.insert(
                        "link",
                        HeaderValue::from_static(
                            "<https://api.github.com/repos/oneuptime/oneuptime/commits?per_page=1&page=61234>; rel=\"last\"",
                        ),
                    );
                    (hdrs, Json(serde_json::json!([])))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx1, rx1) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx1.await;
                })
                .await;
        });

        let base = format!("http://{addr}");
        let stars = store.refresh_stars(&base).await?;
        assert_eq!(stars, Some(15432));
        assert_eq!(store.formatted_stars().as_deref(), Some("15.4k+"));

        store.refresh_stats(&base).await?;
        assert_eq!(store.commits_count(), 61234);
        assert_eq!(store.contributors_count(), 1);
        assert_eq!(store.contributors()[0].login, "alice");
        let _ = tx1.send(());
        let _ = server.await;

        // Multi-page contributors pagination (page 1 -> page 2), commits without Link, missing stargazers_count
        let l2 = TcpListener::bind("127.0.0.1:0").await?;
        let a2 = l2.local_addr()?;
        let page2_link =
            format!("<http://{a2}/repos/oneuptime/oneuptime/contributors?page=2>; rel=\"next\"");
        let err_app = Router::new()
            .route(
                "/repos/oneuptime/oneuptime",
                get(|| async { Json(serde_json::json!({ "name": "no-stars-field" })) }),
            )
            .route(
                "/repos/oneuptime/oneuptime/contributors",
                get(
                    move |axum::extract::Query(q): axum::extract::Query<
                        std::collections::HashMap<String, String>,
                    >| {
                        let next_hdr = page2_link.clone();
                        async move {
                            if q.get("page").map(String::as_str) == Some("2") {
                                (
                                    axum::http::HeaderMap::new(),
                                    Json(Vec::<GitHubContributor>::new()),
                                )
                            } else {
                                let mut h = axum::http::HeaderMap::new();
                                if let Ok(v) = HeaderValue::from_str(&next_hdr) {
                                    h.insert("link", v);
                                }
                                (
                                    h,
                                    Json(vec![GitHubContributor {
                                        login: "c1".into(),
                                        avatar_url: "u".into(),
                                        html_url: "h".into(),
                                        contributions: 1,
                                    }]),
                                )
                            }
                        }
                    },
                ),
            )
            .route(
                "/repos/oneuptime/oneuptime/commits",
                get(|| async { (axum::http::StatusCode::OK, Json(serde_json::json!([]))) }),
            );
        let (tx2, rx2) = tokio::sync::oneshot::channel::<()>();
        let s2 = tokio::spawn(async move {
            let _ = axum::serve(l2, err_app)
                .with_graceful_shutdown(async move {
                    let _ = rx2.await;
                })
                .await;
        });
        assert_eq!(store.refresh_stars(&format!("http://{a2}")).await?, None);
        store.refresh_stats(&format!("http://{a2}")).await?;
        assert!(store.refresh_stars("http://127.0.0.1:1").await.is_err());
        let _ = tx2.send(());
        let _ = s2.await;

        // Exercise zero-count guards, HTTP 500 stars, invalid JSON stars, malformed Link headers, and contributor errors
        store.set_stars(0);
        store.set_commits(0);
        assert_eq!(
            link_header_rel_url(Some("<https://unclosed-link; rel=\"next\""), "next"),
            None
        );
        assert_eq!(
            commit_count_from_link_header(Some(
                "<https://api.github.com/commits?page=notnum>; rel=\"last\""
            )),
            None
        );

        let app3 = Router::new()
            .route(
                "/repos/oneuptime/oneuptime",
                get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/repos/oneuptime/oneuptime/contributors",
                get(|| async { "not-json" }),
            )
            .route(
                "/repos/oneuptime/oneuptime/commits",
                get(|| async { axum::http::StatusCode::FORBIDDEN }),
            );
        let l3 = TcpListener::bind("127.0.0.1:0").await?;
        let a3 = l3.local_addr()?;
        let (tx3, rx3) = tokio::sync::oneshot::channel::<()>();
        let s3 = tokio::spawn(async move {
            let _ = axum::serve(l3, app3)
                .with_graceful_shutdown(async move {
                    let _ = rx3.await;
                })
                .await;
        });
        assert!(store.refresh_stars(&format!("http://{a3}")).await.is_err());
        store.refresh_stats(&format!("http://{a3}")).await?;
        let _ = tx3.send(());
        let _ = s3.await;

        let star_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let star_calls_c = std::sync::Arc::clone(&star_calls);
        let app4 = Router::new()
            .route(
                "/repos/oneuptime/oneuptime",
                get(move || {
                    let c = std::sync::Arc::clone(&star_calls_c);
                    async move {
                        if c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                            (
                                axum::http::StatusCode::OK,
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                r#"{"stargazers_count":0}"#,
                            )
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                "not-json",
                            )
                        }
                    }
                }),
            )
            .route(
                "/repos/oneuptime/oneuptime/contributors",
                get(|| async { axum::http::StatusCode::BAD_GATEWAY }),
            );
        let l4 = TcpListener::bind("127.0.0.1:0").await?;
        let a4 = l4.local_addr()?;
        let (tx4, rx4) = tokio::sync::oneshot::channel::<()>();
        let s4 = tokio::spawn(async move {
            let _ = axum::serve(l4, app4)
                .with_graceful_shutdown(async move {
                    let _ = rx4.await;
                })
                .await;
        });
        assert_eq!(store.refresh_stars(&format!("http://{a4}")).await?, None);
        assert!(store.refresh_stars(&format!("http://{a4}")).await.is_err());
        store.refresh_stats(&format!("http://{a4}")).await?;
        // Unreachable base exercises network error path in refresh_stats
        store.refresh_stats("http://127.0.0.1:1").await?;
        let _ = tx4.send(());
        let _ = s4.await;

        Ok(())
    }
}
