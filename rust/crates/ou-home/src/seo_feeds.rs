//! Dynamic XML Sitemaps & RSS 2.0 feeds with 10-minute in-memory caching
//! (`packages/Home/Utils/Sitemap.ts`, `packages/Home/Utils/RssFeed.ts`, `#13772`).

use crate::blog::{
    blog_tag_feed_path, blog_tag_page_path, BlogPostHeader, BlogStore, BlogTagSummary,
};
use crate::catalog::home_catalog;
use chrono::{NaiveDate, Utc};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Number of blog post URLs per paginated `/sitemap-blog-:page.xml`.
pub const BLOG_POSTS_PER_SITEMAP: usize = 1000;
/// Maximum items in an RSS 2.0 feed.
pub const MAX_RSS_ITEMS: usize = 100;
/// Default sitemap/RSS in-memory cache TTL (10 minutes).
pub const FEED_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// All canonical static HTML routes included in `/sitemap-pages.xml`
/// (excluding redirect routes, machine-readable endpoints, and parameterized routes).
pub const STATIC_SITEMAP_PATHS: &[(&str, &str, &str)] = &[
    ("/", "1.0", "daily"),
    // Core products (40)
    ("/product/status-page", "0.9", "weekly"),
    ("/product/monitoring", "0.9", "weekly"),
    ("/product/incident-management", "0.9", "weekly"),
    ("/product/on-call", "0.9", "weekly"),
    ("/product/logs-management", "0.9", "weekly"),
    ("/product/security-events", "0.9", "weekly"),
    ("/product/metrics", "0.9", "weekly"),
    ("/product/traces", "0.9", "weekly"),
    ("/product/exceptions", "0.9", "weekly"),
    ("/product/workflows", "0.9", "weekly"),
    ("/product/dashboards", "0.9", "weekly"),
    ("/product/ai-agent", "0.9", "weekly"),
    ("/product/scheduled-maintenance", "0.9", "weekly"),
    ("/product/kubernetes", "0.9", "weekly"),
    ("/product/docker", "0.9", "weekly"),
    ("/product/podman", "0.9", "weekly"),
    ("/product/host", "0.9", "weekly"),
    ("/product/proxmox", "0.9", "weekly"),
    ("/product/vmware", "0.9", "weekly"),
    ("/product/ai-observability", "0.9", "weekly"),
    ("/product/data-observability", "0.9", "weekly"),
    ("/product/ceph", "0.9", "weekly"),
    ("/product/openstack", "0.9", "weekly"),
    ("/product/xcp-ng", "0.9", "weekly"),
    ("/product/storage-arrays", "0.9", "weekly"),
    ("/product/data-security", "0.9", "weekly"),
    ("/product/docker-swarm", "0.9", "weekly"),
    ("/product/iot", "0.9", "weekly"),
    ("/product/network-monitoring", "0.9", "weekly"),
    ("/product/observability", "0.9", "weekly"),
    ("/product/topology", "0.9", "weekly"),
    ("/product/serverless", "0.9", "weekly"),
    ("/product/rum", "0.9", "weekly"),
    ("/product/cloud", "0.9", "weekly"),
    ("/product/app-platforms", "0.9", "weekly"),
    ("/product/profiles", "0.9", "weekly"),
    ("/product/services", "0.9", "weekly"),
    ("/product/databases", "0.9", "weekly"),
    ("/product/queues", "0.9", "weekly"),
    ("/product/runbooks", "0.9", "weekly"),
    ("/product/openshift", "0.8", "weekly"),
    // Tools
    ("/tool/mcp-server", "0.5", "monthly"),
    ("/tool/cli", "0.5", "monthly"),
    // Solutions
    ("/solutions/devops", "0.8", "weekly"),
    ("/solutions/sre", "0.8", "weekly"),
    ("/solutions/platform", "0.8", "weekly"),
    ("/solutions/developers", "0.8", "weekly"),
    ("/solutions/incident-response", "0.5", "monthly"),
    ("/solutions/uptime-monitoring", "0.5", "monthly"),
    ("/solutions/observability", "0.5", "monthly"),
    ("/solutions/status-communication", "0.5", "monthly"),
    // Industries
    ("/industries/fintech", "0.8", "weekly"),
    ("/industries/saas", "0.8", "weekly"),
    ("/industries/healthcare", "0.8", "weekly"),
    ("/industries/ecommerce", "0.8", "weekly"),
    ("/industries/media", "0.8", "weekly"),
    ("/industries/government", "0.8", "weekly"),
    // Core marketing & enterprise
    ("/pricing", "0.9", "weekly"),
    ("/enterprise/demo", "0.9", "weekly"),
    ("/enterprise/self-hosted", "0.9", "weekly"),
    ("/enterprise/air-gapped", "0.8", "weekly"),
    ("/enterprise/air-gapped/observability", "0.8", "weekly"),
    ("/enterprise/air-gapped/log-management", "0.8", "weekly"),
    ("/enterprise/air-gapped/monitoring", "0.8", "weekly"),
    (
        "/enterprise/air-gapped/incident-management",
        "0.8",
        "weekly",
    ),
    ("/enterprise/air-gapped/on-call", "0.8", "weekly"),
    ("/enterprise/air-gapped/status-pages", "0.8", "weekly"),
    ("/enterprise/air-gapped/kubernetes", "0.8", "weekly"),
    ("/enterprise/air-gapped/network-monitoring", "0.8", "weekly"),
    ("/enterprise/air-gapped/infrastructure", "0.8", "weekly"),
    ("/enterprise/air-gapped/ai", "0.8", "weekly"),
    ("/enterprise/air-gapped/security-events", "0.8", "weekly"),
    ("/enterprise/air-gapped/workflows", "0.8", "weekly"),
    ("/enterprise/overview", "0.8", "weekly"),
    ("/trust", "0.8", "weekly"),
    ("/resellers", "0.6", "monthly"),
    ("/about", "0.7", "weekly"),
    ("/support", "0.7", "weekly"),
    ("/compare", "0.8", "weekly"),
    ("/integrations", "0.8", "weekly"),
    ("/books", "0.7", "monthly"),
    ("/blog", "0.7", "daily"),
    ("/oss-friends", "0.3", "monthly"),
    // Legal pages (28)
    ("/legal/terms", "0.3", "monthly"),
    ("/legal/privacy", "0.3", "monthly"),
    ("/legal/code-of-conduct", "0.3", "monthly"),
    ("/legal/contact", "0.3", "monthly"),
    ("/legal/subprocessors", "0.3", "monthly"),
    ("/legal/dpa", "0.3", "monthly"),
    ("/legal/ccpa", "0.3", "monthly"),
    ("/legal/cookies", "0.3", "monthly"),
    ("/legal/hipaa", "0.3", "monthly"),
    ("/legal/dmca", "0.3", "monthly"),
    ("/legal/pci", "0.3", "monthly"),
    ("/legal/iso-27001", "0.3", "monthly"),
    ("/legal/iso-27017", "0.3", "monthly"),
    ("/legal/iso-27018", "0.3", "monthly"),
    ("/legal/soc-2", "0.3", "monthly"),
    ("/legal/soc-3", "0.3", "monthly"),
    ("/legal/vpat", "0.3", "monthly"),
    ("/legal/data-residency", "0.3", "monthly"),
    ("/legal/gdpr", "0.3", "monthly"),
    ("/legal/21-cfr-part-11", "0.3", "monthly"),
    ("/legal/gamp-5", "0.3", "monthly"),
    ("/legal/annex-11", "0.3", "monthly"),
    ("/legal/iso-9001", "0.3", "monthly"),
    ("/legal/gxp-cloud", "0.3", "monthly"),
    ("/legal/csa-star", "0.3", "monthly"),
    ("/legal/fedramp", "0.3", "monthly"),
    ("/legal/sla", "0.3", "monthly"),
    ("/legal/security", "0.3", "monthly"),
    ("/legal/deprecation-policy", "0.3", "monthly"),
];

#[derive(Debug, Clone)]
struct CachedXml {
    body: String,
    generated_at: Instant,
}

/// Thread-safe cached generator for XML sitemaps and RSS 2.0 feeds.
#[derive(Debug)]
pub struct FeedCache {
    entries: Mutex<HashMap<String, CachedXml>>,
    ttl: Duration,
}

impl Default for FeedCache {
    fn default() -> Self {
        Self::new()
    }
}

impl FeedCache {
    /// Creates an empty `FeedCache` keeping each document for `FEED_CACHE_TTL`.
    pub fn new() -> Self {
        Self::with_ttl(FEED_CACHE_TTL)
    }

    /// Creates an empty `FeedCache` that rebuilds a document once it is `ttl` old.
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    /// Invalidates all cached XML sitemaps and RSS feeds (e.g. after `UpdateBlog` pulls new commits).
    pub fn clear(&self) {
        self.entries.lock().clear();
    }

    fn get_or_build<F>(&self, key: &str, build: F) -> String
    where
        F: FnOnce() -> String,
    {
        {
            let guard = self.entries.lock();
            if let Some(entry) = guard.get(key) {
                if entry.generated_at.elapsed() < self.ttl {
                    return entry.body.clone();
                }
            }
        }
        let body = build();
        self.entries.lock().insert(
            key.to_string(),
            CachedXml {
                body: body.clone(),
                generated_at: Instant::now(),
            },
        );
        body
    }

    /// Generates `/sitemap.xml` (sitemap index including pages, compare, integrations, blog, docs, reference).
    pub fn sitemap_index_xml(&self, home_url: &str, blog: &BlogStore) -> String {
        let base = home_url.trim_end_matches('/');
        self.get_or_build(&format!("sitemap-index:{base}"), || {
            let posts = blog.post_list(None);
            let blog_pages = posts.len().div_ceil(BLOG_POSTS_PER_SITEMAP);

            let mut xml = String::from(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
            );
            for path in [
                "/sitemap-pages.xml",
                "/sitemap-compare.xml",
                "/sitemap-integrations.xml",
            ] {
                xml.push_str(&format!(
                    "  <sitemap>\n    <loc>{}{}</loc>\n  </sitemap>\n",
                    escape_xml(base),
                    path
                ));
            }
            for page in 1..=blog_pages {
                let start = (page - 1) * BLOG_POSTS_PER_SITEMAP;
                let end = (start + BLOG_POSTS_PER_SITEMAP).min(posts.len());
                let newest = posts[start..end]
                    .iter()
                    .filter_map(|p| post_lastmod_iso(blog, p))
                    .max();
                xml.push_str("  <sitemap>\n");
                xml.push_str(&format!(
                    "    <loc>{}/sitemap-blog-{page}.xml</loc>\n",
                    escape_xml(base)
                ));
                if let Some(lastmod) = newest {
                    xml.push_str(&format!("    <lastmod>{lastmod}</lastmod>\n"));
                }
                xml.push_str("  </sitemap>\n");
            }
            for path in ["/sitemap-docs.xml", "/sitemap-reference.xml"] {
                xml.push_str(&format!(
                    "  <sitemap>\n    <loc>{}{}</loc>\n  </sitemap>\n",
                    escape_xml(base),
                    path
                ));
            }
            xml.push_str("</sitemapindex>\n");
            xml
        })
    }

    /// Generates `/sitemap-pages.xml`.
    pub fn pages_sitemap_xml(&self, home_url: &str) -> String {
        let base = home_url.trim_end_matches('/');
        self.get_or_build(&format!("sitemap-pages:{base}"), || {
            let mut xml = urlset_header();
            for &(path, priority, changefreq) in STATIC_SITEMAP_PATHS {
                let loc = if path == "/" {
                    base.to_string()
                } else {
                    format!("{base}{path}")
                };
                append_url_entry(&mut xml, &loc, None, changefreq, priority);
            }
            xml.push_str("</urlset>\n");
            xml
        })
    }

    /// Generates `/sitemap-compare.xml` for all 29 product comparisons.
    pub fn compare_sitemap_xml(&self, home_url: &str) -> String {
        let base = home_url.trim_end_matches('/');
        self.get_or_build(&format!("sitemap-compare:{base}"), || {
            let mut xml = urlset_header();
            for slug in &home_catalog().compare_slugs {
                append_url_entry(
                    &mut xml,
                    &format!("{base}/compare/{slug}"),
                    None,
                    "monthly",
                    "0.7",
                );
            }
            xml.push_str("</urlset>\n");
            xml
        })
    }

    /// Generates `/sitemap-integrations.xml` for all 43 OpenTelemetry framework guides.
    pub fn integrations_sitemap_xml(&self, home_url: &str) -> String {
        let base = home_url.trim_end_matches('/');
        self.get_or_build(&format!("sitemap-integrations:{base}"), || {
            let mut xml = urlset_header();
            for slug in &home_catalog().integrations.guide_slugs {
                append_url_entry(
                    &mut xml,
                    &format!("{base}/integrations/opentelemetry/{slug}"),
                    None,
                    "monthly",
                    "0.8",
                );
            }
            xml.push_str("</urlset>\n");
            xml
        })
    }

    /// Returns total paginated blog sitemap count.
    pub fn blog_sitemap_page_count(blog: &BlogStore) -> usize {
        blog.post_list(None).len().div_ceil(BLOG_POSTS_PER_SITEMAP)
    }

    /// Generates `/sitemap-blog-:page.xml` (1-indexed), or `None` if `page` is out of range.
    pub fn blog_sitemap_xml(
        &self,
        home_url: &str,
        blog: &BlogStore,
        page: usize,
    ) -> Option<String> {
        if page < 1 {
            return None;
        }
        let posts = blog.post_list(None);
        let total_pages = posts.len().div_ceil(BLOG_POSTS_PER_SITEMAP);
        if page > total_pages {
            return None;
        }
        let base = home_url.trim_end_matches('/');
        Some(
            self.get_or_build(&format!("sitemap-blog:{base}:{page}"), || {
                let start = (page - 1) * BLOG_POSTS_PER_SITEMAP;
                let end = (start + BLOG_POSTS_PER_SITEMAP).min(posts.len());
                let mut xml = urlset_header();
                for post in &posts[start..end] {
                    let loc = full_post_url(base, &post.blog_url);
                    let lastmod = post_lastmod_iso(blog, post);
                    append_url_entry(&mut xml, &loc, lastmod.as_deref(), "monthly", "0.6");
                }
                xml.push_str("</urlset>\n");
                xml
            }),
        )
    }

    /// Generates `/blog/rss.xml` (all posts, capped at `MAX_RSS_ITEMS`).
    pub fn main_rss_xml(&self, home_url: &str, blog: &BlogStore) -> String {
        let base = home_url.trim_end_matches('/');
        self.get_or_build(&format!("rss-main:{base}"), || {
            let posts = blog.post_list(None);
            build_rss_feed(
                "OneUptime Blog",
                "Latest posts on Observability, Monitoring, Reliability and more from OneUptime.",
                &format!("{base}/blog/rss.xml"),
                &format!("{base}/blog"),
                base,
                &posts,
            )
        })
    }

    /// Generates `/blog/tag/:slug/rss.xml`.
    pub fn tag_rss_xml(&self, home_url: &str, blog: &BlogStore, tag: &BlogTagSummary) -> String {
        let base = home_url.trim_end_matches('/');
        self.get_or_build(&format!("rss-tag:{base}:{}", tag.slug), || {
            let posts = blog.post_list(Some(&tag.slug));
            build_rss_feed(
                &format!("OneUptime Blog - {}", tag.name),
                &format!("Latest posts on {} from the OneUptime Blog.", tag.name),
                &format!("{base}{}", blog_tag_feed_path(&tag.slug)),
                &format!("{base}{}", blog_tag_page_path(&tag.slug)),
                base,
                &posts,
            )
        })
    }
}

fn urlset_header() -> String {
    String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    )
}

fn append_url_entry(
    xml: &mut String,
    loc: &str,
    lastmod: Option<&str>,
    changefreq: &str,
    priority: &str,
) {
    xml.push_str("  <url>\n");
    xml.push_str(&format!("    <loc>{}</loc>\n", escape_xml(loc)));
    if let Some(lm) = lastmod {
        xml.push_str(&format!("    <lastmod>{}</lastmod>\n", escape_xml(lm)));
    }
    xml.push_str(&format!("    <changefreq>{changefreq}</changefreq>\n"));
    xml.push_str(&format!("    <priority>{priority}</priority>\n"));
    xml.push_str("  </url>\n");
}

fn full_post_url(base: &str, blog_url: &str) -> String {
    if blog_url.starts_with("http") {
        blog_url.to_string()
    } else if blog_url.starts_with('/') {
        format!("{base}{blog_url}")
    } else {
        format!("{base}/{blog_url}")
    }
}

fn post_lastmod_iso(blog: &BlogStore, post: &BlogPostHeader) -> Option<String> {
    let date_str = blog
        .updated_date_for(&post.file_name, &post.post_date)
        .unwrap_or_else(|| post.post_date.clone());
    let d = NaiveDate::parse_from_str(&date_str, "%Y-%m-%d").ok()?;
    Some(format!("{}T00:00:00.000Z", d.format("%Y-%m-%d")))
}

fn build_rss_feed(
    title: &str,
    description: &str,
    feed_url: &str,
    site_url: &str,
    base_url: &str,
    posts: &[BlogPostHeader],
) -> String {
    let last_build = Utc::now().to_rfc2822();
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <rss version=\"2.0\" xmlns:atom=\"http://www.w3.org/2005/Atom\" xmlns:content=\"http://purl.org/rss/1.0/modules/content/\">\n\
         <channel>\n\
           <title>{}</title>\n\
           <description>{}</description>\n\
           <link>{}</link>\n\
           <language>en-us</language>\n\
           <lastBuildDate>{}</lastBuildDate>\n\
           <generator>OneUptime Blog</generator>\n\
           <atom:link href=\"{}\" rel=\"self\" type=\"application/rss+xml\"/>\n\
           <image>\n\
             <url>{}/img/OneUptimePNG/1.png</url>\n\
             <title>{}</title>\n\
             <link>{}</link>\n\
           </image>\n",
        escape_xml(title),
        escape_xml(description),
        escape_xml(site_url),
        escape_xml(&last_build),
        escape_xml(feed_url),
        escape_xml(base_url),
        escape_xml(title),
        escape_xml(site_url),
    );

    for post in posts.iter().take(MAX_RSS_ITEMS) {
        let post_url = full_post_url(base_url, &post.blog_url);
        let pub_date = NaiveDate::parse_from_str(&post.post_date, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|ndt| ndt.and_utc().to_rfc2822())
            .unwrap_or_else(|| last_build.clone());

        xml.push_str("  <item>\n");
        xml.push_str(&format!("    <title>{}</title>\n", escape_xml(&post.title)));
        xml.push_str(&format!(
            "    <description>{}</description>\n",
            escape_xml(&post.description)
        ));
        xml.push_str(&format!("    <link>{}</link>\n", escape_xml(&post_url)));
        xml.push_str(&format!(
            "    <guid isPermaLink=\"true\">{}</guid>\n",
            escape_xml(&post_url)
        ));
        xml.push_str(&format!(
            "    <pubDate>{}</pubDate>\n",
            escape_xml(&pub_date)
        ));
        if !post.author_git_hub_username.is_empty() {
            xml.push_str(&format!(
                "    <author>{}</author>\n",
                escape_xml(&post.author_git_hub_username)
            ));
        }
        for tag in &post.tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() {
                xml.push_str(&format!(
                    "    <category>{}</category>\n",
                    escape_xml(trimmed)
                ));
            }
        }
        xml.push_str("  </item>\n");
    }

    xml.push_str("</channel>\n</rss>\n");
    xml
}

/// Escapes XML special characters.
pub fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sitemaps_and_rss_feeds_generate_valid_xml_and_cache(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let blogs_json = serde_json::to_string(&serde_json::json!([
            {
                "post": "2026-10-01-hello-otel",
                "title": "Hello & <OTel>",
                "description": "Tracing \"fast\" 'logs'",
                "tags": ["Rust", "CI/CD", "   "],
                "authorGitHubUsername": "alice"
            },
            {
                "post": "undated-post",
                "title": "Undated Post",
                "description": "No author or valid date",
                "tags": [],
                "authorGitHubUsername": ""
            }
        ]))?;
        std::fs::write(dir.path().join("Blogs.json"), blogs_json)?;
        let blog = BlogStore::new(
            dir.path().to_path_buf(),
            None,
            "https://oneuptime.com".into(),
        );
        let cache = FeedCache::new();

        let index = cache.sitemap_index_xml("https://oneuptime.com", &blog);
        assert!(index.contains("<sitemapindex"));
        assert!(index.contains("https://oneuptime.com/sitemap-pages.xml"));
        assert!(index.contains("https://oneuptime.com/sitemap-compare.xml"));
        assert!(index.contains("https://oneuptime.com/sitemap-integrations.xml"));
        assert!(index.contains("https://oneuptime.com/sitemap-blog-1.xml"));
        assert!(index.contains("https://oneuptime.com/sitemap-docs.xml"));
        assert!(index.contains("https://oneuptime.com/sitemap-reference.xml"));
        // Cache hit returns identical XML
        assert_eq!(
            cache.sitemap_index_xml("https://oneuptime.com", &blog),
            index
        );

        // full_post_url branches: absolute URL, leading-slash, relative path
        assert_eq!(
            full_post_url("https://oneuptime.com", "https://oneuptime.com/blog/p"),
            "https://oneuptime.com/blog/p"
        );
        assert_eq!(
            full_post_url("https://oneuptime.com", "blog/p"),
            "https://oneuptime.com/blog/p"
        );

        let pages = cache.pages_sitemap_xml("https://oneuptime.com");
        assert!(pages.contains("<loc>https://oneuptime.com</loc>"));
        assert!(pages.contains("<loc>https://oneuptime.com/pricing</loc>"));
        assert!(!pages.contains("<lastmod>"));

        let compare = cache.compare_sitemap_xml("https://oneuptime.com");
        assert!(compare.contains("https://oneuptime.com/compare/datadog"));

        let integrations = cache.integrations_sitemap_xml("https://oneuptime.com");
        assert!(integrations.contains("https://oneuptime.com/integrations/opentelemetry/express"));

        assert_eq!(FeedCache::blog_sitemap_page_count(&blog), 1);
        assert!(cache
            .blog_sitemap_xml("https://oneuptime.com", &blog, 0)
            .is_none());
        assert!(cache
            .blog_sitemap_xml("https://oneuptime.com", &blog, 2)
            .is_none());
        let blog_sm = cache
            .blog_sitemap_xml("https://oneuptime.com", &blog, 1)
            .ok_or("expected blog sitemap 1")?;
        assert!(blog_sm.contains("2026-10-01-hello-otel"));
        assert!(blog_sm.contains("<lastmod>2026-10-01T00:00:00.000Z</lastmod>"));

        let rss = cache.main_rss_xml("https://oneuptime.com", &blog);
        assert!(rss.contains("<rss version=\"2.0\""));
        assert!(rss.contains("Hello &amp; &lt;OTel&gt;"));
        assert!(rss.contains("<author>alice</author>"));
        assert!(rss.contains("<category>Rust</category>"));

        let tag_rss = cache.tag_rss_xml(
            "https://oneuptime.com",
            &blog,
            &BlogTagSummary {
                slug: "ci-cd".into(),
                name: "CI/CD".into(),
            },
        );
        assert!(tag_rss.contains("OneUptime Blog - CI/CD"));
        assert!(tag_rss.contains("https://oneuptime.com/blog/tag/ci-cd/rss.xml"));
        Ok(())
    }

    fn blog_with_posts(
        dir: &std::path::Path,
        posts: &[&str],
    ) -> Result<BlogStore, Box<dyn std::error::Error>> {
        let meta: Vec<serde_json::Value> = posts
            .iter()
            .map(|post| serde_json::json!({ "post": post, "title": post, "tags": [] }))
            .collect();
        std::fs::write(dir.join("Blogs.json"), serde_json::to_string(&meta)?)?;
        Ok(BlogStore::new(
            dir.to_path_buf(),
            None,
            "https://oneuptime.com".into(),
        ))
    }

    /// The text between the first `open` and the `close` after it.
    fn between<'a>(text: &'a str, open: &str, close: &str) -> Result<&'a str, String> {
        let start = text.find(open).ok_or(format!("no {open}"))? + open.len();
        let len = text[start..].find(close).ok_or(format!("no {close}"))?;
        Ok(&text[start..start + len])
    }

    #[test]
    fn posts_dated_on_impossible_days_get_no_lastmod_and_the_build_date_in_rss(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let blog = blog_with_posts(dir.path(), &["2026-13-45-odd"])?;
        let cache = FeedCache::new();

        let index = cache.sitemap_index_xml("https://oneuptime.com", &blog);
        let blog_entry = between(
            &index,
            "<sitemap>\n    <loc>https://oneuptime.com/sitemap-blog-1.xml",
            "</sitemap>",
        )?;
        assert_eq!(blog_entry, "</loc>\n  ");

        let rss = cache.main_rss_xml("https://oneuptime.com", &blog);
        let built = between(&rss, "<lastBuildDate>", "</lastBuildDate>")?;
        assert_eq!(between(&rss, "<pubDate>", "</pubDate>")?, built);
        Ok(())
    }

    #[test]
    fn feeds_are_rebuilt_once_older_than_the_cache_ttl() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let blog = blog_with_posts(dir.path(), &["2026-10-01-first"])?;
        let kept = FeedCache::default();
        let expiring = FeedCache::with_ttl(Duration::ZERO);
        assert!(kept
            .main_rss_xml("https://oneuptime.com", &blog)
            .contains("2026-10-01-first"));
        assert!(expiring
            .main_rss_xml("https://oneuptime.com", &blog)
            .contains("2026-10-01-first"));

        let blog = blog_with_posts(dir.path(), &["2026-10-01-first", "2026-10-02-second"])?;

        assert!(!kept
            .main_rss_xml("https://oneuptime.com", &blog)
            .contains("2026-10-02-second"));
        assert!(expiring
            .main_rss_xml("https://oneuptime.com", &blog)
            .contains("2026-10-02-second"));
        Ok(())
    }
}
