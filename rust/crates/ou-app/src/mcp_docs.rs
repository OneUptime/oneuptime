//! The docs the MCP server's `search_docs` and `read_docs` read (#14465): the docs this
//! server serves at `/docs` - the image's `FeatureSet/Docs`, its `nav.json`, `Content` and
//! `Locales` - searched and read by ou-frontend-host's docs reader, the port of Node's
//! `AIDocsReader`. Ask AI and the docs' own search box read them through the same reader, as
//! in Node.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use ou_ai::docs_tool_reads::{
    install_docs_tool_reader, DocsPage, DocsSearchHit, DocsSection, DocsToolReader,
};
use ou_frontend_host::docs::ai_reader::{DocsAiReader, DocsAiSection, DocsAiSource};
use ou_frontend_host::docs::{load_docs_locales, DocsContentStore};
use ou_mcp::{McpDocsHit, McpDocsPage, McpDocsReader, McpDocsSection};
use parking_lot::Mutex;

use crate::features::read_docs_nav;

/// The readers in use, by their docs' folder: whoever reads the same docs shares one, so that a
/// language's index is in memory once.
static READERS: Mutex<BTreeMap<PathBuf, Weak<DocsAiReader>>> = Mutex::new(BTreeMap::new());

/// The docs as the MCP server reads them: ou-frontend-host's docs reader, which builds a
/// language's index the first time it is searched in, off the async runtime, and keeps it
/// while people search in that language.
#[derive(Debug, Clone)]
pub struct McpDocs {
    reader: Arc<DocsAiReader>,
}

impl McpDocs {
    /// The docs `reader` reads.
    pub fn new(reader: Arc<DocsAiReader>) -> Self {
        Self { reader }
    }

    /// The docs under `app` (`packages/App`: `FeatureSet/Docs`), as its `/docs` serves them;
    /// `None` when the image has no nav for them, as `/docs` is then not served either.
    pub fn from_app_files(app: &Path) -> Option<Self> {
        let nav = read_docs_nav(app)?;
        let docs = app.join("FeatureSet").join("Docs");
        let mut readers = READERS.lock();
        if let Some(reader) = readers.get(&docs).and_then(Weak::upgrade) {
            return Some(Self::new(reader));
        }
        let source = DocsAiSource::new(
            &nav,
            DocsContentStore {
                content_root: Some(docs.join("Content")),
                static_root: Some(docs.join("Static")),
                memory_pages: Default::default(),
            },
            load_docs_locales(&docs.join("Locales")),
        );
        let reader = Arc::new(DocsAiReader::new(source));
        readers.insert(docs, Arc::downgrade(&reader));
        Some(Self::new(reader))
    }

    /// The reader, for whatever else reads the docs.
    pub fn reader(&self) -> &Arc<DocsAiReader> {
        &self.reader
    }
}

fn section(section: DocsAiSection) -> McpDocsSection {
    McpDocsSection {
        title: section.title,
        anchor: section.anchor,
    }
}

fn ai_section(section: DocsAiSection) -> DocsSection {
    DocsSection {
        title: section.title,
        anchor: section.anchor,
    }
}

/// Installs the docs of `app`'s image as those that Ask AI's `search_docs` and `read_docs` read.
/// Safe to call again: the first ones stay.
pub fn install_for_ask_ai(app: &Path) {
    match McpDocs::from_app_files(app) {
        Some(docs) => {
            install_docs_tool_reader(Arc::new(docs));
        }
        None => tracing::debug!(
            app_dir = %app.display(),
            "Ask AI docs reader not installed: image has no docs nav under FeatureSet/Docs"
        ),
    }
}

#[async_trait]
impl McpDocsReader for McpDocs {
    async fn search(
        &self,
        query: &str,
        language: &str,
        limit: usize,
    ) -> Result<Vec<McpDocsHit>, String> {
        let hits = self.reader.search(query, language, limit).await?;
        Ok(hits
            .into_iter()
            .map(|hit| McpDocsHit {
                page: hit.page,
                title: hit.title,
                group: hit.group,
                summary: hit.summary,
                section: hit.section.map(section),
            })
            .collect())
    }

    async fn read_page(&self, page: &str, language: &str) -> Result<Option<McpDocsPage>, String> {
        let read = self.reader.read_page(page, language).await?;
        Ok(read.map(|page| McpDocsPage {
            page: page.page,
            title: page.title,
            group: page.group,
            language: page.language,
            markdown: page.markdown,
            sections: page.sections.into_iter().map(section).collect(),
        }))
    }
}

#[async_trait]
impl DocsToolReader for McpDocs {
    async fn search(&self, query: &str, language: &str, limit: usize) -> Vec<DocsSearchHit> {
        match self.reader.search(query, language, limit).await {
            Ok(hits) => hits
                .into_iter()
                .map(|hit| DocsSearchHit {
                    page: hit.page,
                    title: hit.title,
                    group: hit.group,
                    section: hit.section.map(ai_section),
                    summary: hit.summary,
                    language: hit.language,
                })
                .collect(),
            Err(error) => {
                tracing::warn!(%error, query, language, "Ask AI docs search failed");
                Vec::new()
            }
        }
    }

    async fn read_page(&self, page: &str, language: &str) -> Option<DocsPage> {
        match self.reader.read_page(page, language).await {
            Ok(read) => read.map(|doc| DocsPage {
                page: doc.page,
                title: doc.title,
                group: doc.group,
                language: doc.language,
                sections: doc.sections.into_iter().map(ai_section).collect(),
                markdown: doc.markdown,
            }),
            Err(error) => {
                tracing::warn!(%error, page, language, "Ask AI docs read failed");
                None
            }
        }
    }
}
