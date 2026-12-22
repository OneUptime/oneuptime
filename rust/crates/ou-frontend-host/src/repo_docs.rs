//! The docs in this repository (`packages/App/FeatureSet/Docs`), as evals and tests read them:
//! the pages, the locales and the nav, which the image's build writes to `nav.json` from
//! `Utils/Nav.ts` (`rust/crates/ou-app/frontend/render-pages.js`) and which a checkout does not
//! hold - so it is read from `Nav.ts` here, as `render-pages.js` reads it.

use std::path::{Path, PathBuf};

use crate::docs::ai_reader::DocsAiSource;
use crate::docs::{load_docs_locales, DocsContentStore, DocsNavGroup, DocsNavLink};

/// `packages/App/FeatureSet/Docs` of this checkout, when it holds the docs' pages.
pub fn repo_docs_root() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)?
        .join("packages/App/FeatureSet/Docs");
    root.join("Content/en").is_dir().then_some(root)
}

/// A value of a line of `Nav.ts`: a string as JSON reads it, or `true` / `false`.
enum NavValue {
    Text(String),
    Flag(bool),
}

fn read_nav_value(value: &str) -> Result<NavValue, String> {
    match value {
        "true" => Ok(NavValue::Flag(true)),
        "false" => Ok(NavValue::Flag(false)),
        _ => serde_json::from_str::<String>(value)
            .map(NavValue::Text)
            .map_err(|error| format!("Nav.ts: {value} is not a string: {error}")),
    }
}

/// The docs' nav, from the text of `Utils/Nav.ts` (`DocsNav`): its groups, each with its
/// section and its links, in order - what `render-pages.js` writes to `nav.json`. A line this
/// does not know is an error, so a change to how `Nav.ts` is written fails a test rather than
/// leave pages out.
pub fn read_docs_nav_ts(nav_ts: &str) -> Result<Vec<DocsNavGroup>, String> {
    let mut groups: Vec<DocsNavGroup> = Vec::new();
    let mut in_nav = false;
    let mut in_links = false;
    let mut group: Option<DocsNavGroup> = None;
    let mut link: Option<DocsNavLink> = None;
    let mut in_comment = false;
    for (at, line) in nav_ts.lines().enumerate() {
        let trimmed = line.trim();
        if in_comment {
            in_comment = !trimmed.contains("*/");
            continue;
        }
        if trimmed.starts_with("/*") {
            in_comment = !trimmed.contains("*/");
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if !in_nav {
            in_nav = trimmed.starts_with("const DocsNav: NavGroup[] = [");
            continue;
        }
        let unknown = || format!("Nav.ts line {}: {trimmed}", at + 1);
        match trimmed {
            "];" => return Ok(groups),
            "links: [" => in_links = true,
            "{" if in_links => {
                link = Some(DocsNavLink {
                    title: String::new(),
                    url: String::new(),
                    is_guide: false,
                });
            }
            "{" => {
                group = Some(DocsNavGroup {
                    section: String::new(),
                    title: String::new(),
                    links: Vec::new(),
                });
            }
            "}," if link.is_some() => {
                if let (Some(group), Some(link)) = (group.as_mut(), link.take()) {
                    group.links.push(link);
                }
            }
            "}," => groups.push(group.take().ok_or_else(unknown)?),
            "]," if in_links => in_links = false,
            _ => {
                let (key, value) = trimmed
                    .strip_suffix(',')
                    .and_then(|pair| pair.split_once(": "))
                    .ok_or_else(unknown)?;
                let value = read_nav_value(value)?;
                match (key, value, link.as_mut(), group.as_mut()) {
                    ("title", NavValue::Text(text), Some(link), _) => link.title = text,
                    ("url", NavValue::Text(text), Some(link), _) => link.url = text,
                    ("isGuide", NavValue::Flag(flag), Some(link), _) => link.is_guide = flag,
                    ("title", NavValue::Text(text), None, Some(group)) => group.title = text,
                    ("section", NavValue::Text(text), None, Some(group)) => group.section = text,
                    _ => return Err(unknown()),
                }
            }
        }
    }
    Err("Nav.ts: DocsNav does not end".to_string())
}

/// The nav of this checkout's docs ([`read_docs_nav_ts`] of `Utils/Nav.ts`).
pub fn repo_docs_nav(docs_root: &Path) -> Result<Vec<DocsNavGroup>, String> {
    let nav_ts = std::fs::read_to_string(docs_root.join("Utils/Nav.ts"))
        .map_err(|error| format!("Nav.ts: {error}"))?;
    read_docs_nav_ts(&nav_ts)
}

/// This checkout's docs as the docs reader reads them, when it holds them.
pub fn repo_docs_ai_source() -> Result<Option<DocsAiSource>, String> {
    let Some(root) = repo_docs_root() else {
        return Ok(None);
    };
    let nav = repo_docs_nav(&root)?;
    Ok(Some(DocsAiSource::new(
        &nav,
        DocsContentStore {
            content_root: Some(root.join("Content")),
            static_root: Some(root.join("Static")),
            memory_pages: Default::default(),
        },
        load_docs_locales(&root.join("Locales")),
    )))
}
