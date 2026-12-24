//! What the reference contains, in the order it is read: the sidebar, the pager under each
//! page, the breadcrumbs and the search index are all drawn from it.

use super::catalog::{ReferenceCatalog, REFERENCE_DATA_TYPES};
use super::guides::guides_of;
use super::words::ReferenceWords;
use crate::docs::DEFAULT_DOCS_LANGUAGE;
use ou_schema_ir::{api_resource_category, openapi_spec_group, API_RESOURCE_CATEGORY_ORDER};
use serde::Serialize;
use std::collections::HashSet;

pub(super) const GUIDES_SECTION: &str = "guides";
pub(super) const RESOURCES_SECTION: &str = "resources";
pub(super) const DATA_TYPES_SECTION: &str = "data-types";

/// How many groups of resources are open on a page that is in none of them.
const GROUPS_OPEN_AT_FIRST: usize = 2;

/// A page the navigation links to.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NavItem {
    pub(super) name: String,
    /// The last part of its address.
    pub(super) slug: String,
    /// A resource's or a data type's name, English in every language: it is laid out left to
    /// right on a page that is not.
    pub(super) is_english_name: bool,
    /// What a search result says under its name.
    #[serde(skip)]
    pub(super) description: String,
    /// Where a resource's API is.
    #[serde(skip)]
    pub(super) api_path: Option<String>,
}

/// Items of a section under one heading, or under none.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NavGroup {
    pub(super) title: Option<&'static str>,
    pub(super) items: Vec<NavItem>,
    pub(super) has_current: bool,
    pub(super) is_expanded: bool,
}

/// The guides, the resources or the data types.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NavSection {
    pub(super) id: &'static str,
    pub(super) title: String,
    pub(super) groups: Vec<NavGroup>,
    pub(super) total: usize,
}

/// The pages before and after a page.
#[derive(Debug, Clone, Default, Serialize)]
pub(super) struct Pager {
    pub(super) previous: Option<NavItem>,
    pub(super) next: Option<NavItem>,
}

/// Where a page is in the navigation: the titles of its section and of its group, and its name.
#[derive(Debug, Clone, Serialize)]
pub(super) struct NavLocation {
    pub(super) section: String,
    pub(super) group: Option<&'static str>,
    pub(super) item: String,
}

/// A page as a search finds it: the reference's own search, and the docs' (`docs.js`), which reads
/// the same index.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SearchEntry {
    name: String,
    slug: String,
    /// Where it stands: "Resources · Monitors & Probes".
    section: String,
    section_id: &'static str,
    description: String,
    /// Where a resource's API is, and nothing for any other page.
    api_path: String,
    url: String,
}

/// The search index of one language.
#[derive(Debug, Serialize)]
pub(super) struct SearchIndex<'a> {
    lang: &'a str,
    entries: Vec<SearchEntry>,
}

/// The whole navigation, in one language, as the page `current` shows it.
#[derive(Debug, Serialize)]
pub(super) struct Navigation {
    pub(super) sections: Vec<NavSection>,
}

fn group(title: Option<&'static str>, items: Vec<NavItem>) -> NavGroup {
    NavGroup {
        title,
        items,
        has_current: false,
        is_expanded: false,
    }
}

fn guide_groups(catalog: &ReferenceCatalog, words: &ReferenceWords, lang: &str) -> Vec<NavGroup> {
    let items = guides_of(catalog.is_billing_enabled).filter_map(|guide| {
        Some(NavItem {
            name: words.text(lang, guide.label?),
            slug: guide.slug.to_string(),
            is_english_name: false,
            description: String::new(),
            api_path: None,
        })
    });
    vec![group(None, items.collect())]
}

fn resource_groups(catalog: &ReferenceCatalog) -> Vec<NavGroup> {
    let in_category = |category: &str| -> Vec<NavItem> {
        let resources = catalog.resources.iter();
        resources
            .filter(|resource| api_resource_category(&resource.table_name) == category)
            .map(|resource| NavItem {
                name: resource.name.clone(),
                slug: resource.path.clone(),
                is_english_name: true,
                description: resource.description.to_string(),
                api_path: Some(format!("/api{}", resource.crud_api_path)),
            })
            .collect()
    };
    API_RESOURCE_CATEGORY_ORDER
        .iter()
        .map(|category| {
            let title = openapi_spec_group(category).map(|spec_group| spec_group.title);
            group(title, in_category(category))
        })
        .filter(|group| !group.items.is_empty())
        .collect()
}

/// The data types without a category, then each category in the order it is first met.
fn data_type_groups() -> Vec<NavGroup> {
    let mut groups = vec![group(None, Vec::new())];
    for data_type in REFERENCE_DATA_TYPES {
        let item = NavItem {
            name: data_type.name.to_string(),
            slug: data_type.path.to_string(),
            is_english_name: true,
            description: data_type.description.to_string(),
            api_path: None,
        };
        match groups.iter_mut().find(|g| g.title == data_type.category) {
            Some(group) => group.items.push(item),
            None => groups.push(group(data_type.category, vec![item])),
        }
    }
    groups
}

impl Navigation {
    /// The navigation of `catalog` in `lang`, on the page `current`.
    pub(super) fn new(
        catalog: &ReferenceCatalog,
        words: &ReferenceWords,
        lang: &str,
        current: &str,
    ) -> Self {
        let sections = [
            (
                GUIDES_SECTION,
                "ui.guides",
                guide_groups(catalog, words, lang),
            ),
            (RESOURCES_SECTION, "ui.resources", resource_groups(catalog)),
            (DATA_TYPES_SECTION, "ui.dataTypes", data_type_groups()),
        ];
        let sections = sections.into_iter().map(|(id, title, mut groups)| {
            for group in &mut groups {
                group.has_current = group.items.iter().any(|item| item.slug == current);
            }
            let has_current = groups.iter().any(|group| group.has_current);
            for (index, group) in groups.iter_mut().enumerate() {
                let is_first = id == RESOURCES_SECTION && index < GROUPS_OPEN_AT_FIRST;
                group.is_expanded = group.has_current || (is_first && !has_current);
            }
            NavSection {
                id,
                title: words.text(lang, title),
                total: groups.iter().map(|group| group.items.len()).sum(),
                groups,
            }
        });
        Self {
            sections: sections.collect(),
        }
    }

    /// The groups of the section `id`.
    pub(super) fn groups_of(&self, id: &str) -> &[NavGroup] {
        let section = self.sections.iter().find(|section| section.id == id);
        section.map_or(&[], |section| section.groups.as_slice())
    }

    fn items(&self) -> impl Iterator<Item = (&NavSection, &NavGroup, &NavItem)> {
        self.sections.iter().flat_map(|section| {
            let groups = section.groups.iter();
            groups.flat_map(move |group| group.items.iter().map(move |item| (section, group, item)))
        })
    }

    /// The pages either side of `current`: none at either end, and none for a page the
    /// navigation does not list.
    pub(super) fn pager(&self, current: &str) -> Pager {
        let items: Vec<&NavItem> = self.items().map(|(_, _, item)| item).collect();
        let Some(at) = items.iter().position(|item| item.slug == current) else {
            return Pager::default();
        };
        let item_at = |at: usize| items.get(at).map(|item| (*item).clone());
        Pager {
            previous: at.checked_sub(1).and_then(item_at),
            next: item_at(at + 1),
        }
    }

    /// Where `current` is.
    pub(super) fn location(&self, current: &str) -> Option<NavLocation> {
        let (section, group, item) = self.items().find(|(_, _, item)| item.slug == current)?;
        Some(NavLocation {
            section: section.title.clone(),
            group: group.title,
            item: item.name.clone(),
        })
    }

    /// Every page, as a search in `lang` finds it.
    pub(super) fn search_index<'a>(&self, lang: &'a str) -> SearchIndex<'a> {
        let entries = self
            .items()
            .map(|(section, group, item)| SearchEntry {
                name: item.name.clone(),
                slug: item.slug.clone(),
                section: group.title.map_or_else(
                    || section.title.clone(),
                    |group| format!("{} \u{b7} {group}", section.title),
                ),
                section_id: section.id,
                description: item.description.clone(),
                api_path: item.api_path.clone().unwrap_or_default(),
                url: format!("/reference/{lang}/{}", item.slug),
            })
            .collect();
        SearchIndex { lang, entries }
    }
}

impl ReferenceCatalog {
    /// The last part of the address of every page the navigation lists, each once, in its order.
    pub fn navigation_pages(&self) -> Vec<String> {
        let navigation =
            Navigation::new(self, &ReferenceWords::default(), DEFAULT_DOCS_LANGUAGE, "");
        let mut listed = HashSet::new();
        let slugs = navigation.items().map(|(_, _, item)| item.slug.clone());
        slugs.filter(|slug| listed.insert(slug.clone())).collect()
    }
}
