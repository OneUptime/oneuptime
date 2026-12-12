//! Complete blog sync & rendering engine (`BlogAPI.ts`, `BlogPost.ts`, `BlogTag.ts`,
//! `BlogPagination.ts`, `BlogRelatedPosts.ts`, `BlogPostHistory.ts`, `ShippedBlogHistory.ts`,
//! `BlogPostUpdatedDate.ts`, `Jobs/UpdateBlog.ts`, `#13773`).

use crate::assets::{notify_indexnow_of_changed_posts, IndexNowSender};
use crate::catalog::RecentBlogLink;
use chrono::{DateTime, NaiveDate};
use flate2::read::GzDecoder;
use parking_lot::RwLock;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use pulldown_cmark::{html as cmark_html, Options as CmarkOptions, Parser as CmarkParser};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use unicode_normalization::UnicodeNormalization;

/// Number of blog posts rendered per list page.
pub const BLOG_PAGE_SIZE: usize = 25;
/// Maximum number of related posts shown below a blog post.
pub const RELATED_POSTS_LIMIT: usize = 5;
/// Maximum newest candidate posts weighed per shared tag.
pub const RELATED_POSTS_CANDIDATES_PER_TAG: usize = 500;

// ============================================================================
// BlogTag NFKC Slugifier (`Utils/BlogTag.ts`)
// ============================================================================

/// Returns the canonical URL slug of a blog tag (matching `packages/Home/Utils/BlogTag.ts`),
/// or `""` when nothing of the tag can go into a URL.
pub fn blog_tag_slug(tag: &str) -> String {
    let nfkc_lower: String = tag.nfkc().flat_map(char::to_lowercase).collect();

    let mut expanded = String::with_capacity(nfkc_lower.len() + 8);
    for ch in nfkc_lower.chars() {
        let cp = ch as u32;
        // Strip variation selectors U+FE00..=U+FE0F and U+E0100..=U+E01EF.
        if (0xFE00..=0xFE0F).contains(&cp) || (0xE0100..=0xE01EF).contains(&cp) {
            continue;
        }
        // Drop apostrophes (' ‘ ’ ʼ)
        if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{02BC}') {
            continue;
        }
        match ch {
            '+' => expanded.push_str("-plus-"),
            '#' => expanded.push_str("-sharp-"),
            '&' => expanded.push_str("-and-"),
            '@' => expanded.push_str("-at-"),
            other => expanded.push(other),
        }
    }

    // Replace anything not letter/mark/number/`._~-` with `-`, collapsing consecutive hyphens.
    let mut slug = String::with_capacity(expanded.len());
    let mut prev_hyphen = true;
    for ch in expanded.chars() {
        let kept = ch.is_alphanumeric() || matches!(ch, '.' | '_' | '~' | '-');
        if kept && ch != '-' {
            slug.push(ch);
            prev_hyphen = false;
        } else if !prev_hyphen {
            slug.push('-');
            prev_hyphen = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if !slug.is_empty() && slug.chars().all(|c| c == '.') {
        return String::new();
    }
    slug
}

fn encode_uri_segment(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC)
        .to_string()
        .replace("%2D", "-")
        .replace("%5F", "_")
        .replace("%2E", ".")
        .replace("%7E", "~")
}

/// Canonical page path `/blog/tag/<slug>` for a pre-normalized tag slug.
pub fn blog_tag_page_path(slug: &str) -> String {
    format!("/blog/tag/{}", encode_uri_segment(slug))
}

/// Canonical RSS feed path `/blog/tag/<slug>/rss.xml`.
pub fn blog_tag_feed_path(slug: &str) -> String {
    format!("{}/rss.xml", blog_tag_page_path(slug))
}

/// Canonical page path for a raw tag label, or `None` when the tag has no slug.
pub fn blog_tag_page_path_of_tag(tag: &str) -> Option<String> {
    let slug = blog_tag_slug(tag);
    if slug.is_empty() {
        None
    } else {
        Some(blog_tag_page_path(&slug))
    }
}

// ============================================================================
// BlogPagination (`Utils/BlogPagination.ts`)
// ============================================================================

/// Resolution outcome for a paginated blog list or tag page request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlogPageRequest {
    Page { page: usize, total_pages: usize },
    Redirect { page: usize },
    NotFound,
}

/// Total number of pages needed for `total_posts` at `BLOG_PAGE_SIZE = 25`.
pub fn blog_total_pages(total_posts: usize) -> usize {
    total_posts.div_ceil(BLOG_PAGE_SIZE)
}

/// Canonical URL path for page `page` under `base_path` (page 1 omits `?page=`).
pub fn blog_page_path(base_path: &str, page: usize) -> String {
    if page > 1 {
        format!("{base_path}?page={page}")
    } else {
        base_path.to_string()
    }
}

/// Resolves pagination query parameters (`page`, `pageSize`) against `total_posts`.
pub fn resolve_blog_page_request(
    raw_query: Option<&str>,
    total_posts: usize,
    has_page_when_empty: bool,
) -> BlogPageRequest {
    let mut page_values: Vec<String> = Vec::new();
    let mut has_page_size = false;

    if let Some(q) = raw_query {
        for pair in q.split('&').filter(|s| !s.is_empty()) {
            let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
            let key = decode_query_key_name(raw_k);
            if key == "page" {
                page_values.push(raw_v.to_string());
            } else if key == "pageSize" {
                has_page_size = true;
            }
        }
    }

    let mut page: usize = 1;
    let mut is_written_as_its_url = true;

    if !page_values.is_empty() {
        if page_values.len() > 1 {
            return BlogPageRequest::NotFound;
        }
        let raw = &page_values[0];
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
            return BlogPageRequest::NotFound;
        }
        let Ok(parsed) = raw.parse::<usize>() else {
            return BlogPageRequest::NotFound;
        };
        if parsed < 1 {
            return BlogPageRequest::NotFound;
        }
        page = parsed;
        is_written_as_its_url = page > 1 && raw == &page.to_string();
    }

    let min_pages = usize::from(has_page_when_empty);
    let total_pages = blog_total_pages(total_posts).max(min_pages);
    if page > total_pages {
        return BlogPageRequest::NotFound;
    }
    if has_page_size || !is_written_as_its_url {
        return BlogPageRequest::Redirect { page };
    }
    BlogPageRequest::Page { page, total_pages }
}

/// Builds the 301 canonical redirect URL keeping all non-pagination query parameters.
pub fn blog_pagination_redirect_path(
    base_path: &str,
    page: usize,
    raw_query: Option<&str>,
) -> String {
    let dest = blog_page_path(base_path, page);
    let Some(q) = raw_query.filter(|s| !s.is_empty()) else {
        return dest;
    };
    let kept: Vec<&str> = q
        .split('&')
        .filter(|param| {
            if param.is_empty() {
                return false;
            }
            let raw_k = param.split('=').next().unwrap_or("");
            let name = decode_query_key_name(raw_k);
            name != "page" && name != "pageSize"
        })
        .collect();
    if kept.is_empty() {
        return dest;
    }
    let joiner = if dest.contains('?') { '&' } else { '?' };
    format!("{dest}{joiner}{}", kept.join("&"))
}

fn decode_query_key_name(raw_key: &str) -> String {
    let plus_spaced = raw_key.replace('+', " ");
    let decoded = match percent_encoding::percent_decode_str(&plus_spaced).decode_utf8() {
        Ok(c) => c.into_owned(),
        Err(_) => plus_spaced,
    };
    decoded.split('[').next().unwrap_or("").to_string()
}

/// Slices the items belonging to 1-indexed `page`.
pub fn blog_page_slice<T: Clone>(items: &[T], page: usize) -> Vec<T> {
    let start = page.saturating_sub(1).saturating_mul(BLOG_PAGE_SIZE);
    if start >= items.len() {
        return Vec::new();
    }
    let end = (start + BLOG_PAGE_SIZE).min(items.len());
    items[start..end].to_vec()
}

// ============================================================================
// BlogPostUpdatedDate, BlogPostHistory, ShippedBlogHistory
// ============================================================================

/// A git commit touching blog files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlogHistoryCommit {
    pub author_name: String,
    pub author_email: String,
    pub committed_at: String,
    pub files: Vec<String>,
}

/// Public blog author metadata (`Authors.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BlogPostAuthor {
    pub username: String,
    pub github_url: String,
    pub profile_image_url: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bio: Option<String>,
}

/// Public contributor displayed on blog lists & posts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BlogPostContributor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub name: String,
    pub profile_image_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_url: Option<String>,
}

/// Tag summary (canonical slug + most common display name).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlogTagSummary {
    pub slug: String,
    pub name: String,
}

/// Lightweight blog post header for lists, sitemaps, RSS feeds, and related posts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BlogPostHeader {
    pub title: String,
    pub description: String,
    pub formatted_post_date: String,
    pub file_name: String,
    pub tags: Vec<String>,
    pub post_date: String,
    pub blog_url: String,
    pub author_git_hub_username: String,
    pub contributors: Vec<BlogPostContributor>,
}

/// Fully rendered blog post passed to `Blog/Post.html.j2` and `/markdown`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BlogPost {
    pub title: String,
    pub description: String,
    pub formatted_post_date: String,
    pub file_name: String,
    pub tags: Vec<String>,
    pub post_date: String,
    pub blog_url: String,
    pub contributors: Vec<BlogPostContributor>,
    pub html_body: String,
    pub markdown_body: String,
    pub social_media_image_url: String,
    pub author: Option<BlogPostAuthor>,
    pub validation_status: Option<String>,
    pub validation_date: Option<String>,
    pub updated_date: Option<String>,
    pub formatted_updated_date: Option<String>,
}

/// Extracts `YYYY-MM-DD` UTC day from an ISO 8601 timestamp string.
pub fn get_utc_day(iso_time: &str) -> Option<String> {
    let dt = DateTime::parse_from_rfc3339(iso_time.trim()).ok()?;
    Some(dt.naive_utc().format("%Y-%m-%d").to_string())
}

/// Returns the post folder name if `file` is `posts/<post>/README.md`.
pub fn get_post_of_readme(file: &str) -> Option<&str> {
    let rest = file.strip_prefix("posts/")?;
    let (post, tail) = rest.split_once('/')?;
    if !post.is_empty() && tail == "README.md" {
        Some(post)
    } else {
        None
    }
}

/// Returns `updated_date` only when strictly later than `post_date`.
pub fn updated_date_after_publishing(
    updated_date: Option<&str>,
    post_date: &str,
) -> Option<String> {
    let upd = updated_date?;
    if upd > post_date {
        Some(upd.to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct ContributorCommits {
    key: String,
    contributor: BlogPostContributor,
    commits: usize,
    newest_made_at: i64,
    newest_place: usize,
}

#[derive(Debug, Clone, Default)]
struct PostHistoryEntry {
    people: Vec<ContributorCommits>,
    readme_commits: usize,
    newest_readme_day: Option<String>,
}

/// Incremental git history accumulator for blog post contributors & updated dates.
#[derive(Debug, Clone, Default)]
pub struct BlogPostHistory {
    pub commit: Option<String>,
    pub commits_read: usize,
    posts: HashMap<String, PostHistoryEntry>,
}

impl BlogPostHistory {
    /// Creates an empty history accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds commits (listed newest-first) up to `head_commit`.
    pub fn add_commits(&mut self, commits: &[BlogHistoryCommit], head_commit: &str) {
        let mut place = self.commits_read + commits.len() + 1;
        for c in commits {
            place = place.saturating_sub(1);
            let day = get_utc_day(&c.committed_at);
            let made_at = DateTime::parse_from_rfc3339(c.committed_at.trim())
                .map_or(i64::MIN, |dt| dt.timestamp());
            let resolved = resolve_git_author(&c.author_name, &c.author_email);
            let mut counted = HashSet::new();

            for file in &c.files {
                let mut parts = file.split('/');
                if parts.next() != Some("posts") {
                    continue;
                }
                let Some(post_name) = parts.next().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let entry = self.posts.entry(post_name.to_string()).or_default();
                if get_post_of_readme(file).is_some() {
                    entry.readme_commits += 1;
                    if let Some(ref d) = day {
                        if entry.newest_readme_day.as_ref().is_none_or(|cur| d > cur) {
                            entry.newest_readme_day = Some(d.clone());
                        }
                    }
                }
                let Some((ref key, ref contributor)) = resolved else {
                    continue;
                };
                if !counted.insert(post_name.to_string()) {
                    continue;
                }
                if let Some(existing) = entry.people.iter_mut().find(|p| &p.key == key) {
                    existing.commits += 1;
                    if (made_at, place) > (existing.newest_made_at, existing.newest_place) {
                        existing.contributor = contributor.clone();
                        existing.newest_made_at = made_at;
                        existing.newest_place = place;
                    }
                } else {
                    entry.people.push(ContributorCommits {
                        key: key.clone(),
                        contributor: contributor.clone(),
                        commits: 1,
                        newest_made_at: made_at,
                        newest_place: place,
                    });
                }
            }
        }
        self.commits_read += commits.len();
        self.commit = Some(head_commit.to_string());
    }

    /// Returns contributors ordered by commit count desc, then newest commit first.
    pub fn contributors_of(&self, post: &str) -> Vec<BlogPostContributor> {
        let Some(entry) = self.posts.get(post) else {
            return Vec::new();
        };
        let mut sorted = entry.people.clone();
        sorted.sort_by(|a, b| {
            b.commits
                .cmp(&a.commits)
                .then_with(|| b.newest_made_at.cmp(&a.newest_made_at))
                .then_with(|| b.newest_place.cmp(&a.newest_place))
        });
        sorted.into_iter().map(|p| p.contributor).collect()
    }

    /// Returns the UTC updated day (`YYYY-MM-DD`) when a post's README was modified >1 time.
    pub fn updated_date_of(&self, post: &str) -> Option<String> {
        let entry = self.posts.get(post)?;
        if entry.readme_commits > 1 {
            entry.newest_readme_day.clone()
        } else {
            None
        }
    }
}

fn resolve_git_author(name: &str, email: &str) -> Option<(String, BlogPostContributor)> {
    let lower_name = name.trim().to_ascii_lowercase();
    let lower_email = email.trim().to_ascii_lowercase();
    if lower_name.ends_with("[bot]")
        || lower_email.ends_with("[bot]@users.noreply.github.com")
        || lower_name == "github actions"
        || lower_name == "dependabot"
    {
        return None;
    }
    let clean_name = name.trim();
    if clean_name.is_empty() && lower_email.is_empty() {
        return None;
    }
    let username = extract_github_noreply_username(&lower_email);
    let key = username
        .as_ref()
        .map(|u| format!("gh:{u}"))
        .unwrap_or_else(|| format!("email:{lower_email}"));
    let contributor = match username {
        Some(u) => BlogPostContributor {
            github_url: Some(format!("https://github.com/{u}")),
            profile_image_url: format!("https://avatars.githubusercontent.com/{u}"),
            name: if clean_name.is_empty() {
                u.clone()
            } else {
                clean_name.to_string()
            },
            username: Some(u),
        },
        None => BlogPostContributor {
            username: None,
            name: clean_name.to_string(),
            profile_image_url: String::new(),
            github_url: None,
        },
    };
    Some((key, contributor))
}

fn extract_github_noreply_username(lower_email: &str) -> Option<String> {
    let local = lower_email.strip_suffix("@users.noreply.github.com")?;
    let user = local.rsplit_once('+').map_or(local, |(_, u)| u);
    (!user.is_empty()).then(|| user.to_string())
}

/// Parses precomputed shipped blog history from `<folder>/{commit,format,log.gz}`.
pub fn read_shipped_blog_history(
    folder: &Path,
) -> Result<Option<(String, Vec<BlogHistoryCommit>)>, String> {
    let commit_path = folder.join("commit");
    if !commit_path.exists() {
        return Ok(None);
    }
    let commit = std::fs::read_to_string(&commit_path)
        .map_err(|e| format!("failed to read shipped blog commit: {e}"))?
        .trim()
        .to_string();
    let valid_hash = (commit.len() == 40 || commit.len() == 64)
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid_hash {
        return Err(format!("invalid shipped blog commit hash: {commit}"));
    }
    let gz_bytes = std::fs::read(folder.join("log.gz"))
        .map_err(|e| format!("failed to read shipped blog log.gz: {e}"))?;
    let mut decoder = GzDecoder::new(&gz_bytes[..]);
    let mut text = String::new();
    decoder
        .read_to_string(&mut text)
        .map_err(|e| format!("failed to gunzip shipped blog log.gz: {e}"))?;
    Ok(Some((commit, parse_git_commit_log(&text))))
}

/// Parses `git log --format="COMMIT_START%x1f%an%x1f%ae%x1f%cI" --name-only` output.
pub fn parse_git_commit_log(raw: &str) -> Vec<BlogHistoryCommit> {
    let mut commits = Vec::new();
    let mut current: Option<BlogHistoryCommit> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("COMMIT_START\x1f") {
            if let Some(prev) = current.take() {
                commits.push(prev);
            }
            let parts: Vec<&str> = rest.split('\x1f').collect();
            current = Some(BlogHistoryCommit {
                author_name: parts.first().copied().unwrap_or("").to_string(),
                author_email: parts.get(1).copied().unwrap_or("").to_string(),
                committed_at: parts.get(2).copied().unwrap_or("").to_string(),
                files: Vec::new(),
            });
        } else if let Some(ref mut c) = current {
            c.files.push(trimmed.to_string());
        }
    }
    if let Some(last) = current {
        commits.push(last);
    }
    commits
}

// ============================================================================
// IDF-Weighted Related Posts (`Utils/BlogRelatedPosts.ts`)
// ============================================================================

/// Precomputed IDF-weighted index over blog posts (ordered newest-first).
#[derive(Debug, Default)]
pub struct RelatedPostsIndex {
    /// Places of the posts carrying each distinct tag slug, by tag id.
    places_of_tag: Vec<Vec<usize>>,
    /// Ids of the distinct tag slugs of the post at each place.
    tags_of_place: Vec<Vec<usize>>,
    place_of_file: HashMap<String, usize>,
}

impl RelatedPostsIndex {
    /// Builds the related-posts index from a newest-first list of `BlogPostHeader`.
    pub fn build(posts: &[BlogPostHeader]) -> Self {
        let mut tag_ids: HashMap<String, usize> = HashMap::new();
        let mut places_of_tag: Vec<Vec<usize>> = Vec::new();
        let mut tags_of_place = Vec::with_capacity(posts.len());
        let mut place_of_file = HashMap::with_capacity(posts.len());

        for (place, post) in posts.iter().enumerate() {
            place_of_file.entry(post.file_name.clone()).or_insert(place);
            let mut tags = Vec::new();
            for tag in &post.tags {
                let slug = blog_tag_slug(tag);
                if slug.is_empty() {
                    continue;
                }
                let next_id = tag_ids.len();
                let id = *tag_ids.entry(slug).or_insert(next_id);
                if tags.contains(&id) {
                    continue;
                }
                tags.push(id);
                match places_of_tag.get_mut(id) {
                    Some(places) => places.push(place),
                    None => places_of_tag.push(vec![place]),
                }
            }
            tags_of_place.push(tags);
        }

        Self {
            places_of_tag,
            tags_of_place,
            place_of_file,
        }
    }

    /// Returns up to `limit` related posts ordered by IDF score desc, newer first on ties.
    pub fn find_related(
        &self,
        posts: &[BlogPostHeader],
        file_name: &str,
        limit: usize,
    ) -> Vec<BlogPostHeader> {
        let Some(&place) = self.place_of_file.get(file_name) else {
            return Vec::new();
        };
        let total = posts.len() as f64;
        let mut scores: HashMap<usize, f64> = HashMap::new();

        for &tag in &self.tags_of_place[place] {
            let places = &self.places_of_tag[tag];
            let weight = (total / (places.len() as f64)).ln();
            if weight <= 0.0 {
                continue;
            }
            for &other in places.iter().take(RELATED_POSTS_CANDIDATES_PER_TAG) {
                if other == place {
                    continue;
                }
                *scores.entry(other).or_insert(0.0) += weight;
            }
        }

        let mut ranked: Vec<(usize, f64)> = scores.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        ranked
            .into_iter()
            .take(limit)
            .filter_map(|(idx, _)| posts.get(idx).cloned())
            .collect()
    }
}

// ============================================================================
// Markdown Renderer & Content Negotiation (`pulldown-cmark`, `BlogAPI.ts`)
// ============================================================================

/// Renders GFM Markdown into HTML using `pulldown-cmark`.
pub fn render_markdown_to_html(markdown: &str) -> String {
    let mut opts = CmarkOptions::empty();
    opts.insert(CmarkOptions::ENABLE_TABLES);
    opts.insert(CmarkOptions::ENABLE_STRIKETHROUGH);
    opts.insert(CmarkOptions::ENABLE_TASKLISTS);
    opts.insert(CmarkOptions::ENABLE_HEADING_ATTRIBUTES);
    let parser = CmarkParser::new_ext(markdown, opts);
    let mut html_out = String::with_capacity(markdown.len() * 2);
    cmark_html::push_html(&mut html_out, parser);
    html_out
}

/// Renders a blog post as standalone Markdown for AI agents (`/markdown` and `Accept: text/markdown`).
pub fn render_blog_post_markdown(post: &BlogPost) -> String {
    let mut lines = vec![
        format!("# {}", post.title),
        String::new(),
        post.description.trim().to_string(),
        String::new(),
        format!("- Published: {}", post.post_date),
    ];
    if let Some(ref updated) = post.updated_date {
        lines.push(format!("- Updated: {updated}"));
    }
    if let Some(ref author) = post.author {
        lines.push(format!(
            "- Author: [{}]({})",
            author.name, author.github_url
        ));
    }
    if !post.tags.is_empty() {
        lines.push(format!("- Tags: {}", post.tags.join(", ")));
    }
    lines.push(format!("- Canonical: {}", post.blog_url));
    lines.push(String::new());
    lines.push("---".to_string());
    lines.push(String::new());
    lines.push(post.markdown_body.clone());
    lines.join("\n")
}

/// Negotiates `Accept` header between `text/html` (default) and `text/markdown`.
/// Returns `true` strictly when the client explicitly ranks `text/markdown` above `text/html`.
pub fn client_prefers_markdown(accept_header: Option<&str>) -> bool {
    let Some(raw) = accept_header else {
        return false;
    };
    let mut html_q: Option<f32> = None;
    let mut md_q: Option<f32> = None;
    let mut wildcard_q: Option<f32> = None;

    for part in raw.split(',') {
        let mut segs = part.split(';');
        let media = segs.next().unwrap_or("").trim().to_ascii_lowercase();
        let mut q = 1.0f32;
        for param in segs {
            if let Some((k, v)) = param.split_once('=') {
                if k.trim().eq_ignore_ascii_case("q") {
                    if let Ok(parsed) = v.trim().parse::<f32>() {
                        q = parsed.clamp(0.0, 1.0);
                    }
                }
            }
        }
        match media.as_str() {
            "text/html" => html_q = Some(html_q.map_or(q, |cur| cur.max(q))),
            "text/markdown" => md_q = Some(md_q.map_or(q, |cur| cur.max(q))),
            "*/*" | "text/*" => wildcard_q = Some(wildcard_q.map_or(q, |cur| cur.max(q))),
            _ => {}
        }
    }

    let Some(mq) = md_q else {
        return false;
    };
    if mq <= 0.0 {
        return false;
    }
    let hq = html_q.or(wildcard_q).unwrap_or(0.0);
    mq > hq
}

// ============================================================================
// Filesystem BlogStore & Git Sync Engine (`Utils/BlogPost.ts`, `Jobs/UpdateBlog.ts`)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBlogMeta {
    post: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    author_git_hub_username: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAuthorMeta {
    #[serde(default)]
    name: String,
    #[serde(default)]
    github_url: String,
    #[serde(default)]
    profile_image_url: String,
    #[serde(default)]
    bio: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawValidationJson {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    validated_at: Option<String>,
}

#[derive(Debug, Default)]
struct BlogCache {
    posts: Option<Vec<BlogPostHeader>>,
    tags_md: Option<Vec<String>>,
    tag_index: HashMap<String, BlogTagSummary>,
    related_index: Option<RelatedPostsIndex>,
    authors: Option<HashMap<String, RawAuthorMeta>>,
    rendered_posts: HashMap<String, BlogPost>,
    history: BlogPostHistory,
}

/// Filesystem-backed blog repository reader, cache, and git updater.
#[derive(Debug)]
pub struct BlogStore {
    blog_root: PathBuf,
    blog_history_root: Option<PathBuf>,
    home_url: String,
    git_program: PathBuf,
    cache: RwLock<BlogCache>,
}

impl BlogStore {
    /// Creates a `BlogStore` backed by `blog_root` (`Blogs.json`, `Authors.json`, `Tags.md`, `posts/`).
    pub fn new(blog_root: PathBuf, blog_history_root: Option<PathBuf>, home_url: String) -> Self {
        Self {
            blog_root,
            blog_history_root,
            home_url: home_url.trim_end_matches('/').to_string(),
            git_program: PathBuf::from("git"),
            cache: RwLock::new(BlogCache::default()),
        }
    }

    /// Runs `program` instead of the `git` found on `PATH` when syncing the blog checkout.
    pub fn with_git_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.git_program = program.into();
        self
    }

    /// Clears all file-derived caches after a git pull while preserving accumulated git history.
    pub fn clear_caches_after_pull(&self) {
        let mut c = self.cache.write();
        c.posts = None;
        c.tags_md = None;
        c.tag_index.clear();
        c.related_index = None;
        c.authors = None;
        c.rendered_posts.clear();
    }

    /// Seeds git history from a shipped history directory (`commit`, `log.gz`) when present.
    pub fn load_shipped_history(&self) -> Result<bool, String> {
        let Some(ref dir) = self.blog_history_root else {
            return Ok(false);
        };
        if let Some((commit, commits)) = read_shipped_blog_history(dir)? {
            self.cache.write().history.add_commits(&commits, &commit);
            return Ok(true);
        }
        Ok(false)
    }

    /// Loads all blog post headers (newest first), optionally filtered by tag slug.
    pub fn post_list(&self, tag_slug: Option<&str>) -> Vec<BlogPostHeader> {
        self.ensure_posts_loaded();
        let c = self.cache.read();
        let all = c.posts.as_deref().unwrap_or(&[]);
        match tag_slug {
            None => all.to_vec(),
            Some(slug) => all
                .iter()
                .filter(|p| p.tags.iter().any(|t| blog_tag_slug(t) == slug))
                .cloned()
                .collect(),
        }
    }

    /// Returns lightweight blog post links for `/llms.txt` and `/llms-full.txt`.
    pub fn recent_blog_links(&self) -> Vec<RecentBlogLink> {
        self.post_list(None)
            .into_iter()
            .take(30)
            .map(|p| RecentBlogLink {
                title: p.title,
                description: p.description,
                post_date: p.post_date,
                blog_url: p.blog_url,
                tags: p.tags,
            })
            .collect()
    }

    /// Returns featured tags from `Tags.md` (or falls back to top tag names from posts).
    pub fn featured_tags(&self) -> Vec<String> {
        {
            let c = self.cache.read();
            if let Some(ref tags) = c.tags_md {
                return tags.clone();
            }
        }
        let tags_path = self.blog_root.join("Tags.md");
        let parsed: Vec<String> = if let Ok(content) = std::fs::read_to_string(&tags_path) {
            content
                .lines()
                .map(|l| {
                    l.trim()
                        .trim_start_matches('-')
                        .trim_start_matches('*')
                        .trim()
                })
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(ToString::to_string)
                .collect()
        } else {
            Vec::new()
        };
        self.cache.write().tags_md = Some(parsed.clone());
        parsed
    }

    /// Looks up a tag by its canonical slug (or by normalizing raw tag text).
    /// Returns `(tag, is_exact_slug_address)`.
    pub fn find_tag(&self, text: &str) -> Option<(BlogTagSummary, bool)> {
        self.ensure_posts_loaded();
        let c = self.cache.read();
        if let Some(tag) = c.tag_index.get(text) {
            return Some((tag.clone(), true));
        }
        let slug = blog_tag_slug(text);
        if slug.is_empty() || slug == text {
            return None;
        }
        c.tag_index.get(&slug).map(|tag| (tag.clone(), false))
    }

    /// Returns up to 5 IDF-weighted related posts for `file_name`.
    pub fn related_posts(&self, file_name: &str) -> Vec<BlogPostHeader> {
        self.ensure_posts_loaded();
        let c = self.cache.read();
        // Both are set together by `ensure_posts_loaded`; a pull clearing them in between
        // reads as no related posts.
        c.related_index
            .as_ref()
            .zip(c.posts.as_deref())
            .map_or_else(Vec::new, |(index, posts)| {
                index.find_related(posts, file_name, RELATED_POSTS_LIMIT)
            })
    }

    /// Returns the updated date (`YYYY-MM-DD`) of a post when strictly later than `post_date`.
    pub fn updated_date_for(&self, file_name: &str, post_date: &str) -> Option<String> {
        let c = self.cache.read();
        let upd = c.history.updated_date_of(file_name);
        updated_date_after_publishing(upd.as_deref(), post_date)
    }

    /// Loads and renders a full `BlogPost` by folder `file_name`.
    pub fn get_blog_post(&self, file_name: &str) -> Option<BlogPost> {
        if !is_safe_segment(file_name) {
            return None;
        }
        {
            let c = self.cache.read();
            if let Some(cached) = c.rendered_posts.get(file_name) {
                return Some(cached.clone());
            }
        }
        self.ensure_posts_loaded();
        let header = {
            let c = self.cache.read();
            c.posts
                .as_deref()?
                .iter()
                .find(|p| p.file_name == file_name)?
                .clone()
        };

        let post_dir = self.blog_root.join("posts").join(file_name);
        let readme_raw = std::fs::read_to_string(post_dir.join("README.md")).ok()?;
        let markdown_body = strip_leading_markdown_title(&readme_raw);
        let html_body = render_markdown_to_html(&markdown_body);

        let author = self.resolve_author_profile(&header.author_git_hub_username);
        let contributors = self.build_post_contributors(file_name, author.as_ref());

        let (validation_status, validation_date) =
            read_validation_metadata(&post_dir.join("validation.json"));
        let updated_date = self.updated_date_for(file_name, &header.post_date);
        let formatted_updated_date = updated_date.as_deref().map(format_human_date);

        let full_blog_url = format!("{}/blog/post/{file_name}/view", self.home_url);
        let post = BlogPost {
            title: header.title,
            description: header.description,
            formatted_post_date: header.formatted_post_date,
            file_name: header.file_name,
            tags: header.tags,
            post_date: header.post_date,
            blog_url: full_blog_url,
            contributors,
            html_body,
            markdown_body,
            social_media_image_url: format!(
                "{}/blog/post/{file_name}/social-media.png",
                self.home_url
            ),
            author,
            validation_status,
            validation_date,
            updated_date,
            formatted_updated_date,
        };

        self.cache
            .write()
            .rendered_posts
            .insert(file_name.to_string(), post.clone());
        Some(post)
    }

    /// Renders `posts/<file_name>/validation-summary.md` to HTML if present.
    pub fn get_validation_summary_html(&self, file_name: &str) -> Option<String> {
        if !is_safe_segment(file_name) {
            return None;
        }
        let path = self
            .blog_root
            .join("posts")
            .join(file_name)
            .join("validation-summary.md");
        let md = std::fs::read_to_string(path).ok()?;
        Some(render_markdown_to_html(&md))
    }

    /// Resolves a safe static asset file path under `posts/<post_name>/<file_name>`.
    pub fn resolve_post_asset(&self, post_name: &str, file_name: &str) -> Option<PathBuf> {
        if !is_safe_segment(post_name) || !is_safe_segment(file_name) {
            return None;
        }
        let path = self.blog_root.join("posts").join(post_name).join(file_name);
        path.is_file().then_some(path)
    }

    /// Runs `git pull`, clears caches, reads newly pulled commits into history, and notifies
    /// IndexNow for changed posts when `host == "oneuptime.com"`.
    pub async fn sync_from_git(
        &self,
        host: &str,
        indexnow_sender: Option<&IndexNowSender>,
    ) -> Result<usize, String> {
        let git = self.git_program.as_path();
        let before = git_rev_parse_head(git, &self.blog_root);
        let pull = Command::new(git)
            .args(["-C", &self.blog_root.to_string_lossy(), "pull", "--ff-only"])
            .output()
            .map_err(|e| format!("failed to spawn git pull: {e}"))?;
        if !pull.status.success() {
            return Err(format!(
                "git pull exited {}: {}",
                pull.status,
                String::from_utf8_lossy(&pull.stderr)
            ));
        }
        self.clear_caches_after_pull();

        let after = git_rev_parse_head(git, &self.blog_root);
        if let (Some(from), Some(to)) = (before, after) {
            if from != to {
                if let Some(commits) = git_log_range(git, &self.blog_root, &from, &to) {
                    self.cache.write().history.add_commits(&commits, &to);
                }
                let changed = git_diff_names(git, &self.blog_root, &from, &to);
                let accepted =
                    notify_indexnow_of_changed_posts(host, &changed, indexnow_sender).await;
                return Ok(accepted);
            }
        }
        Ok(0)
    }

    fn ensure_posts_loaded(&self) {
        if self.cache.read().posts.is_some() {
            return;
        }
        let blogs_path = self.blog_root.join("Blogs.json");
        let raw_items: Vec<RawBlogMeta> = std::fs::read_to_string(&blogs_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let authors_map: HashMap<String, RawAuthorMeta> =
            std::fs::read_to_string(self.blog_root.join("Authors.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();

        let mut posts = Vec::with_capacity(raw_items.len());
        // Reverse so newest posts come first, matching `BlogPost.ts`.
        for item in raw_items.into_iter().rev() {
            let post_date = extract_date_prefix(&item.post);
            let formatted_post_date = format_human_date(&post_date);
            let mut contributors = Vec::new();
            if !item.author_git_hub_username.is_empty() {
                let u = &item.author_git_hub_username;
                let display_name = authors_map
                    .get(u)
                    .map(|a| a.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| u.clone());
                let profile_img = authors_map
                    .get(u)
                    .map(|a| a.profile_image_url.clone())
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| format!("https://avatars.githubusercontent.com/{u}"));
                let gh_url = authors_map
                    .get(u)
                    .map(|a| a.github_url.clone())
                    .filter(|g| !g.is_empty())
                    .unwrap_or_else(|| format!("https://github.com/{u}"));
                contributors.push(BlogPostContributor {
                    username: Some(u.clone()),
                    name: display_name,
                    profile_image_url: profile_img,
                    github_url: Some(gh_url),
                });
            }
            posts.push(BlogPostHeader {
                title: item.title.trim().to_string(),
                description: item.description.trim().to_string(),
                formatted_post_date,
                blog_url: format!("/blog/post/{}/view", item.post),
                file_name: item.post,
                tags: item.tags,
                post_date,
                author_git_hub_username: item.author_git_hub_username,
                contributors,
            });
        }

        let tag_index = build_tag_index(&posts);
        let related_index = RelatedPostsIndex::build(&posts);
        let mut c = self.cache.write();
        c.authors = Some(authors_map);
        c.tag_index = tag_index;
        c.related_index = Some(related_index);
        c.posts = Some(posts);
    }

    fn resolve_author_profile(&self, username: &str) -> Option<BlogPostAuthor> {
        if username.is_empty() {
            return None;
        }
        let c = self.cache.read();
        if let Some(meta) = c.authors.as_ref().and_then(|m| m.get(username)) {
            return Some(BlogPostAuthor {
                username: username.to_string(),
                github_url: if meta.github_url.is_empty() {
                    format!("https://github.com/{username}")
                } else {
                    meta.github_url.clone()
                },
                profile_image_url: if meta.profile_image_url.is_empty() {
                    format!("https://avatars.githubusercontent.com/{username}")
                } else {
                    meta.profile_image_url.clone()
                },
                name: if meta.name.is_empty() {
                    username.to_string()
                } else {
                    meta.name.clone()
                },
                bio: meta.bio.clone(),
            });
        }
        Some(BlogPostAuthor {
            username: username.to_string(),
            github_url: format!("https://github.com/{username}"),
            profile_image_url: format!("https://avatars.githubusercontent.com/{username}"),
            name: username.to_string(),
            bio: None,
        })
    }

    fn build_post_contributors(
        &self,
        file_name: &str,
        author: Option<&BlogPostAuthor>,
    ) -> Vec<BlogPostContributor> {
        let mut out = Vec::new();
        let mut seen_names = HashSet::new();
        if let Some(a) = author {
            seen_names.insert(a.username.to_ascii_lowercase());
            out.push(BlogPostContributor {
                username: Some(a.username.clone()),
                name: a.name.clone(),
                profile_image_url: a.profile_image_url.clone(),
                github_url: Some(a.github_url.clone()),
            });
        }
        let git_contribs = self.cache.read().history.contributors_of(file_name);
        for gc in git_contribs {
            let key = gc
                .username
                .as_deref()
                .unwrap_or(&gc.name)
                .to_ascii_lowercase();
            if seen_names.insert(key) {
                out.push(gc);
            }
        }
        out
    }
}

/// One entry per tag slug, named the way most of its posts write it; on a tie, the way the
/// newest of them does (`posts` is newest first), as `BlogPost.buildTagIndex` does.
fn build_tag_index(posts: &[BlogPostHeader]) -> HashMap<String, BlogTagSummary> {
    // Each slug's spellings in the order they are first met, with how many posts use them.
    let mut spellings: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    for post in posts {
        for raw_tag in &post.tags {
            let trimmed = raw_tag.trim();
            let slug = blog_tag_slug(trimmed);
            if slug.is_empty() {
                continue;
            }
            let counts = spellings.entry(slug).or_default();
            match counts.iter_mut().find(|(spelling, _)| spelling == trimmed) {
                Some((_, count)) => *count += 1,
                None => counts.push((trimmed.to_string(), 1)),
            }
        }
    }
    spellings
        .into_iter()
        .map(|(slug, counts)| {
            let mut name = String::new();
            let mut name_count = 0;
            for (spelling, count) in counts {
                if count > name_count {
                    name = spelling;
                    name_count = count;
                }
            }
            (slug.clone(), BlogTagSummary { slug, name })
        })
        .collect()
}

fn is_safe_segment(seg: &str) -> bool {
    if seg.is_empty() || seg.contains('/') || seg.contains('\\') || seg == "." || seg == ".." {
        return false;
    }
    let mut comps = Path::new(seg).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

fn extract_date_prefix(file_name: &str) -> String {
    let parts: Vec<&str> = file_name.split('-').collect();
    if parts.len() >= 3
        && parts[0].len() == 4
        && parts[1].len() == 2
        && parts[2].len() == 2
        && parts[0].bytes().all(|b| b.is_ascii_digit())
        && parts[1].bytes().all(|b| b.is_ascii_digit())
        && parts[2].bytes().all(|b| b.is_ascii_digit())
    {
        return format!("{}-{}-{}", parts[0], parts[1], parts[2]);
    }
    "2026-01-01".to_string()
}

/// Formats `YYYY-MM-DD` as `"Oct 15, 2026"` for blog templates.
pub fn format_human_date(ymd: &str) -> String {
    if let Ok(date) = NaiveDate::parse_from_str(ymd, "%Y-%m-%d") {
        return date.format("%b %d, %Y").to_string();
    }
    ymd.to_string()
}

fn strip_leading_markdown_title(raw: &str) -> String {
    let mut lines = raw.lines();
    let Some(first) = lines.next() else {
        return String::new();
    };
    if first.trim_start().starts_with('#') {
        lines
            .collect::<Vec<_>>()
            .join("\n")
            .trim_start()
            .to_string()
    } else {
        raw.to_string()
    }
}

fn read_validation_metadata(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return (None, None);
    };
    let Ok(parsed) = serde_json::from_str::<RawValidationJson>(&raw) else {
        return (None, None);
    };
    let formatted_date = parsed
        .validated_at
        .as_deref()
        .and_then(|iso| get_utc_day(iso).map(|d| format_human_date(&d)));
    (parsed.status, formatted_date)
}

fn git_rev_parse_head(git: &Path, repo: &Path) -> Option<String> {
    let out = Command::new(git)
        .args(["-C", &repo.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn git_diff_names(git: &Path, repo: &Path, from: &str, to: &str) -> Vec<String> {
    let out = Command::new(git)
        .args([
            "-C",
            &repo.to_string_lossy(),
            "diff",
            "--name-only",
            &format!("{from}..{to}"),
            "--",
            "posts",
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn git_log_range(git: &Path, repo: &Path, from: &str, to: &str) -> Option<Vec<BlogHistoryCommit>> {
    let out = Command::new(git)
        .args([
            "-C",
            &repo.to_string_lossy(),
            "log",
            "--format=COMMIT_START%x1f%an%x1f%ae%x1f%cI",
            "--name-only",
            &format!("{from}..{to}"),
            "--",
            "posts",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(parse_git_commit_log(&String::from_utf8_lossy(&out.stdout)))
}

/// Converts a `BlogPost` or `BlogPostHeader` list into JSON for Minijinja templates.
pub fn serialize_for_template<T: Serialize>(val: &T) -> Value {
    serde_json::to_value(val).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn blog_tag_slugifier_matches_ts_spec() {
        assert_eq!(blog_tag_slug("CI/CD"), "ci-cd");
        assert_eq!(blog_tag_slug("ＣＩ/ＣＤ"), "ci-cd");
        assert_eq!(blog_tag_slug("C++"), "c-plus-plus");
        assert_eq!(blog_tag_slug("C#"), "c-sharp");
        assert_eq!(blog_tag_slug("Q&A"), "q-and-a");
        assert_eq!(blog_tag_slug("Lambda@Edge"), "lambda-at-edge");
        assert_eq!(blog_tag_slug("Let's Encrypt"), "lets-encrypt");
        assert_eq!(blog_tag_slug("Let\u{2019}s Encrypt"), "lets-encrypt");
        assert_eq!(blog_tag_slug("\u{26A0}\u{FE0F} Alerts"), "alerts");
        assert_eq!(blog_tag_slug(".."), "");
        assert_eq!(blog_tag_slug("::"), "");
        assert_eq!(blog_tag_page_path("ci-cd"), "/blog/tag/ci-cd");
        assert_eq!(blog_tag_feed_path("ci-cd"), "/blog/tag/ci-cd/rss.xml");
        assert_eq!(
            blog_tag_page_path_of_tag("C++"),
            Some("/blog/tag/c-plus-plus".to_string())
        );
        assert_eq!(blog_tag_page_path_of_tag("::"), None);
    }

    #[test]
    fn blog_pagination_and_content_negotiation_cover_all_edges() {
        assert_eq!(
            resolve_blog_page_request(None, 0, true),
            BlogPageRequest::Page {
                page: 1,
                total_pages: 1
            }
        );
        assert_eq!(
            resolve_blog_page_request(None, 0, false),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=2"), 60, true),
            BlogPageRequest::Page {
                page: 2,
                total_pages: 3
            }
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=1"), 60, true),
            BlogPageRequest::Redirect { page: 1 }
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=02"), 60, true),
            BlogPageRequest::Redirect { page: 2 }
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=2&pageSize=10"), 60, true),
            BlogPageRequest::Redirect { page: 2 }
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=abc"), 60, true),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=0"), 60, true),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=1&page=2"), 60, true),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=99"), 60, true),
            BlogPageRequest::NotFound
        );

        assert_eq!(
            blog_pagination_redirect_path("/blog", 1, Some("page=1&utm_source=x&pageSize=50")),
            "/blog?utm_source=x"
        );
        assert_eq!(
            blog_pagination_redirect_path("/blog", 2, Some("page=02&gclid=abc")),
            "/blog?page=2&gclid=abc"
        );
        assert_eq!(blog_pagination_redirect_path("/blog", 1, None), "/blog");
        assert_eq!(blog_page_slice(&[1, 2, 3], 1), vec![1, 2, 3]);
        assert!(blog_page_slice(&[1, 2, 3], 2).is_empty());

        // Accept negotiation
        assert!(!client_prefers_markdown(None));
        assert!(!client_prefers_markdown(Some("text/html, */*;q=0.8")));
        assert!(!client_prefers_markdown(Some("*/*")));
        assert!(client_prefers_markdown(Some(
            "text/markdown, text/html;q=0.5"
        )));
        assert!(client_prefers_markdown(Some("text/markdown")));
        assert!(!client_prefers_markdown(Some("text/markdown;q=0")));
    }

    #[test]
    fn blog_store_history_related_posts_and_markdown_work_end_to_end(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let blog_root = dir.path().join("blog");
        let hist_root = dir.path().join("blog-history");
        std::fs::create_dir_all(blog_root.join("posts/2026-10-01-rust-otel"))?;
        std::fs::create_dir_all(blog_root.join("posts/2026-10-02-typha-deep-dive"))?;
        std::fs::create_dir_all(blog_root.join("posts/2026-10-03-typha-tuning"))?;
        std::fs::create_dir_all(&hist_root)?;

        let blogs_json = serde_json::to_string(&serde_json::json!([
            {
                "post": "2026-10-01-rust-otel",
                "title": "Rust OpenTelemetry",
                "description": "Tracing in Rust",
                "tags": ["Rust", "OpenTelemetry"],
                "authorGitHubUsername": "alice"
            },
            {
                "post": "2026-10-02-typha-deep-dive",
                "title": "Typha Deep Dive",
                "description": "Calico Typha",
                "tags": ["Kubernetes", "Typha"],
                "authorGitHubUsername": "bob"
            },
            {
                "post": "2026-10-03-typha-tuning",
                "title": "Typha Tuning",
                "description": "Scaling Typha",
                "tags": ["Kubernetes", "Typha", "CI/CD"],
                "authorGitHubUsername": "alice"
            }
        ]))?;
        std::fs::write(blog_root.join("Blogs.json"), blogs_json)?;
        let authors_json = serde_json::to_string(&serde_json::json!({
            "alice": {
                "name": "Alice Dev",
                "githubUrl": "https://github.com/alice",
                "profileImageUrl": "https://avatars.githubusercontent.com/alice",
                "bio": "Systems engineer"
            }
        }))?;
        std::fs::write(blog_root.join("Authors.json"), authors_json)?;
        std::fs::write(blog_root.join("Tags.md"), "# Tags\n- Rust\n- Kubernetes\n")?;
        std::fs::write(
            blog_root.join("posts/2026-10-03-typha-tuning/README.md"),
            "# Typha Tuning\n\nBody with **bold** and `code`.\n",
        )?;
        std::fs::write(
            blog_root.join("posts/2026-10-03-typha-tuning/validation.json"),
            r#"{"status":"validated","validatedAt":"2026-10-05T12:00:00Z"}"#,
        )?;
        std::fs::write(
            blog_root.join("posts/2026-10-03-typha-tuning/validation-summary.md"),
            "## Checks\n- [x] Verified\n",
        )?;
        std::fs::write(
            blog_root.join("posts/2026-10-03-typha-tuning/diagram.png"),
            b"PNGDATA",
        )?;

        // Write shipped history log.gz with 2 commits on 2026-10-03-typha-tuning README
        std::fs::write(hist_root.join("commit"), "a".repeat(40))?;
        let raw_log = concat!(
            "COMMIT_START\x1fBob Maintainer\x1f123+bobdev@users.noreply.github.com\x1f2026-10-10T09:00:00Z\n",
            "posts/2026-10-03-typha-tuning/README.md\n",
            "COMMIT_START\x1fgithub-actions[bot]\x1f41898282+github-actions[bot]@users.noreply.github.com\x1f2026-10-04T09:00:00Z\n",
            "posts/2026-10-03-typha-tuning/README.md\n"
        );
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(raw_log.as_bytes())?;
        std::fs::write(hist_root.join("log.gz"), gz.finish()?)?;

        let store = BlogStore::new(blog_root, Some(hist_root), "https://oneuptime.com".into());
        assert!(store.load_shipped_history()?);

        // Newest-first list + tag lookup
        let list = store.post_list(None);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].file_name, "2026-10-03-typha-tuning");
        assert_eq!(store.post_list(Some("ci-cd")).len(), 1);
        assert_eq!(store.featured_tags(), vec!["Rust", "Kubernetes"]);
        assert_eq!(store.recent_blog_links().len(), 3);

        let (tag_exact, is_addr) = store.find_tag("ci-cd").ok_or("expected ci-cd")?;
        assert!(is_addr);
        assert_eq!(tag_exact.name, "CI/CD");
        let (tag_alias, is_addr_alias) = store.find_tag("CI/CD").ok_or("expected alias")?;
        assert!(!is_addr_alias);
        assert_eq!(tag_alias.slug, "ci-cd");
        assert!(store.find_tag("nonexistent").is_none());

        // IDF-weighted related posts
        let related = store.related_posts("2026-10-03-typha-tuning");
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].file_name, "2026-10-02-typha-deep-dive");

        // Full post load with contributors, validation metadata, updated date & markdown
        let post = store
            .get_blog_post("2026-10-03-typha-tuning")
            .ok_or("expected post")?;
        assert_eq!(post.updated_date.as_deref(), Some("2026-10-10"));
        assert_eq!(post.validation_status.as_deref(), Some("validated"));
        assert_eq!(post.contributors.len(), 2);
        assert!(post.html_body.contains("<strong>bold</strong>"));
        let md_out = render_blog_post_markdown(&post);
        assert!(md_out.contains("# Typha Tuning"));
        assert!(md_out.contains("- Updated: 2026-10-10"));
        assert!(md_out
            .contains("- Canonical: https://oneuptime.com/blog/post/2026-10-03-typha-tuning/view"));

        // Validation summary & post asset safety
        let vs = store
            .get_validation_summary_html("2026-10-03-typha-tuning")
            .ok_or("expected validation summary")?;
        assert!(vs.contains("Verified"));
        assert!(store
            .resolve_post_asset("2026-10-03-typha-tuning", "diagram.png")
            .is_some());
        assert!(store.resolve_post_asset("..", "etc/passwd").is_none());

        store.clear_caches_after_pull();
        assert_eq!(store.post_list(None).len(), 3);

        // Additional edge branches: BlogPostHistory multi-commit updates, non-GitHub authors,
        // missing shipped history, invalid hash, bad gzip, non-title README, fallback author
        let mut hist = BlogPostHistory::new();
        hist.add_commits(
            &[
                BlogHistoryCommit {
                    author_name: "New Name".into(),
                    author_email: "dev@example.com".into(),
                    committed_at: "2026-10-12T00:00:00Z".into(),
                    files: vec![
                        "README.md".into(),
                        "posts/".into(),
                        "posts/p1/README.md".into(),
                        "posts/p1/img.png".into(),
                    ],
                },
                BlogHistoryCommit {
                    author_name: "Old Name".into(),
                    author_email: "dev@example.com".into(),
                    committed_at: "2026-10-01T00:00:00Z".into(),
                    files: vec!["posts/p1/README.md".into()],
                },
                BlogHistoryCommit {
                    author_name: String::new(),
                    author_email: String::new(),
                    committed_at: "bad-date".into(),
                    files: vec!["posts/p1/other.md".into()],
                },
            ],
            &"b".repeat(40),
        );
        let contribs = hist.contributors_of("p1");
        assert_eq!(contribs.len(), 1);
        assert_eq!(contribs[0].name, "New Name");
        assert_eq!(hist.updated_date_of("p1").as_deref(), Some("2026-10-12"));
        assert!(hist.updated_date_of("missing").is_none());
        assert!(hist.contributors_of("missing").is_empty());

        let missing_hist = dir.path().join("no-history");
        assert!(read_shipped_blog_history(&missing_hist)?.is_none());
        let bad_hash_dir = dir.path().join("bad-hash");
        std::fs::create_dir_all(&bad_hash_dir)?;
        std::fs::write(bad_hash_dir.join("commit"), "not-a-hash")?;
        assert!(read_shipped_blog_history(&bad_hash_dir).is_err());
        let bad_gz_dir = dir.path().join("bad-gz");
        std::fs::create_dir_all(&bad_gz_dir)?;
        std::fs::write(bad_gz_dir.join("commit"), "c".repeat(40))?;
        std::fs::write(bad_gz_dir.join("log.gz"), b"not-gzip")?;
        assert!(read_shipped_blog_history(&bad_gz_dir).is_err());

        assert_eq!(extract_date_prefix("no-date-slug"), "2026-01-01");
        assert_eq!(format_human_date("not-a-date"), "not-a-date");
        assert_eq!(strip_leading_markdown_title("plain text"), "plain text");
        assert_eq!(strip_leading_markdown_title(""), "");
        assert!(store.get_blog_post("../escape").is_none());
        assert!(store.get_validation_summary_html("../escape").is_none());
        assert!(store.related_posts("nonexistent").is_empty());

        // Real local git pull + diff + IndexNow sync test
        let git_dir = tempdir()?;
        let bare = git_dir.path().join("remote.git");
        let seed = git_dir.path().join("seed");
        let work = git_dir.path().join("work");
        assert!(Command::new("git")
            .args(["init", "--bare", &bare.to_string_lossy()])
            .status()?
            .success());
        assert!(Command::new("git")
            .args(["clone", &bare.to_string_lossy(), &seed.to_string_lossy()])
            .status()?
            .success());
        for (k, v) in [
            ("user.name", "Test User"),
            ("user.email", "test@example.com"),
        ] {
            assert!(Command::new("git")
                .args(["-C", &seed.to_string_lossy(), "config", k, v])
                .status()?
                .success());
        }
        std::fs::create_dir_all(seed.join("posts/2026-10-01-a"))?;
        std::fs::write(seed.join("posts/2026-10-01-a/README.md"), "# A\nBody")?;
        assert!(Command::new("git")
            .args(["-C", &seed.to_string_lossy(), "add", "."])
            .status()?
            .success());
        assert!(Command::new("git")
            .args(["-C", &seed.to_string_lossy(), "commit", "-m", "init"])
            .status()?
            .success());
        assert!(Command::new("git")
            .args(["-C", &seed.to_string_lossy(), "push"])
            .status()?
            .success());
        assert!(Command::new("git")
            .args(["clone", &bare.to_string_lossy(), &work.to_string_lossy()])
            .status()?
            .success());

        // Push a second commit touching posts/2026-10-02-b/README.md
        std::fs::create_dir_all(seed.join("posts/2026-10-02-b"))?;
        std::fs::write(seed.join("posts/2026-10-02-b/README.md"), "# B\nNew post")?;
        assert!(Command::new("git")
            .args(["-C", &seed.to_string_lossy(), "add", "."])
            .status()?
            .success());
        assert!(Command::new("git")
            .args(["-C", &seed.to_string_lossy(), "commit", "-m", "add b"])
            .status()?
            .success());
        assert!(Command::new("git")
            .args(["-C", &seed.to_string_lossy(), "push"])
            .status()?
            .success());

        let rt = tokio::runtime::Runtime::new()?;
        let git_store = BlogStore::new(work, None, "https://oneuptime.com".into());
        let ok_indexnow: IndexNowSender = Box::new(|_| Box::pin(async { Ok(200) }));
        let notified = rt.block_on(git_store.sync_from_git("oneuptime.com", Some(&ok_indexnow)))?;
        assert_eq!(notified, 1);
        // Second sync with no new commits notifies 0; non-git dir returns Err cleanly
        assert_eq!(
            rt.block_on(git_store.sync_from_git("oneuptime.com", Some(&ok_indexnow)))?,
            0
        );
        let non_git = tempdir()?;
        let non_git_store = BlogStore::new(
            non_git.path().to_path_buf(),
            None,
            "https://oneuptime.com".into(),
        );
        assert!(rt
            .block_on(non_git_store.sync_from_git("oneuptime.com", Some(&ok_indexnow)))
            .is_err());
        assert!(non_git_store.featured_tags().is_empty());

        // Fallback author profile when Authors.json has no entry (bob) + contributor tie-breaking
        std::fs::write(
            dir.path()
                .join("blog/posts/2026-10-02-typha-deep-dive/README.md"),
            "# Typha Deep Dive\n\nContent\n",
        )?;
        let bob_post = store
            .get_blog_post("2026-10-02-typha-deep-dive")
            .ok_or("expected bob post")?;
        assert_eq!(
            bob_post.author.as_ref().map(|a| a.username.as_str()),
            Some("bob")
        );
        // Cached hit on get_blog_post
        assert_eq!(
            store
                .get_blog_post("2026-10-02-typha-deep-dive")
                .map(|p| p.title),
            Some(bob_post.title)
        );
        // History tie-breaking between 2 distinct contributors & repeated contributor update
        hist.add_commits(
            &[
                BlogHistoryCommit {
                    author_name: "Second Dev".into(),
                    author_email: "second@example.com".into(),
                    committed_at: "2026-10-13T00:00:00Z".into(),
                    files: vec!["posts/p1/README.md".into()],
                },
                BlogHistoryCommit {
                    author_name: "Second Dev Updated".into(),
                    author_email: "second@example.com".into(),
                    committed_at: "2026-10-14T00:00:00Z".into(),
                    files: vec!["posts/p1/README.md".into()],
                },
            ],
            &"d".repeat(40),
        );
        assert_eq!(hist.contributors_of("p1").len(), 2);

        // Additional blog pagination, Accept negotiation, and percent-decode edge cases
        assert_eq!(
            resolve_blog_page_request(Some("page=abc&other=1"), 30, false),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=99999999999999999999999999999"), 30, false),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=1&page=2"), 30, false),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            resolve_blog_page_request(Some("page=0"), 30, false),
            BlogPageRequest::NotFound
        );
        assert_eq!(
            blog_pagination_redirect_path("/blog", 1, Some("page=1&&utm=1")),
            "/blog?utm=1"
        );
        assert_eq!(decode_query_key_name("%FF"), "%FF");
        assert_eq!(
            updated_date_after_publishing(Some("2026-10-01"), "2026-10-05"),
            None
        );
        assert!(!is_safe_segment(""));
        assert!(!is_safe_segment("bad/tag"));
        assert!(blog_tag_page_path_of_tag("   ").is_none());
        assert!(!client_prefers_markdown(Some(
            "text/markdown;foo;level=1;q=0.9, text/html;q=bad, */*;q=0.1"
        )));
        assert!(client_prefers_markdown(Some(
            "text/markdown;level=1;q=0.9, text/html;q=0.5, */*;q=0.1"
        )));
        assert!(!client_prefers_markdown(Some(
            "text/html;q=0.9, text/markdown;q=0.5"
        )));
        assert!(!client_prefers_markdown(Some("image/png")));
        assert_eq!(decode_query_key_name("bad%ZZhex"), "bad%ZZhex");
        assert!(get_post_of_readme("other/path.md").is_none());
        assert!(get_post_of_readme("posts/onlyone").is_none());
        assert!(get_post_of_readme("posts//README.md").is_none());

        // History edge cases: older README day after newer, equal timestamp tie-break,
        // single-commit updated_date_of -> None, empty git author name with GitHub noreply email
        let mut h2 = BlogPostHistory::new();
        h2.add_commits(
            &[
                BlogHistoryCommit {
                    author_name: "".into(),
                    author_email: "99+ghonly@users.noreply.github.com".into(),
                    committed_at: "2026-10-20T00:00:00Z".into(),
                    files: vec!["posts/tie/README.md".into()],
                },
                BlogHistoryCommit {
                    author_name: "Tie Two".into(),
                    author_email: "tie2@example.com".into(),
                    committed_at: "2026-10-20T00:00:00Z".into(),
                    files: vec!["posts/tie/README.md".into()],
                },
                BlogHistoryCommit {
                    author_name: "Earlier Day".into(),
                    author_email: "earlier@example.com".into(),
                    committed_at: "2026-10-18T00:00:00Z".into(),
                    files: vec!["posts/tie/README.md".into()],
                },
                BlogHistoryCommit {
                    author_name: "Solo".into(),
                    author_email: "solo@example.com".into(),
                    committed_at: "2026-10-10T00:00:00Z".into(),
                    files: vec!["posts/solo/README.md".into()],
                },
            ],
            &"e".repeat(40),
        );
        assert_eq!(h2.contributors_of("tie").len(), 3);
        assert_eq!(h2.updated_date_of("solo"), None);
        // parse_git_commit_log with leading orphan line and empty input
        assert!(parse_git_commit_log("orphan/file.md\n").is_empty());
        assert!(parse_git_commit_log("").is_empty());

        // RelatedPostsIndex with duplicate/empty tags & 3 posts sharing tags (triggers sort comparator)
        let mk_hdr = |name: &str, tags: Vec<&str>| BlogPostHeader {
            title: name.into(),
            description: "d".into(),
            file_name: name.into(),
            tags: tags.into_iter().map(ToString::to_string).collect(),
            post_date: "2026-10-01".into(),
            formatted_post_date: "Oct 1, 2026".into(),
            blog_url: format!("/blog/post/{name}/view"),
            author_git_hub_username: String::new(),
            contributors: vec![],
        };
        let rel_posts = vec![
            mk_hdr("p1", vec!["Rust", "rust", "!!!", "Otel"]),
            mk_hdr("p2", vec!["Rust", "Otel"]),
            mk_hdr("p3", vec!["Rust", "Otel"]),
            mk_hdr("p4", vec!["Go"]),
        ];
        let rel_idx = RelatedPostsIndex::build(&rel_posts);
        assert_eq!(rel_idx.find_related(&rel_posts, "p1", 3).len(), 2);
        // build_tag_index with empty tag and competing casing
        let tag_idx = build_tag_index(&rel_posts);
        assert!(tag_idx.contains_key("rust"));

        // render_blog_post_markdown without author or tags
        let bare_post = BlogPost {
            title: "Bare".into(),
            description: "Desc".into(),
            file_name: "bare".into(),
            tags: vec![],
            post_date: "2026-10-01".into(),
            formatted_post_date: "Oct 1, 2026".into(),
            updated_date: None,
            formatted_updated_date: None,
            blog_url: "https://oneuptime.com/blog/post/bare/view".into(),
            social_media_image_url: String::new(),
            author: None,
            contributors: vec![],
            html_body: String::new(),
            markdown_body: "Body".into(),
            validation_status: None,
            validation_date: None,
        };
        let bare_md = render_blog_post_markdown(&bare_post);
        assert!(bare_md.contains("Bare"));
        assert!(!bare_md.contains("- Author:"));

        // read_shipped_blog_history error branches (directory as commit, missing log.gz)
        let bad_hist_dir = tempdir()?;
        std::fs::create_dir(bad_hist_dir.path().join("commit"))?;
        assert!(read_shipped_blog_history(bad_hist_dir.path()).is_err());
        let bad_hist_dir2 = tempdir()?;
        std::fs::write(bad_hist_dir2.path().join("commit"), "a".repeat(40))?;
        assert!(read_shipped_blog_history(bad_hist_dir2.path()).is_err());

        // BlogStore with no history root, empty-field author fallback, invalid validation.json, non-git helpers
        let no_hist_dir = tempdir()?;
        std::fs::write(
            no_hist_dir.path().join("Blogs.json"),
            r#"[{"post":"2026-10-01-bare","title":"Bare","description":"D","tags":["Rust"],"authorGitHubUsername":"minimal"},{"post":"2026-10-02-noauth","title":"NoAuth","description":"D","tags":["Rust"],"authorGitHubUsername":""}]"#,
        )?;
        std::fs::write(
            no_hist_dir.path().join("Authors.json"),
            r#"{"minimal":{"githubUsername":"minimal","name":"","githubUrl":"","profileImageUrl":""}}"#,
        )?;
        std::fs::create_dir_all(no_hist_dir.path().join("posts/2026-10-01-bare"))?;
        std::fs::write(
            no_hist_dir.path().join("posts/2026-10-01-bare/README.md"),
            "# Bare\nHello",
        )?;
        std::fs::write(
            no_hist_dir
                .path()
                .join("posts/2026-10-01-bare/validation.json"),
            "{not valid json",
        )?;
        std::fs::create_dir_all(no_hist_dir.path().join("posts/2026-10-02-noauth"))?;
        std::fs::write(
            no_hist_dir.path().join("posts/2026-10-02-noauth/README.md"),
            "# NoAuth\nHello",
        )?;
        let no_hist_store = BlogStore::new(
            no_hist_dir.path().to_path_buf(),
            None,
            "https://oneuptime.com".into(),
        );
        assert!(!no_hist_store.load_shipped_history()?);
        let min_post = no_hist_store
            .get_blog_post("2026-10-01-bare")
            .ok_or("min_post")?;
        assert_eq!(
            min_post.author.as_ref().map(|a| a.name.as_str()),
            Some("minimal")
        );
        assert!(no_hist_store.get_blog_post("2026-10-02-noauth").is_some());
        // History root pointing to empty dir returns Ok(false) (covers 821-822)
        let empty_hist_dir = tempdir()?;
        let empty_hist_store = BlogStore::new(
            no_hist_dir.path().to_path_buf(),
            Some(empty_hist_dir.path().to_path_buf()),
            "https://oneuptime.com".into(),
        );
        assert!(!empty_hist_store.load_shipped_history()?);
        // Duplicate git contributor matching post author name is deduplicated (line 1169)
        no_hist_store.cache.write().history.add_commits(
            &[BlogHistoryCommit {
                author_name: "minimal".into(),
                author_email: "minimal@example.com".into(),
                committed_at: "2026-10-15T00:00:00Z".into(),
                files: vec!["posts/2026-10-01-bare/README.md".into()],
            }],
            &"f".repeat(40),
        );
        no_hist_store.clear_caches_after_pull();
        assert!(no_hist_store.get_blog_post("2026-10-01-bare").is_some());
        assert!(git_diff_names(Path::new("git"), no_hist_dir.path(), "HEAD", "HEAD").is_empty());
        assert!(git_log_range(Path::new("git"), no_hist_dir.path(), "HEAD", "HEAD").is_none());
        Ok(())
    }

    fn header(name: &str, tags: &[&str]) -> BlogPostHeader {
        BlogPostHeader {
            title: name.into(),
            description: String::new(),
            file_name: name.into(),
            tags: tags.iter().map(ToString::to_string).collect(),
            post_date: "2026-10-01".into(),
            formatted_post_date: "Oct 1, 2026".into(),
            blog_url: format!("/blog/post/{name}/view"),
            author_git_hub_username: String::new(),
            contributors: vec![],
        }
    }

    #[test]
    fn tag_name_is_the_most_used_spelling_and_the_newest_on_a_tie() {
        // Newest first, as `ensure_posts_loaded` lists them.
        let posts = [
            header("p1", &["kubernetes", "OTel"]),
            header("p2", &["Kubernetes", "otel"]),
            header("p3", &["otel"]),
        ];
        let index = build_tag_index(&posts);
        let name_of = |slug: &str| index.get(slug).map(|t| t.name.clone());
        assert_eq!(name_of("kubernetes").as_deref(), Some("kubernetes"));
        assert_eq!(name_of("otel").as_deref(), Some("otel"));
        assert_eq!(index.len(), 2);
    }

    #[test]
    fn related_posts_weigh_each_distinct_tag_once() {
        let posts = [
            header("a", &["Rust", "rust", "Otel"]),
            header("b", &["Rust"]),
            header("c", &["Otel", "Go"]),
            header("d", &["Go"]),
            header("e", &["Zig"]),
        ];
        let index = RelatedPostsIndex::build(&posts);
        let names = |file: &str| -> Vec<String> {
            index
                .find_related(&posts, file, 5)
                .into_iter()
                .map(|p| p.file_name)
                .collect()
        };
        // `a` shares one tag with `b` and one with `c`, equally rare: newer first.
        assert_eq!(names("a"), ["b", "c"]);
        assert_eq!(names("c"), ["a", "d"]);
        assert!(names("e").is_empty());
        assert!(names("missing").is_empty());
    }

    #[test]
    fn duplicate_accept_ranges_count_at_their_highest_quality() {
        assert!(client_prefers_markdown(Some(
            "text/markdown;q=0.4, text/html;q=0.5, text/markdown;q=0.9"
        )));
        assert!(!client_prefers_markdown(Some(
            "text/html;q=0.1, text/markdown;q=0.5, text/html;q=0.6"
        )));
        assert!(!client_prefers_markdown(Some(
            "*/*;q=0.1, text/markdown;q=0.5, text/*;q=0.6"
        )));
    }

    #[test]
    fn readme_commits_with_unreadable_dates_count_but_set_no_day() {
        let readme_commit = |post: &str, committed_at: &str| BlogHistoryCommit {
            author_name: "Dev".into(),
            author_email: "dev@example.com".into(),
            committed_at: committed_at.into(),
            files: vec![format!("posts/{post}/README.md")],
        };
        let mut hist = BlogPostHistory::new();
        hist.add_commits(
            &[
                readme_commit("dated", "not-a-date"),
                readme_commit("dated", "2026-10-05T10:00:00Z"),
                readme_commit("undated", "not-a-date"),
                readme_commit("undated", ""),
            ],
            &"a".repeat(40),
        );
        assert_eq!(hist.updated_date_of("dated").as_deref(), Some("2026-10-05"));
        assert_eq!(hist.updated_date_of("undated"), None);
    }

    /// A bare remote with one post, a checkout of it, and a second post pushed after the
    /// checkout was made: pulling in the checkout brings `posts/2026-10-02-b/README.md`.
    struct GitBlogFixture {
        dir: tempfile::TempDir,
        work: PathBuf,
    }

    fn git(cwd: &Path, args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "ada@example.com")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "ada@example.com")
            .output()?;
        assert!(out.status.success(), "git {args:?}: {out:?}");
        Ok(())
    }

    fn git_blog_fixture() -> Result<GitBlogFixture, Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let seed = dir.path().join("seed");
        let work = dir.path().join("work");
        git(
            dir.path(),
            &["init", "-q", "--bare", "-b", "main", "remote.git"],
        )?;
        git(dir.path(), &["clone", "-q", "remote.git", "seed"])?;
        std::fs::create_dir_all(seed.join("posts/2026-10-01-a"))?;
        std::fs::write(seed.join("posts/2026-10-01-a/README.md"), "# A\nBody")?;
        git(&seed, &["add", "-A"])?;
        git(&seed, &["commit", "-q", "--no-verify", "-m", "a"])?;
        git(&seed, &["push", "-q", "origin", "HEAD:main"])?;
        git(dir.path(), &["clone", "-q", "remote.git", "work"])?;
        std::fs::create_dir_all(seed.join("posts/2026-10-02-b"))?;
        std::fs::write(seed.join("posts/2026-10-02-b/README.md"), "# B\nNew")?;
        git(&seed, &["add", "-A"])?;
        git(&seed, &["commit", "-q", "--no-verify", "-m", "b"])?;
        git(&seed, &["push", "-q", "origin", "HEAD:main"])?;
        Ok(GitBlogFixture { dir, work })
    }

    /// An IndexNow sender that accepts everything and counts the URLs it was given.
    fn counting_indexnow() -> (
        IndexNowSender,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let urls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = urls.clone();
        let sender: IndexNowSender = Box::new(move |req| {
            seen.fetch_add(req.url_list.len(), std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(200) })
        });
        (sender, urls)
    }

    #[tokio::test]
    async fn sync_reports_a_git_that_cannot_be_started() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = git_blog_fixture()?;
        let missing = fixture.work.join("no-such-git");
        let store = BlogStore::new(fixture.work.clone(), None, "https://oneuptime.com".into())
            .with_git_program(&missing);
        let err = store
            .sync_from_git("oneuptime.com", None)
            .await
            .err()
            .ok_or("sync succeeded without git")?;
        assert!(err.starts_with("failed to spawn git pull:"), "{err}");
        Ok(())
    }

    /// Writes an executable script from another process. Written from here, the file would be
    /// open for writing in this process for a moment, and a child another test thread forked
    /// then would hold it open until it execs, failing any run of it with "Text file busy".
    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        let written = std::process::Command::new("/bin/sh")
            .args(["-c", r#"printf '%s' "$1" > "$0""#])
            .arg(path)
            .arg(body)
            .status()?;
        assert!(written.success(), "could not write {}", path.display());
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sync_still_notifies_indexnow_when_the_pulled_history_cannot_be_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let fixture = git_blog_fixture()?;
        let bin = tempdir()?;
        let wrapper = bin.path().join("git-without-log");
        // Every git command but `log` (`-C <repo> log ...`) goes to the real git.
        write_script(
            &wrapper,
            "#!/bin/sh\n[ \"$3\" = log ] && exit 1\nexec git \"$@\"\n",
        )?;
        let store = BlogStore::new(fixture.work.clone(), None, "https://oneuptime.com".into())
            .with_git_program(&wrapper);
        let (sender, urls) = counting_indexnow();

        let accepted = store.sync_from_git("oneuptime.com", Some(&sender)).await?;

        assert_eq!(accepted, 1);
        assert_eq!(urls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(fixture.work.join("posts/2026-10-02-b/README.md").is_file());
        let history = &store.cache.read().history;
        assert_eq!(history.commits_read, 0);
        assert!(history.contributors_of("2026-10-02-b").is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn sync_reads_pulled_history_and_notifies_indexnow(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let fixture = git_blog_fixture()?;
        let store = BlogStore::new(fixture.work.clone(), None, "https://oneuptime.com".into());
        let (sender, urls) = counting_indexnow();

        assert_eq!(
            store.sync_from_git("oneuptime.com", Some(&sender)).await?,
            1
        );

        assert_eq!(urls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let history = &store.cache.read().history;
        assert_eq!(history.commits_read, 1);
        let names: Vec<String> = history
            .contributors_of("2026-10-02-b")
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["Ada"]);
        Ok(())
    }

    #[tokio::test]
    async fn first_pull_into_an_empty_checkout_sends_no_indexnow_notice(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let fixture = git_blog_fixture()?;
        let root = fixture.dir.path();
        let empty = root.join("empty");
        git(root, &["init", "-q", "-b", "main", "empty"])?;
        git(&empty, &["remote", "add", "origin", "../remote.git"])?;
        git(&empty, &["config", "branch.main.remote", "origin"])?;
        git(&empty, &["config", "branch.main.merge", "refs/heads/main"])?;
        let store = BlogStore::new(empty.clone(), None, "https://oneuptime.com".into());
        let (sender, urls) = counting_indexnow();

        // Like `UpdateBlog.ts`: with no commit before the pull there is nothing to diff.
        assert_eq!(
            store.sync_from_git("oneuptime.com", Some(&sender)).await?,
            0
        );

        assert!(empty.join("posts/2026-10-02-b/README.md").is_file());
        assert_eq!(urls.load(std::sync::atomic::Ordering::SeqCst), 0);
        Ok(())
    }
}
