//! Every link to the Dashboard that the server writes out in a message leads to a page the
//! Dashboard has. The pages are those of `ou-ai/data/dashboard_pages.json`, which is made from
//! the Dashboard's own routes.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The folder of the server's crates.
fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The Dashboard's pages below a project: `monitors/settings/probes`.
fn pages() -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let list = std::fs::read_to_string(crates().join("ou-ai/data/dashboard_pages.json"))?;
    let list: Vec<Value> = serde_json::from_str(&list)?;
    Ok(list
        .iter()
        .filter_map(|page| page.get("path")?.as_str())
        .filter_map(|path| path.strip_prefix("/dashboard/:projectId/"))
        .map(str::to_string)
        .collect())
}

/// The Rust sources under `folder`, its tests left out.
fn sources(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if name.contains("test") {
            continue;
        }
        if path.is_dir() {
            sources(&path, found)?;
        } else if name.ends_with(".rs") {
            found.push(path);
        }
    }
    Ok(())
}

/// A link to a page below a project.
#[derive(Debug)]
struct Link {
    /// What is written out of its path, up to the first part that is only known when the message
    /// is made.
    page: String,
    /// Whether such a part follows: a record's id, mostly.
    leads_on: bool,
}

impl Link {
    fn is_among(&self, pages: &BTreeSet<String>) -> bool {
        let below = format!("{}/", self.page);
        pages.contains(&self.page)
            || (self.leads_on
                && pages
                    .range(below.clone()..)
                    .next()
                    .is_some_and(|page| page.starts_with(&below)))
    }
}

/// The links to the Dashboard that `source` writes out. One starts at the server's address,
/// which is only known when the message is made, too.
fn links_in(source: &str) -> Vec<Link> {
    source
        .match_indices("}/dashboard/{")
        .filter_map(|(at, _)| {
            let path = &source[at + "}/dashboard/".len()..];
            let path = &path[..path.find('"')?];
            let path = path.split(['?', '#']).next()?;
            // The first part is the project.
            let parts: Vec<&str> = path.split('/').skip(1).collect();
            let written: Vec<&str> = parts
                .iter()
                .copied()
                .take_while(|part| !part.contains('{'))
                .collect();
            (!written.is_empty()).then(|| Link {
                page: written.join("/"),
                leads_on: written.len() < parts.len(),
            })
        })
        .collect()
}

#[test]
fn every_link_of_a_message_leads_to_a_page_of_the_dashboard() -> TestResult {
    let pages = pages()?;
    let mut found = 0;
    let mut dead = Vec::new();
    for entry in std::fs::read_dir(crates())? {
        let folder = entry?.path();
        // The scenarios that AI is measured with write no messages to people.
        if folder.ends_with("ou-ai-eval") || !folder.join("src").is_dir() {
            continue;
        }
        let mut files = Vec::new();
        sources(&folder.join("src"), &mut files)?;
        for file in files {
            for link in links_in(&std::fs::read_to_string(&file)?) {
                found += 1;
                if !link.is_among(&pages) {
                    dead.push(format!("{} in {}", link.page, file.display()));
                }
            }
        }
    }
    assert!(found > 20, "only {found} links found");
    assert!(dead.is_empty(), "the Dashboard has no such page: {dead:#?}");
    Ok(())
}
