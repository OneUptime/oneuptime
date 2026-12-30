//! Embedded marketing catalogs, SEO configuration, product comparisons (29),
//! OpenTelemetry guides (43 + verification digest checks), air-gapped topics (12),
//! pricing, claims, reviews, OSS friends, books catalog, and AI discovery outputs.

use crate::blog::{blog_tag_slug, BlogPostHeader};
use flate2::read::GzDecoder;
use ou_runtime::printing;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::BufReader;
use std::sync::OnceLock;

/// Deterministic gzipped JSON catalog bundle served by `ou-home`.
const HOME_CATALOG_GZ: &[u8] = include_bytes!("../data/home-catalog.json.gz");

/// Parsed marketing catalog bundle embedded in `ou-home`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeCatalog {
    /// Bundle format version.
    pub version: u32,
    /// Canonical production base URL used at extraction time (`https://oneuptime.com`).
    pub home_url: String,
    /// Map of route path -> `PageSEOData`.
    pub page_seo: BTreeMap<String, Value>,
    /// Optional custom page titles for `/compare/:slug`.
    pub compare_page_titles: BTreeMap<String, String>,
    /// All 29 product comparison slugs.
    pub compare_slugs: Vec<String>,
    /// Grouped comparison index for `/compare`.
    pub compare_groups: Value,
    /// Full `Product` comparison objects keyed by slug (stored as compact raw JSON to keep idle RSS low).
    pub compare_products: BTreeMap<String, Box<RawValue>>,
    /// Full template locals for `/compare/:slug` (`product`, `experience`, etc.), stored as compact raw JSON.
    pub compare_page_locals: BTreeMap<String, Box<RawValue>>,
    /// Pre-rendered Markdown comparison pages keyed by slug.
    pub compare_markdown: BTreeMap<String, String>,
    /// Machine-readable `/data/compare.json`.
    pub compare_index_json: Value,
    /// Machine-readable `/data/products.json`.
    pub products_json: Value,
    /// Pricing data, plans, watched tables, cloud marketplaces, and Markdown.
    pub pricing: PricingCatalog,
    /// Governed claims matrix data (`/trust` and `/data/claims.json`).
    pub claims: ClaimsCatalog,
    /// Customer reviews (`/`, `/enterprise/demo`, `/enterprise/overview`, `/data/reviews.json`).
    pub reviews: ReviewsCatalog,
    /// Open-source friends (`/oss-friends`).
    pub oss_friends: OssFriendsCatalog,
    /// Self-hosted page content (`/enterprise/self-hosted`).
    pub self_hosted: Value,
    /// Air-gapped hub, product links, and 12 topic pages.
    pub air_gapped: AirGappedCatalog,
    /// Databases page content (`/product/databases`).
    pub databases: Value,
    /// Queues page content (`/product/queues`).
    pub queues: Value,
    /// Cloud recommended monitors (`/product/cloud`).
    pub cloud_recommended_monitors: Value,
    /// App platforms page content (`/product/app-platforms`).
    pub app_platforms: Value,
    /// CLI tool page content (`/tool/cli`).
    pub cli: Value,
    /// MCP server tool page content & Markdown (`/tool/mcp-server`).
    pub mcp_server: ContentAndMarkdown,
    /// Resellers page content & Markdown (`/resellers`).
    pub resellers: ContentAndMarkdown,
    /// Books catalog (`/books` and `/books/:slug/content.json`).
    pub books: BooksCatalog,
    /// OpenTelemetry framework guides (43), index, Markdown, featured cards, and verifications.
    pub integrations: IntegrationsCatalog,
    /// AI discovery outputs (`/llms.txt`, `/llms-full.txt`, `/.well-known/mcp.json`, `/*.md`).
    pub ai_discovery: AiDiscoveryCatalog,
}

/// Pricing catalog bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingCatalog {
    pub plans: Value,
    pub raw: Value,
    pub watched_table_pricing: Value,
    pub cloud_marketplaces: Value,
    pub markdown: String,
}

/// Governed claims catalog bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimsCatalog {
    pub statuses: Value,
    pub categories: Value,
    pub claims: Value,
    pub matrix: Value,
    pub under_review_count: usize,
}

/// Customer reviews bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewsCatalog {
    pub all: Value,
    pub list1: Value,
    pub list2: Value,
    pub list3: Value,
}

/// OSS friends bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OssFriendsCatalog {
    pub friends: Vec<Value>,
    pub categories: Vec<String>,
}

/// Air-gapped hub + 12 topic pages bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AirGappedCatalog {
    pub hub: Value,
    pub hub_markdown: String,
    pub product_links: Value,
    pub topics: BTreeMap<String, Box<RawValue>>,
    pub topic_markdown: BTreeMap<String, String>,
}

/// Generic content + pre-rendered Markdown bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentAndMarkdown {
    pub content: Value,
    pub markdown: String,
}

/// Books catalog entry matching `packages/Home/Utils/Books/BookCatalog.ts`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookDefinition {
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub author: String,
    pub publisher: String,
    pub language: String,
    pub cover_path: String,
    pub site_url: String,
    pub epub_url: String,
    pub pdf_url: String,
    pub license: BookLicense,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Book license descriptor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BookLicense {
    pub name: String,
    pub url: String,
}

/// Books catalog wrapper.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BooksCatalog {
    pub catalog: Vec<BookDefinition>,
}

/// OpenTelemetry framework guides bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationsCatalog {
    pub guide_slugs: Vec<String>,
    pub guides: BTreeMap<String, Box<RawValue>>,
    pub guide_pages: BTreeMap<String, Box<RawValue>>,
    pub guide_markdown: BTreeMap<String, String>,
    pub index: Value,
    pub index_markdown: String,
    pub featured_cards: Value,
    pub verifications: Box<RawValue>,
}

/// AI discovery outputs bundle.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiDiscoveryCatalog {
    pub llms_txt: String,
    pub llms_full_txt: String,
    pub mcp_manifest: Value,
    pub page_markdown: BTreeMap<String, String>,
}

/// A topic `/llms.txt` lists blog posts under, and the tags its posts carry
/// (`BlogTopic` in `Utils/AIDiscovery.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlogTopic {
    pub name: &'static str,
    pub tags: &'static [&'static str],
}

/// The topics `/llms.txt` and `/llms-full.txt` list blog posts under, in their order
/// (`BLOG_TOPICS`).
pub const BLOG_TOPICS: &[BlogTopic] = &[
    BlogTopic {
        name: "Using OneUptime",
        tags: &["OneUptime"],
    },
    BlogTopic {
        name: "Monitoring",
        tags: &[
            "Monitoring",
            "Uptime Monitoring",
            "Synthetic Monitoring",
            "Website Monitoring",
            "API Monitoring",
            "Cloud Monitoring",
            "Network Monitoring",
            "Performance Monitoring",
        ],
    },
    BlogTopic {
        name: "Incident management and on-call",
        tags: &[
            "Incident Management",
            "Incident Response",
            "On-Call",
            "Alerting",
            "Runbook",
            "Postmortem",
        ],
    },
    BlogTopic {
        name: "Status pages",
        tags: &["Status Page"],
    },
    BlogTopic {
        name: "OpenTelemetry",
        tags: &["OpenTelemetry", "OpenTelemetry Collector"],
    },
    BlogTopic {
        name: "Logs, metrics and traces",
        tags: &[
            "Observability",
            "Logging",
            "Log Management",
            "Metric",
            "Metrics",
            "Tracing",
            "Distributed Tracing",
            "APM",
        ],
    },
    BlogTopic {
        name: "SRE and reliability",
        tags: &[
            "SRE",
            "Site Reliability Engineering",
            "Reliability",
            "SLO",
            "Error Budget",
            "Chaos Engineering",
        ],
    },
];

/// The most posts listed under one topic (`BLOG_POSTS_PER_TOPIC`).
pub const BLOG_POSTS_PER_TOPIC: usize = 5;

/// A topic and the posts listed under it, newest first (`BlogTopicPosts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlogTopicPosts {
    pub name: &'static str,
    pub posts: Vec<BlogPostHeader>,
}

/// The newest posts on each of [`BLOG_TOPICS`], from posts listed newest first
/// (`getBlogPostsByTopic`): each topic gets its newest posts that an earlier topic does not
/// list, so a post on several topics is listed once. A topic with no posts is left out.
/// Tags match as tag pages do, by slug, so "On-Call" and "on call" are one tag. One pass
/// over the posts, which stops once every topic is full.
pub fn blog_posts_by_topic(posts: &[BlogPostHeader]) -> Vec<BlogTopicPosts> {
    let mut topics: Vec<BlogTopicPosts> = BLOG_TOPICS
        .iter()
        .map(|topic| BlogTopicPosts {
            name: topic.name,
            posts: Vec::new(),
        })
        .collect();
    // The topic a tag slug files a post under: the first topic to name it.
    let mut topic_of_slug: HashMap<String, usize> = HashMap::new();
    for (order, topic) in BLOG_TOPICS.iter().enumerate() {
        for tag in topic.tags {
            topic_of_slug.entry(blog_tag_slug(tag)).or_insert(order);
        }
    }
    // Each tag as written, slugged once: the posts carry about 21,000.
    let mut topic_of_tag: HashMap<&str, Option<usize>> = HashMap::new();
    let mut open_topics = topics.len();
    for post in posts {
        if open_topics == 0 {
            break;
        }
        // The first of the post's topics that still has room.
        let mut first: Option<usize> = None;
        for tag in &post.tags {
            let topic = *topic_of_tag
                .entry(tag.as_str())
                .or_insert_with(|| topic_of_slug.get(&blog_tag_slug(tag)).copied());
            if let Some(order) = topic.filter(|&order| {
                topics[order].posts.len() < BLOG_POSTS_PER_TOPIC
                    && first.is_none_or(|first| order < first)
            }) {
                first = Some(order);
            }
        }
        if let Some(order) = first {
            topics[order].posts.push(post.clone());
            if topics[order].posts.len() == BLOG_POSTS_PER_TOPIC {
                open_topics -= 1;
            }
        }
    }
    topics.retain(|topic| !topic.posts.is_empty());
    topics
}

/// The blog's sections of `/llms.txt` and `/llms-full.txt` (`blogSections`): a section per
/// topic, with each post's page, the address to cite, and its Markdown copy beside it.
/// Nothing while no post is on any topic, as when the blog's checkout is missing.
fn blog_sections(base_url: &str, topics: &[BlogTopicPosts]) -> Vec<String> {
    if topics.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        "## Blog".to_string(),
        String::new(),
        format!("- [All posts]({base_url}/blog): every post, newest first"),
    ];
    for topic in topics {
        lines.push(String::new());
        lines.push(format!("## Blog: {}", topic.name));
        lines.push(String::new());
        for post in &topic.posts {
            let post_url = format!("{base_url}/blog/post/{}", post.file_name);
            lines.push(format!(
                "- [{}]({post_url}/view): {} ([Markdown]({post_url}/markdown))",
                post.title, post.description
            ));
        }
    }
    lines
}

/// The site's address as AIDiscovery.ts writes it into links (`normalizeBaseUrl`): without
/// its trailing slash, and oneuptime.com's when it has none.
fn normalize_base_url(home_url: &str) -> &str {
    let home_url = if home_url.is_empty() {
        "https://oneuptime.com"
    } else {
        home_url
    };
    home_url.strip_suffix('/').unwrap_or(home_url)
}

/// `text` with the blog's sections put in at byte `at`, after a blank line, as Node's
/// generators push them: nothing changes while no post is on a topic.
fn with_blog_sections(
    mut text: String,
    at: usize,
    home_url: &str,
    topics: &[BlogTopicPosts],
) -> String {
    let blog = blog_sections(normalize_base_url(home_url), topics);
    if !blog.is_empty() {
        text.insert_str(at, &format!("\n\n{}", blog.join("\n")));
    }
    text
}

/// Where `generateLlmsTxt` puts the blog: after "## Docs & Support", before this section.
const LLMS_TXT_OPTIONAL_SECTION: &str = "\n\n## Optional\n";

/// Verification report for OpenTelemetry framework guides (`#13772`).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtelVerificationReport {
    pub total_guides: usize,
    pub verified_guides: usize,
    pub missing_verifications: Vec<String>,
}

static CATALOG_INSTANCE: OnceLock<HomeCatalog> = OnceLock::new();

/// Parses a compact embedded `RawValue` into a `serde_json::Value` on demand.
pub fn parse_raw_json(raw: &RawValue) -> Value {
    serde_json::from_str(raw.get()).unwrap_or(Value::Null)
}

/// Decodes a gzipped `HomeCatalog` payload from bytes via streaming reader (no 8 MB intermediate string).
pub fn decode_catalog_gz(bytes: &[u8]) -> Result<HomeCatalog, String> {
    let reader = BufReader::new(GzDecoder::new(bytes));
    serde_json::from_reader(reader).map_err(|e| format!("failed to decode home catalog: {e}"))
}

/// Returns the lazily-decoded singleton `HomeCatalog`.
pub fn home_catalog() -> &'static HomeCatalog {
    CATALOG_INSTANCE.get_or_init(|| decode_embedded_catalog(HOME_CATALOG_GZ))
}

/// Decodes the catalog bundled into the binary, or ends the process with status 1: a build
/// whose bundle does not decode cannot serve a single page.
fn decode_embedded_catalog(bytes: &[u8]) -> HomeCatalog {
    decode_catalog_gz(bytes).unwrap_or_else(|err| {
        tracing::error!("corrupt embedded home-catalog.json.gz: {err}");
        printing::exit(1)
    })
}

/// Replaces the canonical extraction origin (`https://oneuptime.com`) with `home_url`
/// when serving a non-default origin.
pub fn rewrite_origin(text: &str, canonical_origin: &str, target_home_url: &str) -> String {
    let target = target_home_url.trim_end_matches('/');
    let canonical = canonical_origin.trim_end_matches('/');
    if target == canonical {
        return text.to_string();
    }
    text.replace(canonical, target)
}

/// Recursively rewrites string URLs inside a JSON value when `target_home_url != canonical_origin`.
pub fn rewrite_json_origin(value: &Value, canonical_origin: &str, target_home_url: &str) -> Value {
    let target = target_home_url.trim_end_matches('/');
    let canonical = canonical_origin.trim_end_matches('/');
    if target == canonical {
        return value.clone();
    }
    match value {
        Value::String(s) => Value::String(s.replace(canonical, target)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| rewrite_json_origin(v, canonical, target))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), rewrite_json_origin(v, canonical, target));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn title_case_slug(slug: &str) -> String {
    slug.split('-')
        .filter_map(|word| {
            // Empty words (`a--b`) have no first letter and are left out.
            let mut chars = word.chars();
            let first = chars.next()?;
            Some(format!("{}{}", first.to_uppercase(), chars.as_str()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl HomeCatalog {
    /// Returns SEO metadata + `fullCanonicalUrl` for `path`, matching `packages/Home/Utils/PageSEO.ts`.
    pub fn seo_for_path(&self, raw_path: &str, home_url: &str) -> Value {
        let base_url = home_url.trim_end_matches('/');
        let path = if raw_path.len() > 1 && raw_path.ends_with('/') {
            raw_path.trim_end_matches('/')
        } else {
            raw_path
        };

        let mut seo = if let Some(found) = self.page_seo.get(path) {
            found.clone()
        } else if let Some(slug) = path.strip_prefix("/compare/") {
            let product_name = self
                .compare_products
                .get(slug)
                .map(|raw| parse_raw_json(raw))
                .and_then(|p| {
                    p.get("productName")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| title_case_slug(slug));
            let title = self
                .compare_page_titles
                .get(slug)
                .cloned()
                .unwrap_or_else(|| format!("{product_name} Alternative | OneUptime"));
            json!({
                "title": title,
                "description": format!("{product_name} vs OneUptime: compare architecture, AI root cause, OpenTelemetry observability, on-call, and status pages."),
                "canonicalPath": path,
                "twitterCard": "summary_large_image",
                "pageType": "compare",
                "breadcrumbs": [
                    { "name": "Home", "url": "/" },
                    { "name": "Compare", "url": "/compare" },
                    { "name": format!("vs {product_name}"), "url": path },
                ]
            })
        } else if let Some(section) = path.strip_prefix("/legal/") {
            let section_name = title_case_slug(section);
            json!({
                "title": format!("{section_name} | Legal | OneUptime"),
                "description": format!("OneUptime {} legal information and compliance documentation.", section_name.to_lowercase()),
                "canonicalPath": path,
                "twitterCard": "summary",
                "pageType": "legal",
                "breadcrumbs": [
                    { "name": "Home", "url": "/" },
                    { "name": section_name, "url": path },
                ]
            })
        } else {
            json!({
                "title": "OneUptime | Complete Observability Platform",
                "description": "OneUptime monitors websites, APIs, and servers and alerts your team if something goes wrong. It also keeps your customers updated about any downtime.",
                "canonicalPath": path,
                "twitterCard": "summary_large_image",
                "pageType": "other",
                "ogType": "website",
            })
        };

        if let Some(obj) = seo.as_object_mut() {
            let canonical_path = obj
                .get("canonicalPath")
                .and_then(Value::as_str)
                .unwrap_or(path)
                .to_string();
            obj.insert(
                "fullCanonicalUrl".to_string(),
                Value::String(format!("{base_url}{canonical_path}")),
            );
        }
        seo
    }

    /// Looks up a book definition by slug.
    pub fn book_by_slug(&self, slug: &str) -> Option<&BookDefinition> {
        self.books.catalog.iter().find(|b| b.slug == slug)
    }

    /// Returns the primary featured book (`back-to-metal`).
    pub fn primary_book(&self) -> Option<&BookDefinition> {
        self.book_by_slug("back-to-metal")
            .or_else(|| self.books.catalog.first())
    }

    /// Generates `/.well-known/mcp.json`, honouring `is_oauth_enabled` (`!DISABLE_MCP_OAUTH`).
    pub fn mcp_manifest(&self, home_url: &str, is_oauth_enabled: bool) -> Value {
        let mut manifest =
            rewrite_json_origin(&self.ai_discovery.mcp_manifest, &self.home_url, home_url);
        if !is_oauth_enabled {
            let base_url = home_url.trim_end_matches('/');
            if let Some(obj) = manifest.as_object_mut() {
                if let Some(auth) = obj.get_mut("authentication").and_then(Value::as_object_mut) {
                    auth.remove("oauth2");
                    auth.insert("type".to_string(), Value::String("apiKey".to_string()));
                    auth.insert("methods".to_string(), json!(["apiKey"]));
                    let api_key_instructions = auth
                        .get("instructions")
                        .and_then(Value::as_str)
                        .and_then(|text| text.split_once("use an API key instead: ").map(|(_, rest)| rest.to_string()))
                        .unwrap_or_else(|| {
                            format!(
                                "Create an API key in your OneUptime project settings. Public status page tools and help tools work without authentication. On OneUptime Cloud, connecting an MCP client or using an API key needs the Growth plan or higher. See {base_url}/docs/ai/mcp-server"
                            )
                        });
                    auth.insert(
                        "instructions".to_string(),
                        Value::String(api_key_instructions),
                    );
                }
            }
        }
        manifest
    }

    /// `/llms.txt` (`generateLlmsTxt`): the blog's posts by topic go between "## Docs &
    /// Support" and "## Optional".
    pub fn llms_txt(&self, home_url: &str, blog_topics: &[BlogTopicPosts]) -> String {
        let text = rewrite_origin(&self.ai_discovery.llms_txt, &self.home_url, home_url);
        let at = text.find(LLMS_TXT_OPTIONAL_SECTION).unwrap_or(text.len());
        with_blog_sections(text, at, home_url, blog_topics)
    }

    /// `/llms-full.txt` (`generateLlmsFullTxt`): the blog's posts by topic end it, before its
    /// last line break.
    pub fn llms_full_txt(&self, home_url: &str, blog_topics: &[BlogTopicPosts]) -> String {
        let text = rewrite_origin(&self.ai_discovery.llms_full_txt, &self.home_url, home_url);
        let at = text.strip_suffix('\n').unwrap_or(&text).len();
        with_blog_sections(text, at, home_url, blog_topics)
    }

    /// Returns a Markdown mirror for any supported `/*.md` route path (`page_path` without `.md`).
    pub fn markdown_for_page(
        &self,
        page_path: &str,
        home_url: &str,
        reseller_inbox: &str,
    ) -> Option<String> {
        let raw = if page_path == "/pricing" {
            Some(self.pricing.markdown.clone())
        } else if page_path == "/tool/mcp-server" {
            Some(self.mcp_server.markdown.clone())
        } else if page_path == "/resellers" {
            Some(
                self.resellers
                    .markdown
                    .replace("sales@oneuptime.com", reseller_inbox),
            )
        } else if page_path == "/enterprise/air-gapped" {
            Some(self.air_gapped.hub_markdown.clone())
        } else if let Some(topic) = page_path.strip_prefix("/enterprise/air-gapped/") {
            self.air_gapped.topic_markdown.get(topic).cloned()
        } else if page_path == "/integrations" {
            Some(self.integrations.index_markdown.clone())
        } else if let Some(slug) = page_path.strip_prefix("/integrations/opentelemetry/") {
            self.integrations.guide_markdown.get(slug).cloned()
        } else if let Some(slug) = page_path.strip_prefix("/compare/") {
            self.compare_markdown.get(slug).cloned()
        } else {
            self.ai_discovery.page_markdown.get(page_path).cloned()
        }?;

        Some(rewrite_origin(&raw, &self.home_url, home_url))
    }

    /// Returns resellers page content with the configured `inquiry_inbox` substituted.
    pub fn resellers_content_with_inbox(&self, inquiry_inbox: &str) -> Value {
        let mut content = self.resellers.content.clone();
        if let Some(form) = content.get_mut("form").and_then(Value::as_object_mut) {
            form.insert(
                "fallbackEmail".to_string(),
                Value::String(inquiry_inbox.to_string()),
            );
        }
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl HomeCatalog {
        /// Verifies that every published OpenTelemetry guide has a verification record in
        /// `Verifications.json` (`#13772`).
        fn verify_opentelemetry_guides(&self) -> OtelVerificationReport {
            let parsed = parse_raw_json(&self.integrations.verifications);
            let records = parsed
                .get("guides")
                .and_then(Value::as_object)
                .or_else(|| parsed.as_object());

            let mut verified = 0usize;
            let mut missing = Vec::new();
            for slug in &self.integrations.guide_slugs {
                let is_present = records.is_some_and(|map| map.contains_key(slug));
                if is_present {
                    verified += 1;
                } else {
                    missing.push(slug.clone());
                }
            }
            OtelVerificationReport {
                total_guides: self.integrations.guide_slugs.len(),
                verified_guides: verified,
                missing_verifications: missing,
            }
        }
    }

    /// A post as `BlogPostUtil.getBlogPostList` lists it, with what llms.txt reads of it.
    fn post(file_name: &str, title: &str, description: &str, tags: &[&str]) -> BlogPostHeader {
        BlogPostHeader {
            title: title.into(),
            description: description.into(),
            formatted_post_date: String::new(),
            file_name: file_name.into(),
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            post_date: String::new(),
            blog_url: format!("/blog/post/{file_name}/view"),
            author_git_hub_username: String::new(),
            contributors: Vec::new(),
        }
    }

    /// Posts newest first: one on two topics, one tagged as another topic's tag is slugged,
    /// six on "Using OneUptime" (one more than it lists) and one on no topic.
    fn topic_posts() -> Vec<BlogPostHeader> {
        vec![
            post(
                "2026-12-12-kubernetes-storage",
                "Kubernetes storage",
                "Volumes.",
                &["Kubernetes"],
            ),
            post(
                "2026-12-11-tracing-with-oneuptime",
                "Tracing with OneUptime",
                "Spans, end to end.",
                &["OpenTelemetry", "OneUptime"],
            ),
            post(
                "2026-12-10-who-is-on-call",
                "Who is on call",
                "Rotations.",
                &["on call", "Monitoring"],
            ),
            post(
                "2026-12-09-error-budgets",
                "Error budgets",
                "Spend them.",
                &["SLO"],
            ),
            post("2026-12-08-one", "OneUptime one", "One.", &["oneuptime"]),
            post("2026-12-07-two", "OneUptime two", "Two.", &["OneUptime"]),
            post(
                "2026-12-06-three",
                "OneUptime three",
                "Three.",
                &["OneUptime"],
            ),
            post("2026-12-05-four", "OneUptime four", "Four.", &["OneUptime"]),
            post("2026-12-04-five", "OneUptime five", "Five.", &["OneUptime"]),
            post(
                "2026-12-03-status",
                "A status page",
                "Say it is down.",
                &["OneUptime", "Status Page"],
            ),
            post(
                "2026-12-02-respond",
                "Respond",
                "Then write it up.",
                &["Incident Response"],
            ),
            post(
                "2026-12-01-traces",
                "Traces: [what] & why",
                "Spans <and> logs.",
                &["Tracing"],
            ),
        ]
    }

    /// What Node's `generateLlmsTxt("https://oneuptime.com", topic_posts())` writes between
    /// its "## Docs & Support" section and "## Optional", and `generateLlmsFullTxt` at its end.
    const NODE_BLOG_SECTIONS: &str = "## Blog

- [All posts](https://oneuptime.com/blog): every post, newest first

## Blog: Using OneUptime

- [Tracing with OneUptime](https://oneuptime.com/blog/post/2026-12-11-tracing-with-oneuptime/view): Spans, end to end. ([Markdown](https://oneuptime.com/blog/post/2026-12-11-tracing-with-oneuptime/markdown))
- [OneUptime one](https://oneuptime.com/blog/post/2026-12-08-one/view): One. ([Markdown](https://oneuptime.com/blog/post/2026-12-08-one/markdown))
- [OneUptime two](https://oneuptime.com/blog/post/2026-12-07-two/view): Two. ([Markdown](https://oneuptime.com/blog/post/2026-12-07-two/markdown))
- [OneUptime three](https://oneuptime.com/blog/post/2026-12-06-three/view): Three. ([Markdown](https://oneuptime.com/blog/post/2026-12-06-three/markdown))
- [OneUptime four](https://oneuptime.com/blog/post/2026-12-05-four/view): Four. ([Markdown](https://oneuptime.com/blog/post/2026-12-05-four/markdown))

## Blog: Monitoring

- [Who is on call](https://oneuptime.com/blog/post/2026-12-10-who-is-on-call/view): Rotations. ([Markdown](https://oneuptime.com/blog/post/2026-12-10-who-is-on-call/markdown))

## Blog: Incident management and on-call

- [Respond](https://oneuptime.com/blog/post/2026-12-02-respond/view): Then write it up. ([Markdown](https://oneuptime.com/blog/post/2026-12-02-respond/markdown))

## Blog: Status pages

- [A status page](https://oneuptime.com/blog/post/2026-12-03-status/view): Say it is down. ([Markdown](https://oneuptime.com/blog/post/2026-12-03-status/markdown))

## Blog: Logs, metrics and traces

- [Traces: [what] & why](https://oneuptime.com/blog/post/2026-12-01-traces/view): Spans <and> logs. ([Markdown](https://oneuptime.com/blog/post/2026-12-01-traces/markdown))

## Blog: SRE and reliability

- [Error budgets](https://oneuptime.com/blog/post/2026-12-09-error-budgets/view): Spend them. ([Markdown](https://oneuptime.com/blog/post/2026-12-09-error-budgets/markdown))";

    #[test]
    fn llms_txt_lists_the_blog_by_topic_where_node_does() -> Result<(), String> {
        let cat = home_catalog();
        let topics = blog_posts_by_topic(&topic_posts());

        // The catalog holds each file as Node writes it with no post on a topic.
        let llms = &cat.ai_discovery.llms_txt;
        assert_eq!(cat.llms_txt("https://oneuptime.com", &[]), *llms);
        assert_eq!(
            cat.llms_txt("https://oneuptime.com", &topics),
            llms.replacen(
                "\n\n## Optional\n",
                &format!("\n\n{NODE_BLOG_SECTIONS}\n\n## Optional\n"),
                1
            )
        );

        let full = &cat.ai_discovery.llms_full_txt;
        assert_eq!(cat.llms_full_txt("https://oneuptime.com", &[]), *full);
        assert_eq!(
            cat.llms_full_txt("https://oneuptime.com", &topics),
            format!(
                "{}\n\n{NODE_BLOG_SECTIONS}\n",
                full.strip_suffix('\n').ok_or("llms-full.txt ends a line")?
            )
        );

        // Another site's address, as normalizeBaseUrl writes it: one trailing slash dropped.
        let local = cat.llms_txt("http://localhost:1444/", &topics);
        assert!(local.contains(
            &NODE_BLOG_SECTIONS.replace("https://oneuptime.com/", "http://localhost:1444/")
        ));
        assert_eq!(normalize_base_url(""), "https://oneuptime.com");

        // Files without the places Node puts the blog get it at their end.
        let mut bare = cat.clone();
        bare.ai_discovery.llms_txt = "# OneUptime".into();
        bare.ai_discovery.llms_full_txt = "# OneUptime".into();
        let block = NODE_BLOG_SECTIONS;
        assert_eq!(
            bare.llms_txt("https://oneuptime.com", &topics),
            format!("# OneUptime\n\n{block}")
        );
        assert_eq!(
            bare.llms_full_txt("https://oneuptime.com", &topics),
            format!("# OneUptime\n\n{block}")
        );
        Ok(())
    }

    #[test]
    fn each_topic_lists_its_newest_five_and_the_pass_stops_when_all_are_full() {
        // Six posts on each topic, newest first, then one more on the first topic.
        let mut posts: Vec<BlogPostHeader> = Vec::new();
        for topic in BLOG_TOPICS {
            for n in 0..=BLOG_POSTS_PER_TOPIC {
                let name = format!("{}-{n}", topic.name);
                posts.push(post(&name, &name, "", &[topic.tags[0]]));
            }
        }
        posts.push(post("late", "late", "", &["OneUptime"]));

        let topics = blog_posts_by_topic(&posts);
        assert_eq!(
            topics.iter().map(|topic| topic.name).collect::<Vec<_>>(),
            BLOG_TOPICS
                .iter()
                .map(|topic| topic.name)
                .collect::<Vec<_>>()
        );
        for topic in &topics {
            let names: Vec<String> = topic
                .posts
                .iter()
                .map(|post| post.file_name.clone())
                .collect();
            let newest: Vec<String> = (0..BLOG_POSTS_PER_TOPIC)
                .map(|n| format!("{}-{n}", topic.name))
                .collect();
            assert_eq!(names, newest);
        }
        assert!(blog_posts_by_topic(&[]).is_empty());
    }

    #[test]
    fn embedded_catalog_has_all_compares_guides_topics_and_seo() {
        let cat = home_catalog();
        assert_eq!(cat.version, 1);
        assert_eq!(cat.compare_slugs.len(), 29);
        assert_eq!(cat.compare_products.len(), 29);
        assert_eq!(cat.compare_page_locals.len(), 29);
        assert_eq!(cat.integrations.guide_slugs.len(), 43);
        assert_eq!(cat.integrations.guide_pages.len(), 43);
        assert_eq!(cat.air_gapped.topics.len(), 12);
        assert!(cat.page_seo.len() >= 150);
        assert!(cat.primary_book().is_some());
        assert_eq!(
            cat.book_by_slug("back-to-metal").map(|b| b.slug.as_str()),
            Some("back-to-metal")
        );
        assert!(cat.book_by_slug("unknown").is_none());

        let report = cat.verify_opentelemetry_guides();
        assert_eq!(report.total_guides, 43);
        assert_eq!(report.verified_guides, 43);
        assert!(report.missing_verifications.is_empty());
    }

    #[test]
    fn seo_markdown_and_origin_rewriting_work_across_all_routes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cat = home_catalog();

        // Known page SEO + trailing slash normalization
        let home_seo = cat.seo_for_path("/", "https://oneuptime.com/");
        assert_eq!(home_seo["fullCanonicalUrl"], "https://oneuptime.com/");
        let pricing_seo = cat.seo_for_path("/pricing/", "https://self.example.com");
        assert_eq!(
            pricing_seo["fullCanonicalUrl"],
            "https://self.example.com/pricing"
        );

        // Dynamic compare fallback + known compare
        let cmp_seo = cat.seo_for_path("/compare/datadog", "https://oneuptime.com");
        assert_eq!(cmp_seo["pageType"], "compare");
        let unknown_cmp = cat.seo_for_path("/compare/custom-tool", "https://oneuptime.com");
        assert_eq!(unknown_cmp["title"], "Custom Tool Alternative | OneUptime");

        // Dynamic legal fallback
        let unknown_legal = cat.seo_for_path("/legal/custom-policy", "https://oneuptime.com");
        assert_eq!(unknown_legal["title"], "Custom Policy | Legal | OneUptime");

        // Generic fallback
        let fallback = cat.seo_for_path("/does-not-exist", "https://oneuptime.com");
        assert_eq!(fallback["pageType"], "other");

        // Markdown variants
        assert!(cat
            .markdown_for_page("/pricing", "https://oneuptime.com", "sales@oneuptime.com")
            .is_some());
        assert!(cat
            .markdown_for_page(
                "/tool/mcp-server",
                "https://custom.example",
                "sales@oneuptime.com"
            )
            .is_some_and(|m| m.contains("https://custom.example")));
        assert!(cat
            .markdown_for_page(
                "/resellers",
                "https://oneuptime.com",
                "partners@example.com"
            )
            .is_some_and(|m| m.contains("partners@example.com")));
        assert!(cat
            .markdown_for_page(
                "/enterprise/air-gapped",
                "https://oneuptime.com",
                "sales@oneuptime.com"
            )
            .is_some());
        assert!(cat
            .markdown_for_page(
                "/enterprise/air-gapped/kubernetes",
                "https://oneuptime.com",
                "sales@oneuptime.com"
            )
            .is_some());
        assert!(cat
            .markdown_for_page(
                "/integrations",
                "https://oneuptime.com",
                "sales@oneuptime.com"
            )
            .is_some());
        assert!(cat
            .markdown_for_page(
                "/integrations/opentelemetry/express",
                "https://oneuptime.com",
                "sales@oneuptime.com"
            )
            .is_some());
        assert!(cat
            .markdown_for_page(
                "/compare/datadog",
                "https://oneuptime.com",
                "sales@oneuptime.com"
            )
            .is_some());
        assert!(cat
            .markdown_for_page(
                "/product/monitoring",
                "https://oneuptime.com",
                "sales@oneuptime.com"
            )
            .is_some());
        assert!(cat
            .markdown_for_page(
                "/no-such-page",
                "https://oneuptime.com",
                "sales@oneuptime.com"
            )
            .is_none());

        // MCP manifest OAuth toggle + origin rewrite
        let mcp_with_oauth = cat.mcp_manifest("https://oneuptime.com", true);
        assert!(mcp_with_oauth.is_object());
        assert_eq!(mcp_with_oauth["authentication"]["type"], "oauth2");
        assert!(mcp_with_oauth["authentication"]["oauth2"].is_object());
        let mcp_no_oauth = cat.mcp_manifest("https://self.local", false);
        assert_eq!(mcp_no_oauth["authentication"]["type"], "apiKey");
        assert_eq!(mcp_no_oauth["authentication"]["methods"], json!(["apiKey"]));
        assert!(mcp_no_oauth
            .get("authentication")
            .and_then(|a| a.get("oauth2"))
            .is_none());
        assert!(mcp_no_oauth["authentication"]["instructions"]
            .as_str()
            .is_some_and(|s| s.starts_with("Create an API key")
                && s.contains("https://self.local/docs/ai/mcp-server")));

        // Resellers inbox substitution
        let resellers = cat.resellers_content_with_inbox("channel@example.com");
        assert_eq!(resellers["form"]["fallbackEmail"], "channel@example.com");

        // Error decoding invalid gzip & valid gzip containing invalid JSON
        assert!(decode_catalog_gz(b"not-gzip").is_err());
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, b"{bad json")?;
        let bad_json_gz = gz.finish()?;
        assert!(decode_catalog_gz(&bad_json_gz).is_err());

        // Edge cases: double-dash title_case, missing verification, primary_book fallback,
        // non-object page_seo / mcp_manifest / resellers content, empty recent posts
        assert_eq!(title_case_slug("foo--bar"), "Foo Bar");
        let mut alt_cat = cat.clone();
        alt_cat
            .integrations
            .guide_slugs
            .push("nonexistent-otel-guide".into());
        let rep = alt_cat.verify_opentelemetry_guides();
        assert_eq!(
            rep.missing_verifications,
            vec!["nonexistent-otel-guide".to_string()]
        );

        alt_cat.books.catalog.retain(|b| b.slug != "back-to-metal");
        let _ = alt_cat.primary_book();

        alt_cat.page_seo.insert("/null-seo".into(), Value::Null);
        assert_eq!(
            alt_cat.seo_for_path("/null-seo", "https://custom.local"),
            Value::Null
        );

        alt_cat.ai_discovery.mcp_manifest = json!({"name": "no-auth"});
        assert!(alt_cat
            .mcp_manifest("https://custom.local", false)
            .is_object());
        alt_cat.ai_discovery.mcp_manifest = json!({
            "authentication": {
                "oauth2": { "enabled": true },
                "instructions": "Custom instructions without API key delimiter."
            }
        });
        let fallback_mcp = alt_cat.mcp_manifest("https://custom.local/", false);
        assert_eq!(fallback_mcp["authentication"]["type"], "apiKey");
        assert!(fallback_mcp["authentication"]["instructions"]
            .as_str()
            .is_some_and(|s| s.contains("https://custom.local/docs/ai/mcp-server")));

        alt_cat.ai_discovery.mcp_manifest = Value::Null;
        assert_eq!(
            alt_cat.mcp_manifest("https://custom.local", false),
            Value::Null
        );

        alt_cat.resellers.content = Value::Null;
        assert_eq!(alt_cat.resellers_content_with_inbox("a@b.com"), Value::Null);

        // rewrite_json_origin across arrays, objects, strings, primitives
        let rewritten = rewrite_json_origin(
            &json!({ "arr": ["https://oneuptime.com/a", 42], "b": true }),
            "https://oneuptime.com",
            "https://custom.local/",
        );
        assert_eq!(rewritten["arr"][0], "https://custom.local/a");
        assert_eq!(rewritten["arr"][1], 42);
        assert_eq!(title_case_slug("foo-bar"), "Foo Bar");
        assert_eq!(title_case_slug(""), "");
        Ok(())
    }

    /// Set in the child process `a_corrupt_embedded_catalog_ends_the_process` starts.
    const DECODE_CORRUPT_CATALOG: &str = "OU_HOME_TEST_DECODE_CORRUPT_CATALOG";

    #[test]
    fn a_corrupt_embedded_catalog_ends_the_process() -> Result<(), Box<dyn std::error::Error>> {
        // The child decodes a corrupt bundle and must exit before reaching the assertions.
        let corrupt = std::env::var_os(DECODE_CORRUPT_CATALOG).is_some();
        let bytes: &[u8] = if corrupt {
            b"not a gzip stream"
        } else {
            HOME_CATALOG_GZ
        };
        let catalog = decode_embedded_catalog(bytes);
        assert!(!catalog.compare_slugs.is_empty());

        let test_binary = std::env::current_exe()?;
        let child = std::process::Command::new(test_binary)
            .args([
                "--exact",
                "catalog::tests::a_corrupt_embedded_catalog_ends_the_process",
            ])
            .env(DECODE_CORRUPT_CATALOG, "1")
            .output()?;
        assert_eq!(child.status.code(), Some(1), "{child:?}");
        Ok(())
    }
}
