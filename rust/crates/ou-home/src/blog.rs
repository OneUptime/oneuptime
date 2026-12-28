//! Complete blog sync & rendering engine (`BlogAPI.ts`, `BlogPost.ts`, `BlogTag.ts`,
//! `BlogPagination.ts`, `BlogRelatedPosts.ts`, `BlogPostHistory.ts`, `ShippedBlogHistory.ts`,
//! `BlogPostUpdatedDate.ts`, `Jobs/UpdateBlog.ts`, `#13773`).

use crate::accept::preferred_media_type;
use crate::assets::{notify_indexnow_of_changed_posts, IndexNowSender};
use crate::blog_markdown::{render_blog_markdown_to_html, render_blog_validation_markdown_to_html};
use crate::catalog::{blog_posts_by_topic, BlogTopicPosts};
use crate::js;
use crate::templates::encode_uri_component;
use chrono::{DateTime, NaiveDate};
use flate2::read::MultiGzDecoder;
use md5::{Digest, Md5};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
#[cfg(test)]
use std::process::Command;
use std::time::Duration;
use tokio::process::Command as AsyncCommand;
use unicode_normalization::UnicodeNormalization;

const GIT_SYNC_TIMEOUT: Duration = Duration::from_secs(60);
const GIT_READ_TIMEOUT: Duration = Duration::from_secs(15);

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

/// Canonical page path `/blog/tag/<slug>` for a pre-normalized tag slug.
pub fn blog_tag_page_path(slug: &str) -> String {
    format!("/blog/tag/{}", encode_uri_component(slug))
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

/// A commit's author as Node's `BlogPost.resolveContributor` reads one, with the key the
/// history counts their commits by: `None` for a bot, or for no email to know them by; a
/// GitHub user by their noreply email; anyone else by their email's Gravatar.
fn resolve_git_author(raw_name: &str, raw_email: &str) -> Option<(String, BlogPostContributor)> {
    let name = js::trim(raw_name);
    let email = js::trim(raw_email).to_lowercase();
    // `/\[bot\]/i`, `/github-actions/i`, `/dependabot/i`, `/web-flow/i`, `/actions-user/i`.
    let lower_name = name.to_ascii_lowercase();
    let bot = [
        "[bot]",
        "github-actions",
        "dependabot",
        "web-flow",
        "actions-user",
    ]
    .iter()
    .any(|pattern| lower_name.contains(pattern) || email.contains(pattern));
    if bot {
        return None;
    }
    let shown = |fallback: &str| {
        if name.is_empty() {
            fallback.to_string()
        } else {
            name.to_string()
        }
    };
    if let Some(username) = github_noreply_username(&email) {
        return Some((
            format!("gh:{username}"),
            BlogPostContributor {
                username: Some(username.to_string()),
                name: shown(username),
                profile_image_url: format!("https://avatars.githubusercontent.com/{username}?s=64"),
                github_url: Some(format!("https://github.com/{username}")),
            },
        ));
    }
    if email.is_empty() || email == "noreply@github.com" {
        return None;
    }
    let hash = hex::encode(Md5::digest(email.as_bytes()));
    Some((
        format!("em:{email}"),
        BlogPostContributor {
            username: None,
            name: shown(&email),
            profile_image_url: format!("https://www.gravatar.com/avatar/{hash}?d=identicon&s=64"),
            github_url: None,
        },
    ))
}

/// The username of a GitHub noreply email (already lower case), as
/// `/^(?:\d+\+)?([a-z0-9](?:[a-z0-9-]*[a-z0-9])?)@users\.noreply\.github\.com$/` reads it.
fn github_noreply_username(email: &str) -> Option<&str> {
    let local = email.strip_suffix("@users.noreply.github.com")?;
    let letter_or_digit = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let is_username = |user: &&str| {
        user.bytes().next().is_some_and(letter_or_digit)
            && user.bytes().last().is_some_and(letter_or_digit)
            && user
                .bytes()
                .all(|byte| letter_or_digit(byte) || byte == b'-')
    };
    // A numeric id and `+` before the name, or no id.
    local
        .split_once('+')
        .filter(|(id, _)| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        .map(|(_, user)| user)
        .filter(is_username)
        .or_else(|| Some(local).filter(is_username))
}

/// What `git log` is given to list the blog's history, as Common's
/// `CodeRepositoryUtil.COMMIT_AUTHORS_WITH_FILES_LOG_ARGUMENTS`: each commit but merges, its
/// author's name and email and when it was made, one `%x1e` record to a commit with its
/// fields split by `%x1f`, then the files it changed.
const BLOG_HISTORY_LOG_ARGUMENTS: [&str; 4] = [
    "log",
    "--no-merges",
    "--pretty=format:%x1e%an%x1f%ae%x1f%cI",
    "--name-only",
];

/// What the blog's history is read of: its posts.
const BLOG_HISTORY_PATHSPEC: &str = "posts";

/// The `format` a shipped history is read with (Node's `getBlogHistoryFormat()`): the
/// arguments, then the pathspec, one to a line.
fn blog_history_format() -> String {
    let mut lines = BLOG_HISTORY_LOG_ARGUMENTS.to_vec();
    lines.extend(["--", BLOG_HISTORY_PATHSPEC]);
    lines.join("\n")
}

/// The history the image's build read (`packages/Home/Scripts/ReadBlogHistory.sh`), from
/// `<folder>/{commit,format,log.gz}`, as Node's `readShippedBlogHistory` reads it: none when
/// one of them is missing, and an error when it is read to no commit, read with other
/// arguments than [`BLOG_HISTORY_LOG_ARGUMENTS`], or not gzip.
pub fn read_shipped_blog_history(
    folder: &Path,
) -> Result<Option<(String, Vec<BlogHistoryCommit>)>, String> {
    let read = |name: &str| match std::fs::read(folder.join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "The blog's history in {} has a {name} that cannot be read: {error}",
            folder.display()
        )),
    };
    let (Some(commit), Some(format), Some(log)) =
        (read("commit")?, read("format")?, read("log.gz")?)
    else {
        return Ok(None);
    };
    let commit = String::from_utf8_lossy(&commit);
    let commit = js::trim(&commit);
    let whole_hash = (commit.len() == 40 || commit.len() == 64)
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !whole_hash {
        return Err(format!(
            "The blog's history in {} is read to \"{commit}\", which is not a commit hash.",
            folder.display()
        ));
    }
    if js::trim(&String::from_utf8_lossy(&format)) != blog_history_format() {
        return Err(format!(
            "The blog's history in {} was read with other git log arguments than Home's.",
            folder.display()
        ));
    }
    // Every gzip member, as Node's `zlib.gunzip` reads them.
    let mut text = Vec::new();
    MultiGzDecoder::new(&log[..])
        .read_to_end(&mut text)
        .map_err(|e| format!("failed to gunzip shipped blog log.gz: {e}"))?;
    Ok(Some((
        commit.to_string(),
        parse_git_commit_log(&String::from_utf8_lossy(&text)),
    )))
}

/// The commits in what `git log` printed with [`BLOG_HISTORY_LOG_ARGUMENTS`], in its order,
/// as Common's `CodeRepositoryUtil.parseCommitAuthorsWithFiles` reads them: a commit to each
/// record that is not blank, its first line its author's name, email and time, the lines
/// after it the files it changed.
pub fn parse_git_commit_log(raw: &str) -> Vec<BlogHistoryCommit> {
    raw.split('\x1e')
        .filter(|record| !js::trim(record).is_empty())
        .map(|record| {
            let mut lines = record.split('\n');
            let header = lines.next().unwrap_or_default();
            let mut fields = header
                .split('\x1f')
                .map(|field| js::trim(field).to_string());
            BlogHistoryCommit {
                author_name: fields.next().unwrap_or_default(),
                author_email: fields.next().unwrap_or_default(),
                committed_at: fields.next().unwrap_or_default(),
                files: lines
                    .map(js::trim)
                    .filter(|line| !line.is_empty())
                    .map(ToString::to_string)
                    .collect(),
            }
        })
        .collect()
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

/// Renders GFM Markdown into HTML using Node's `Blog` Tailwind renderer.
pub fn render_markdown_to_html(markdown: &str) -> String {
    render_blog_markdown_to_html(markdown)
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

/// Whether a post's page answers as Markdown: when Express's
/// `req.accepts(["text/html", "text/markdown"])` picks Markdown for this `Accept` header
/// (`accept_header`), as it does for "text/markdown, text/html, */*" and not for a browser's.
pub fn client_prefers_markdown(accept_header: Option<&str>) -> bool {
    preferred_media_type(accept_header, &["text/html", "text/markdown"]) == Some("text/markdown")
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

/// An author's entry in the blog's `Authors.json`, by GitHub username: the name and bio
/// Node reads (`authorName`, `authorBio`), each none when empty or not text.
#[derive(Debug, Default)]
struct RawAuthorMeta {
    name: Option<String>,
    bio: Option<String>,
}

/// The blog's `Authors.json`, as Node's `getAuthorsMeta` reads it: no authors when it is
/// missing or no JSON object.
fn read_authors(blog_root: &Path) -> HashMap<String, RawAuthorMeta> {
    std::fs::read_to_string(blog_root.join("Authors.json"))
        .map(|json| authors_from_json(&json))
        .unwrap_or_default()
}

/// The authors of an `Authors.json`'s text: none when it is no JSON object.
fn authors_from_json(json: &str) -> HashMap<String, RawAuthorMeta> {
    let text = |value: &Value| {
        value
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    serde_json::from_str::<serde_json::Map<String, Value>>(json)
        .unwrap_or_default()
        .into_iter()
        .map(|(username, meta)| {
            let author = RawAuthorMeta {
                name: text(&meta["authorName"]),
                bio: text(&meta["authorBio"]),
            };
            (username, author)
        })
        .collect()
}

/// `(value || "").trim().toLowerCase()`, or none when that is empty.
fn normalized_name(value: &str) -> Option<String> {
    let normalized = js::trim(value).to_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

/// The contributors a post lists, as Node's `BlogPost.buildContributors` builds them: each
/// person once, a GitHub user who also committed under a personal email by their GitHub
/// entry, and two GitHub users who only share a name both.
#[derive(Debug, Default)]
struct ContributorList {
    contributors: Vec<BlogPostContributor>,
    usernames: HashSet<String>,
    gravatar_names: HashSet<String>,
    /// Where each Gravatar entry is listed, by its name, for a GitHub entry to take.
    gravatar_places: HashMap<String, usize>,
    author_name: Option<String>,
}

impl ContributorList {
    fn is_duplicate(&self, contributor: &BlogPostContributor) -> bool {
        if let Some(username) = contributor.username.as_deref().and_then(normalized_name) {
            return self.usernames.contains(&username);
        }
        normalized_name(&contributor.name).is_some_and(|name| {
            self.usernames.contains(&name)
                || self.gravatar_names.contains(&name)
                || self.author_name.as_ref() == Some(&name)
        })
    }

    fn accept(&mut self, contributor: BlogPostContributor) {
        match contributor.username.as_deref().and_then(normalized_name) {
            Some(username) => {
                self.usernames.insert(username);
            }
            // A Gravatar entry, named by its email at least, for a GitHub entry of the same
            // person to take the place of.
            None => {
                let name = js::trim(&contributor.name).to_lowercase();
                self.gravatar_places
                    .insert(name.clone(), self.contributors.len());
                self.gravatar_names.insert(name);
            }
        }
        self.contributors.push(contributor);
    }

    /// Adds someone from the post's history: in place of the Gravatar entry named as their
    /// GitHub username, if there is one; not at all if they are listed already.
    fn add_from_history(&mut self, contributor: BlogPostContributor) {
        let username = contributor.username.as_deref().and_then(normalized_name);
        if let Some(username) = username.filter(|username| !self.usernames.contains(username)) {
            if let Some(place) = self.gravatar_places.remove(&username) {
                self.contributors[place] = contributor;
                self.gravatar_names.remove(&username);
                self.usernames.insert(username);
                return;
            }
        }
        if !self.is_duplicate(&contributor) {
            self.accept(contributor);
        }
    }
}

/// A post's contributors as Node's `BlogPost.buildContributors` lists them: its declared
/// author first, named from `Authors.json`, then the people of its history, the most
/// commits first.
fn build_contributors(
    history: &BlogPostHistory,
    authors: &HashMap<String, RawAuthorMeta>,
    file_name: &str,
    author_username: &str,
) -> Vec<BlogPostContributor> {
    let mut list = ContributorList::default();
    if !author_username.is_empty() {
        let author = BlogPostContributor {
            username: Some(author_username.to_string()),
            name: authors
                .get(author_username)
                .and_then(|meta| meta.name.clone())
                .unwrap_or_else(|| author_username.to_string()),
            profile_image_url: format!(
                "https://avatars.githubusercontent.com/{author_username}?s=64"
            ),
            github_url: Some(format!("https://github.com/{author_username}")),
        };
        list.author_name = normalized_name(&author.name);
        list.accept(author);
    }
    for contributor in history.contributors_of(file_name) {
        list.add_from_history(contributor);
    }
    list.contributors
}

/// Validates a GitHub username (`^[A-Za-z0-9-]+$`, max 39 chars, no leading/trailing hyphen).
fn is_valid_github_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= 39
        && !username.starts_with('-')
        && !username.ends_with('-')
        && username
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Validates that a fallback author URL uses `https://` with a host and no control/whitespace chars.
fn is_safe_https_url(raw: &str) -> bool {
    !raw.bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        && url::Url::parse(raw)
            .ok()
            .is_some_and(|parsed| parsed.scheme() == "https" && parsed.host_str().is_some())
}

/// The author a post's README names, `Author: [username](GitHub URL)`, as Node's
/// `getAuthorFromFileContent` reads it, for a post `Blogs.json` names none for.
fn author_from_readme(readme: &str) -> Option<BlogPostAuthor> {
    let line = readme
        .split('\n')
        .find(|line| line.starts_with("Author:"))?;
    let username = line.split('[').nth(1)?.split(']').next()?.trim();
    let github_url = line.split('(').nth(1)?.split(')').next()?.trim();
    if !is_valid_github_username(username) || !is_safe_https_url(github_url) {
        return None;
    }
    Some(BlogPostAuthor {
        username: username.to_string(),
        github_url: github_url.to_string(),
        profile_image_url: format!("https://avatars.githubusercontent.com/{username}"),
        name: username.to_string(),
        bio: None,
    })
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

    /// The newest posts on each topic `/llms.txt` and `/llms-full.txt` list, from every post
    /// (`getBlogPostsByTopic` over `getBlogPostList`).
    pub fn posts_by_topic(&self) -> Vec<BlogTopicPosts> {
        self.ensure_posts_loaded();
        blog_posts_by_topic(self.cache.read().posts.as_deref().unwrap_or_default())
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

        let posts_root = self.blog_root.join("posts").canonicalize().ok()?;
        let post_dir = posts_root.join(file_name).canonicalize().ok()?;
        if !post_dir.starts_with(&posts_root) {
            return None;
        }
        let readme_path = post_dir.join("README.md").canonicalize().ok()?;
        if !readme_path.starts_with(&post_dir) {
            return None;
        }
        let readme_raw = std::fs::read_to_string(&readme_path).ok()?;
        let markdown_body = post_from_markdown(&readme_raw);
        let html_body = render_markdown_to_html(&markdown_body);

        let author = self
            .resolve_author_profile(&header.author_git_hub_username)
            .or_else(|| author_from_readme(&readme_raw));
        let contributors = {
            let c = self.cache.read();
            let no_authors = HashMap::new();
            build_contributors(
                &c.history,
                c.authors.as_ref().unwrap_or(&no_authors),
                file_name,
                author
                    .as_ref()
                    .map_or("", |author| author.username.as_str()),
            )
        };

        let validation_path = post_dir
            .join("validation.json")
            .canonicalize()
            .ok()
            .filter(|canon| canon.starts_with(&post_dir));
        let (validation_status, validation_date) = validation_path
            .as_deref()
            .map_or((None, None), read_validation_metadata);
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
        let posts_root = self.blog_root.join("posts").canonicalize().ok()?;
        let post_dir = posts_root.join(file_name).canonicalize().ok()?;
        if !post_dir.starts_with(&posts_root) {
            return None;
        }
        let path = post_dir.join("validation-summary.md").canonicalize().ok()?;
        if !path.starts_with(&post_dir) {
            return None;
        }
        let md = std::fs::read_to_string(path).ok()?;
        Some(render_blog_validation_markdown_to_html(&md))
    }

    /// Resolves a safe static media asset file path under `posts/<post_name>/<file_name>`.
    /// Restricts extensions to safe media types and verifies symlink containment under the post directory.
    pub fn resolve_post_asset(&self, post_name: &str, file_name: &str) -> Option<PathBuf> {
        if !is_safe_segment(post_name)
            || !is_safe_segment(file_name)
            || !is_allowed_blog_post_asset_extension(file_name)
        {
            return None;
        }
        let posts_root = self.blog_root.join("posts").canonicalize().ok()?;
        let post_dir = posts_root.join(post_name).canonicalize().ok()?;
        if !post_dir.starts_with(&posts_root) {
            return None;
        }
        let path = post_dir.join(file_name);
        if !path.is_file() {
            return None;
        }
        let canon = path.canonicalize().ok()?;
        canon.starts_with(&post_dir).then_some(canon)
    }

    /// Runs `git pull`, clears caches, reads newly pulled commits into history, and notifies
    /// IndexNow for changed posts when `host == "oneuptime.com"`.
    pub async fn sync_from_git(
        &self,
        host: &str,
        indexnow_sender: Option<&IndexNowSender>,
    ) -> Result<usize, String> {
        let git = self.git_program.as_path();
        let before = git_rev_parse_head(git, &self.blog_root).await;
        let pull = run_git_command(
            git,
            &self.blog_root,
            &["pull", "--ff-only"],
            GIT_SYNC_TIMEOUT,
        )
        .await
        .map_err(|e| format!("failed to spawn git pull: {e}"))?;
        if !pull.status.success() {
            return Err(format!(
                "git pull exited {}: {}",
                pull.status,
                String::from_utf8_lossy(&pull.stderr)
            ));
        }
        let after = git_rev_parse_head(git, &self.blog_root).await;
        let pulled = match (before, after) {
            (Some(from), Some(to)) if from != to => {
                if let Some(commits) = git_log_range(git, &self.blog_root, &from, &to).await {
                    self.cache.write().history.add_commits(&commits, &to);
                }
                Some((from, to))
            }
            _ => None,
        };
        // Pages built from now on show what was pulled, its history's contributors too.
        self.clear_caches_after_pull();
        let Some((from, to)) = pulled else {
            return Ok(0);
        };
        let changed = git_diff_names(git, &self.blog_root, &from, &to).await;
        Ok(notify_indexnow_of_changed_posts(host, &changed, indexnow_sender).await)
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

        let authors_map = read_authors(&self.blog_root);

        let mut posts = Vec::with_capacity(raw_items.len());
        // Reverse so newest posts come first, matching `BlogPost.ts`.
        for item in raw_items.into_iter().rev() {
            let post_date = extract_date_prefix(&item.post);
            let formatted_post_date = format_human_date(&post_date);
            posts.push(BlogPostHeader {
                title: item.title.trim().to_string(),
                description: item.description.trim().to_string(),
                formatted_post_date,
                blog_url: format!("/blog/post/{}/view", item.post),
                file_name: item.post,
                tags: item.tags,
                post_date,
                author_git_hub_username: item.author_git_hub_username,
                contributors: Vec::new(),
            });
        }

        let tag_index = build_tag_index(&posts);
        let related_index = RelatedPostsIndex::build(&posts);
        let mut c = self.cache.write();
        // The blog's lists show each post's contributors, as Node's do (`includeContributors`).
        for post in &mut posts {
            post.contributors = build_contributors(
                &c.history,
                &authors_map,
                &post.file_name,
                &post.author_git_hub_username,
            );
        }
        c.authors = Some(authors_map);
        c.tag_index = tag_index;
        c.related_index = Some(related_index);
        c.posts = Some(posts);
    }

    /// The author `Blogs.json` names for a post, as Node's `getBlogPost` resolves them: their
    /// name and bio from `Authors.json`, their GitHub profile and avatar by username.
    fn resolve_author_profile(&self, username: &str) -> Option<BlogPostAuthor> {
        if username.is_empty() {
            return None;
        }
        let c = self.cache.read();
        let meta = c.authors.as_ref().and_then(|authors| authors.get(username));
        Some(BlogPostAuthor {
            username: username.to_string(),
            github_url: format!("https://github.com/{username}"),
            profile_image_url: format!("https://avatars.githubusercontent.com/{username}"),
            name: meta
                .and_then(|meta| meta.name.clone())
                .unwrap_or_else(|| username.to_string()),
            bio: meta.and_then(|meta| meta.bio.clone()),
        })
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

fn is_allowed_blog_post_asset_extension(file_name: &str) -> bool {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "avif" | "mp4" | "webm" | "pdf" | "svg")
    )
}

fn is_safe_segment(seg: &str) -> bool {
    if seg.is_empty()
        || seg.starts_with('.')
        || seg.contains('/')
        || seg.contains('\\')
        || seg == "."
        || seg == ".."
    {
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

/// A `YYYY-MM-DD` day as Node's site writes it ("Oct 15, 2026", "Dec 7, 2026": the day
/// without a zero), or as moment writes a day it cannot read: "Invalid date".
pub fn format_human_date(ymd: &str) -> String {
    NaiveDate::parse_from_str(ymd, "%Y-%m-%d").map_or_else(
        |_| "Invalid date".to_string(),
        |date| date.format("%b %-d, %Y").to_string(),
    )
}

/// A post's README without the lines Node's `BlogPost.getPostFromMarkdown` takes off it:
/// its first `#` line (the title) and its first `Author:`, `Description:` and `Tags:` lines,
/// what is left trimmed; the README as it is when it has none of them.
fn post_from_markdown(readme: &str) -> String {
    let mut lines: Vec<&str> = readme.split('\n').collect();
    let before = lines.len();
    for prefix in ["Author:", "#", "Description:", "Tags:"] {
        if let Some(place) = lines.iter().position(|line| line.starts_with(prefix)) {
            lines.remove(place);
        }
    }
    if lines.len() == before {
        return readme.to_string();
    }
    js::trim(&lines.join("\n")).to_string()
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

async fn run_git_command(
    git: &Path,
    repo: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut cmd = AsyncCommand::new(git);
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .arg("-C")
        .arg(repo)
        .args(args)
        .kill_on_drop(true);
    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err(format!("timed out after {}s", timeout.as_secs())),
    }
}

async fn git_rev_parse_head(git: &Path, repo: &Path) -> Option<String> {
    let out = run_git_command(git, repo, &["rev-parse", "HEAD"], GIT_READ_TIMEOUT)
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

async fn git_diff_names(git: &Path, repo: &Path, from: &str, to: &str) -> Vec<String> {
    let range = format!("{from}..{to}");
    let out = run_git_command(
        git,
        repo,
        &["diff", "--name-only", &range, "--", "posts"],
        GIT_READ_TIMEOUT,
    )
    .await;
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

async fn git_log_range(
    git: &Path,
    repo: &Path,
    from: &str,
    to: &str,
) -> Option<Vec<BlogHistoryCommit>> {
    let range = format!("{from}..{to}");
    let mut args = Vec::with_capacity(BLOG_HISTORY_LOG_ARGUMENTS.len() + 3);
    args.extend_from_slice(&BLOG_HISTORY_LOG_ARGUMENTS);
    args.push(range.as_str());
    args.push("--");
    args.push(BLOG_HISTORY_PATHSPEC);
    let out = run_git_command(git, repo, &args, GIT_READ_TIMEOUT)
        .await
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

    impl BlogPostHistory {
        /// Creates an empty history accumulator.
        fn new() -> Self {
            Self::default()
        }
    }

    impl BlogStore {
        /// Runs `program` instead of the `git` found on `PATH` when syncing the blog checkout.
        fn with_git_program(mut self, program: impl Into<PathBuf>) -> Self {
            self.git_program = program.into();
            self
        }
    }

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
                "authorName": "Alice Dev",
                "authorBio": "Systems engineer"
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

        // The history the image's build writes (ReadBlogHistory.sh): 2 commits on
        // 2026-10-03-typha-tuning's README, as git log prints them.
        std::fs::write(hist_root.join("commit"), "a".repeat(40) + "\n")?;
        std::fs::write(hist_root.join("format"), blog_history_format() + "\n")?;
        let raw_log = concat!(
            "\x1eBob Maintainer\x1f123+bobdev@users.noreply.github.com\x1f2026-10-10T09:00:00Z\n",
            "posts/2026-10-03-typha-tuning/README.md\n",
            "\n",
            "\x1egithub-actions[bot]\x1f41898282+github-actions[bot]@users.noreply.github.com\x1f2026-10-04T09:00:00Z\n",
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
        // Only the Rust post is on a topic llms.txt lists: OpenTelemetry.
        let topics = store.posts_by_topic();
        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0].name, "OpenTelemetry");
        assert_eq!(topics[0].posts[0].file_name, "2026-10-01-rust-otel");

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
        let author = post.author.as_ref().ok_or("no author")?;
        assert_eq!(
            (author.name.as_str(), author.bio.as_deref()),
            ("Alice Dev", Some("Systems engineer"))
        );
        assert_eq!(
            author.profile_image_url,
            "https://avatars.githubusercontent.com/alice"
        );
        // The list shows the post's contributors as its page does: the author, then Bob.
        let listed = store.post_list(None);
        let listed = listed
            .iter()
            .find(|header| header.file_name == "2026-10-03-typha-tuning")
            .ok_or("not listed")?;
        assert_eq!(listed.contributors, post.contributors);
        assert_eq!(
            listed.contributors[1].profile_image_url,
            "https://avatars.githubusercontent.com/bobdev?s=64"
        );
        assert!(post
            .html_body
            .contains(r#"<strong class="font-semibold text-gray-800">bold</strong>"#));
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

        assert_eq!(extract_date_prefix("no-date-slug"), "2026-01-01");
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
        // As Express answers them: a range with a parameter the offered type lacks matches
        // nothing, and "q=bad" is a quality of NaN, which accepts nothing.
        assert!(client_prefers_markdown(Some(
            "text/markdown;foo;level=1;q=0.9, text/html;q=bad, */*;q=0.1"
        )));
        assert!(!client_prefers_markdown(Some(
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
            "# NoAuth\nAuthor: [carol](https://github.com/carol)\n\nHello",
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
        // A post Blogs.json names no author for: the one its README names.
        let readme_author = no_hist_store
            .get_blog_post("2026-10-02-noauth")
            .and_then(|post| post.author)
            .ok_or("no README author")?;
        assert_eq!(
            (
                readme_author.username.as_str(),
                readme_author.github_url.as_str()
            ),
            ("carol", "https://github.com/carol")
        );
        assert_eq!(author_from_readme("Author: [](https://github.com/x)"), None);
        assert_eq!(author_from_readme("Author: [x]"), None);
        assert_eq!(author_from_readme("No author line"), None);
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
        assert!(rt
            .block_on(git_diff_names(
                Path::new("git"),
                no_hist_dir.path(),
                "HEAD",
                "HEAD"
            ))
            .is_empty());
        assert!(rt
            .block_on(git_log_range(
                Path::new("git"),
                no_hist_dir.path(),
                "HEAD",
                "HEAD"
            ))
            .is_none());
        Ok(())
    }

    /// Node's answers (`fixtures/blog-contributors/node-contributors.json`):
    /// `BlogPost.resolveContributor` on each name and email; and for each scenario's commits,
    /// read into a history as `BlogPostHistory.ts` reads them, each post's people, updated
    /// day and `BlogPost.buildContributors` with the scenario's `Authors.json`.
    #[test]
    fn contributors_are_named_and_listed_as_node_lists_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_str(include_str!(
            "../fixtures/blog-contributors/node-contributors.json"
        ))?;
        let contributors_json =
            |contributors: &[BlogPostContributor]| serde_json::to_value(contributors);
        let cases = fixture["resolve"].as_array().ok_or("no names")?;
        assert!(cases.len() > 20);
        for case in cases {
            let (name, email) = (
                case[0].as_str().unwrap_or_default(),
                case[1].as_str().unwrap_or_default(),
            );
            let rust = match resolve_git_author(name, email) {
                Some((key, contributor)) => {
                    serde_json::json!({ "key": key, "contributor": serde_json::to_value(contributor)? })
                }
                None => Value::Null,
            };
            assert_eq!(rust, case[2], "{name:?} {email:?}");
        }
        let scenarios = fixture["scenarios"].as_array().ok_or("no scenarios")?;
        assert!(scenarios.len() > 2);
        for scenario in scenarios {
            let commits: Vec<BlogHistoryCommit> = scenario["commits"]
                .as_array()
                .ok_or("no commits")?
                .iter()
                .map(|commit| BlogHistoryCommit {
                    author_name: commit["authorName"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    author_email: commit["authorEmail"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    committed_at: commit["committedAt"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    files: serde_json::from_value(commit["files"].clone()).unwrap_or_default(),
                })
                .collect();
            let mut history = BlogPostHistory::new();
            history.add_commits(&commits, &"a".repeat(40));
            let authors = authors_from_json(&scenario["authors"].to_string());
            for post in scenario["node"].as_array().ok_or("no posts")? {
                let (name, author) = (
                    post["post"].as_str().unwrap_or_default(),
                    post["author"].as_str().unwrap_or_default(),
                );
                let what = format!("{}: {name} by {author:?}", scenario["name"]);
                assert_eq!(
                    contributors_json(&history.contributors_of(name))?,
                    post["contributorsOfPost"],
                    "{what}"
                );
                assert_eq!(
                    history
                        .updated_date_of(name)
                        .map_or(Value::Null, Value::from),
                    post["updatedDateOfPost"],
                    "{what}"
                );
                assert_eq!(
                    contributors_json(&build_contributors(&history, &authors, name, author))?,
                    post["buildContributors"],
                    "{what}"
                );
            }
        }
        assert!(authors_from_json("[1, 2]").is_empty());
        Ok(())
    }

    /// Commits as Node's parser returns them.
    fn commits_json(commits: &[BlogHistoryCommit]) -> Value {
        commits
            .iter()
            .map(|commit| {
                serde_json::json!({
                    "authorName": commit.author_name,
                    "authorEmail": commit.author_email,
                    "committedAt": commit.committed_at,
                    "files": commit.files,
                })
            })
            .collect()
    }

    /// Latin-1 text as its bytes.
    fn latin1(text: &str) -> Result<Vec<u8>, std::num::TryFromIntError> {
        text.chars().map(|c| u8::try_from(u32::from(c))).collect()
    }

    /// Writes a shipped history's files as a case of the fixture has them: its `log.gz` a
    /// gzip member for each of `log` (Latin-1 text), or `logRaw` as it is.
    fn write_history_folder(folder: &Path, case: &Value) -> Result<(), Box<dyn std::error::Error>> {
        let text = |key: &str| case[key].as_str().map(str::to_string);
        if case.as_object().is_some_and(|case| case.len() > 2) {
            std::fs::create_dir_all(folder)?;
        }
        if case["commitIsFolder"] == true {
            std::fs::create_dir(folder.join("commit"))?;
        }
        for (key, file) in [
            ("commit", "commit"),
            ("format", "format"),
            ("logRaw", "log.gz"),
        ] {
            if let Some(text) = text(key) {
                std::fs::write(folder.join(file), text)?;
            }
        }
        if let Some(members) = case["log"].as_array() {
            let mut log = Vec::new();
            for member in members {
                let bytes = latin1(member.as_str().unwrap_or_default())?;
                let mut gz = GzEncoder::new(Vec::new(), Compression::default());
                gz.write_all(&bytes)?;
                log.extend(gz.finish()?);
            }
            std::fs::write(folder.join("log.gz"), log)?;
        }
        Ok(())
    }

    /// Node's answers (`fixtures/blog-history/node-history.json`): Common's
    /// `parseCommitAuthorsWithFiles` on each text, and Home's `readShippedBlogHistory` on
    /// each folder, the history the image's build writes among them. Where Node's error is
    /// its runtime's own (zlib's, or a read's), Rust's need only be an error.
    #[test]
    fn the_shipped_history_is_read_as_node_reads_it() -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value =
            serde_json::from_str(include_str!("../fixtures/blog-history/node-history.json"))?;
        assert_eq!(fixture["format"], blog_history_format());
        assert_eq!(
            fixture["logArguments"],
            serde_json::to_value(BLOG_HISTORY_LOG_ARGUMENTS)?
        );
        let texts = fixture["parse"].as_array().ok_or("no texts")?;
        assert!(texts.len() > 5);
        for case in texts {
            let text = case[0].as_str().unwrap_or_default();
            assert_eq!(
                commits_json(&parse_git_commit_log(text)),
                case[1],
                "{text:?}"
            );
        }
        let dir = tempdir()?;
        let folders = fixture["folders"].as_array().ok_or("no folders")?;
        assert!(folders.len() > 10);
        for case in folders {
            let name = case["name"].as_str().unwrap_or_default();
            let folder = dir.path().join(name);
            write_history_folder(&folder, case)?;
            let rust = match read_shipped_blog_history(&folder) {
                Ok(None) => Value::Null,
                Ok(Some((commit, commits))) => {
                    serde_json::json!({ "commit": commit, "commits": commits_json(&commits) })
                }
                Err(error) => serde_json::json!({
                    "error": error.replace(&folder.display().to_string(), "{folder}"),
                }),
            };
            let node = &case["node"];
            let runtime_error = node["error"]
                .as_str()
                .is_some_and(|error| !error.starts_with("The blog's history"));
            if runtime_error {
                assert!(rust["error"].is_string(), "{name}: {rust}");
            } else {
                assert_eq!(&rust, node, "{name}");
            }
        }
        Ok(())
    }

    /// Node's answers (`fixtures/blog-posts/node-post-from-markdown.json`):
    /// `BlogPost.getPostFromMarkdown` on each README, the post's Markdown its page and its
    /// Markdown copy show.
    #[test]
    fn a_post_is_its_readme_without_its_header_lines() -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_str(include_str!(
            "../fixtures/blog-posts/node-post-from-markdown.json"
        ))?;
        let cases = fixture["cases"].as_array().ok_or("no cases")?;
        assert!(cases.len() > 5);
        for case in cases {
            let readme = case[0].as_str().unwrap_or_default();
            assert_eq!(post_from_markdown(readme), case[1], "{readme:?}");
        }
        Ok(())
    }

    /// Node's answers (`fixtures/blog-posts/node-post-dates.json`): the day a post's page
    /// and list entries show, from its file name and from a day of its history.
    #[test]
    fn a_post_s_days_are_written_as_node_writes_them() -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value =
            serde_json::from_str(include_str!("../fixtures/blog-posts/node-post-dates.json"))?;
        let post_dates = fixture["postDates"].as_array().ok_or("no post dates")?;
        let days = fixture["days"].as_array().ok_or("no days")?;
        assert!(post_dates.len() > 3 && days.len() > 3);
        for case in post_dates {
            let file_name = case[0].as_str().unwrap_or_default();
            assert_eq!(
                format_human_date(&extract_date_prefix(file_name)),
                case[1],
                "{file_name}"
            );
        }
        for case in days {
            let day = case[0].as_str().unwrap_or_default();
            assert_eq!(format_human_date(day), case[1], "{day}");
        }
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

    #[test]
    fn blog_store_rejects_dotfile_segments() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let post_dir = dir.path().join("posts/2026-10-01-post");
        std::fs::create_dir_all(&post_dir)?;
        std::fs::write(post_dir.join(".env"), "SECRET=1")?;
        std::fs::write(post_dir.join("cover.png"), b"png")?;

        let store = BlogStore::new(
            dir.path().to_path_buf(),
            None,
            "https://oneuptime.com".into(),
        );
        assert!(store
            .resolve_post_asset("2026-10-01-post", ".env")
            .is_none());
        assert!(store.resolve_post_asset(".hidden", "cover.png").is_none());
        assert!(store
            .resolve_post_asset("2026-10-01-post", "cover.png")
            .is_some());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sync_from_git_sets_non_interactive_prompt_env(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir()?;
        let fake_git = dir.path().join("fake-git.sh");
        let captured = dir.path().join("captured-env");
        let script = format!(
            "#!/bin/sh\necho \"$GIT_TERMINAL_PROMPT\" >> \"{}\"\nexit 0\n",
            captured.display()
        );
        std::fs::write(&fake_git, script)?;
        std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755))?;

        let store = BlogStore::new(
            dir.path().to_path_buf(),
            None,
            "https://oneuptime.com".into(),
        )
        .with_git_program(&fake_git);
        let notified = store.sync_from_git("oneuptime.com", None).await?;
        assert_eq!(notified, 0);
        let seen = std::fs::read_to_string(&captured)?;
        assert!(
            seen.lines().all(|line| line == "0") && !seen.trim().is_empty(),
            "expected GIT_TERMINAL_PROMPT=0, got: {seen:?}"
        );
        Ok(())
    }

    #[test]
    fn author_from_readme_rejects_unsafe_schemes_and_usernames() {
        assert!(author_from_readme("Author: [alice](javascript:alert(1))\n").is_none());
        assert!(
            author_from_readme("Author: [alice](data:text/html,<script>1</script>)\n").is_none()
        );
        assert!(author_from_readme("Author: [alice](http://github.com/alice)\n").is_none());
        assert!(
            author_from_readme("Author: [\" onclick=\"alert(1)](https://github.com/alice)\n")
                .is_none()
        );
        assert!(author_from_readme("Author: [bad/user](https://github.com/alice)\n").is_none());
        assert!(author_from_readme("Author: [-leading](https://github.com/alice)\n").is_none());

        let valid = author_from_readme("Author: [alice-dev](https://github.com/alice-dev)\n");
        assert!(valid.is_some());
        if let Some(author) = valid {
            assert_eq!(author.username, "alice-dev");
            assert_eq!(author.github_url, "https://github.com/alice-dev");
        }
    }

    #[cfg(unix)]
    #[test]
    fn resolve_post_asset_enforces_extension_allowlist_and_symlink_containment(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let post_dir = dir.path().join("posts/2026-10-01-post");
        std::fs::create_dir_all(&post_dir)?;
        std::fs::write(post_dir.join("diagram.png"), b"png")?;
        std::fs::write(post_dir.join("chart.svg"), b"<svg/>")?;
        std::fs::write(post_dir.join("page.html"), b"<script>alert(1)</script>")?;
        std::fs::write(post_dir.join("app.js"), b"alert(1)")?;
        std::fs::write(post_dir.join("data.xml"), b"<xml/>")?;

        let secret = dir.path().join("outside.png");
        std::fs::write(&secret, b"secret")?;
        std::os::unix::fs::symlink(&secret, post_dir.join("escape.png"))?;

        let store = BlogStore::new(
            dir.path().to_path_buf(),
            None,
            "https://oneuptime.com".into(),
        );
        assert!(store
            .resolve_post_asset("2026-10-01-post", "diagram.png")
            .is_some());
        assert!(store
            .resolve_post_asset("2026-10-01-post", "chart.svg")
            .is_some());
        assert!(store
            .resolve_post_asset("2026-10-01-post", "page.html")
            .is_none());
        assert!(store
            .resolve_post_asset("2026-10-01-post", "app.js")
            .is_none());
        assert!(store
            .resolve_post_asset("2026-10-01-post", "data.xml")
            .is_none());
        assert!(store
            .resolve_post_asset("2026-10-01-post", "escape.png")
            .is_none());
        Ok(())
    }
}
