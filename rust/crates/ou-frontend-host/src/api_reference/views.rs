//! The reference's pages: `views/index.html` draws the frame every page has - the navigation,
//! the search, the page before and after - round the page's own view, which draws its data.

use super::words::ReferenceWords;
use crate::docs::views::{without_indentation, write_as_ejs};
use minijinja::value::{Kwargs, Value};
use minijinja::{Environment, Error, State};
use serde::Serialize;
use std::sync::{Arc, LazyLock};

/// The view of the frame.
const FRAME: &str = "index.html";

/// The views, by the names they include each other with.
const VIEWS: &[(&str, &str)] = &[
    (FRAME, include_str!("views/index.html")),
    ("head.html", include_str!("views/head.html")),
    ("styles.html", include_str!("views/styles.html")),
    ("logo.html", include_str!("views/logo.html")),
    ("nav.html", include_str!("views/nav.html")),
    ("nav_sections.html", include_str!("views/nav_sections.html")),
    ("breadcrumbs.html", include_str!("views/breadcrumbs.html")),
    ("pager.html", include_str!("views/pager.html")),
    ("toc.html", include_str!("views/toc.html")),
    ("footer.html", include_str!("views/footer.html")),
    ("search.html", include_str!("views/search.html")),
    ("theme_toggle.html", include_str!("views/theme_toggle.html")),
    (
        "try_it_drawer.html",
        include_str!("views/try_it_drawer.html"),
    ),
    ("scripts.html", include_str!("views/scripts.html")),
    ("code.html", include_str!("views/code.html")),
    ("code_tabs.html", include_str!("views/code_tabs.html")),
    ("method_badge.html", include_str!("views/method_badge.html")),
    ("resource.html", include_str!("views/resource.html")),
    (
        "schema_property.html",
        include_str!("views/schema_property.html"),
    ),
    ("endpoint.html", include_str!("views/endpoint.html")),
    ("param_list.html", include_str!("views/param_list.html")),
    (
        "response_tabs.html",
        include_str!("views/response_tabs.html"),
    ),
    ("introduction.html", include_str!("views/introduction.html")),
    (
        "authentication.html",
        include_str!("views/authentication.html"),
    ),
    ("pagination.html", include_str!("views/pagination.html")),
    ("permissions.html", include_str!("views/permissions.html")),
    ("errors.html", include_str!("views/errors.html")),
    ("openapi.html", include_str!("views/openapi.html")),
    ("data_types.html", include_str!("views/data_types.html")),
    ("data_type.html", include_str!("views/data_type.html")),
    (
        "master_admin_apis.html",
        include_str!("views/master_admin_apis.html"),
    ),
    ("status.html", include_str!("views/status.html")),
    ("not_found.html", include_str!("views/not_found.html")),
    // What the docs' pages have too.
    (
        "inter_font_preload.html",
        include_str!("../docs/views/inter_font_preload.html"),
    ),
    (
        "inter_font_faces.html",
        include_str!("../docs/views/inter_font_faces.html"),
    ),
    (
        "analytics_consent.html",
        include_str!("../../../ou-home/templates/_common/AnalyticsConsent.html.j2"),
    ),
];

/// Every view as it is compiled, once for every engine.
static PREPARED: LazyLock<Vec<(&str, String)>> = LazyLock::new(|| {
    let views = VIEWS.iter();
    views
        .map(|(name, view)| (*name, without_indentation(view)))
        .collect()
});

/// `text` with each `{{name}}` of `values` filled in.
fn filled(mut text: String, values: &Kwargs) -> Result<String, Error> {
    for name in values.args() {
        let value: Value = values.get(name)?;
        text = text.replace(&format!("{{{{{name}}}}}"), &value.to_string());
    }
    Ok(text)
}

/// A short name for `text`, for the ids of a page's code tabs (djb2).
fn short_hash(text: &str) -> String {
    let hash = text.bytes().fold(5381_u32, |hash, byte| {
        hash.wrapping_mul(33) ^ u32::from(byte)
    });
    format!("{hash:x}")
}

/// The views, with what they call.
pub(super) struct ReferenceViews {
    env: Environment<'static>,
}

impl ReferenceViews {
    /// The views, saying what `words` say in a page's language.
    pub(super) fn new(words: Arc<ReferenceWords>) -> Self {
        let mut env = Environment::new();
        env.set_trim_blocks(true);
        env.set_formatter(write_as_ejs);
        env.add_function(
            "t",
            move |state: &State<'_, '_>, key: &str, values: Kwargs| {
                let lang = state.lookup("lang").map(|lang| lang.to_string());
                filled(words.text(&lang.unwrap_or_default(), key), &values)
            },
        );
        env.add_function("short_hash", short_hash);
        for (name, view) in PREPARED.iter() {
            // The views are this crate's own, and its tests draw each one.
            let _ = env.add_template(name, view);
        }
        Self { env }
    }

    /// `page` in the frame.
    pub(super) fn draw(&self, page: &impl Serialize) -> Result<String, Error> {
        self.env
            .get_template(FRAME)?
            .render(Value::from_serialize(page))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// The words of every file under `folder`, as Tailwind reads the classes out of them.
    fn read_words(folder: &Path, words: &mut BTreeSet<String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                read_words(&path, words)?;
                continue;
            }
            let text = std::fs::read_to_string(&path)?;
            // A class can have a `>` of its own: `[&>:first-child]:mt-0`.
            for tags in ["", "<>"] {
                let is_between =
                    |c: char| c.is_whitespace() || "\"'`".contains(c) || tags.contains(c);
                words.extend(text.split(is_between).map(str::to_string));
            }
        }
        Ok(())
    }

    /// What a view writes as it is: without its expressions and statements.
    fn without_tags(view: &str) -> String {
        let mut text = String::new();
        let mut rest = view;
        while let Some((before, after)) = rest.split_once('{') {
            text.push_str(before);
            let end = [('{', "}}"), ('%', "%}"), ('#', "#}")]
                .iter()
                .find(|(second, _)| after.starts_with(*second));
            rest = match end.and_then(|(_, end)| after.split_once(end)) {
                Some((_, after)) => after,
                None => after,
            };
            text.push(' ');
        }
        text.push_str(rest);
        text
    }

    /// The reference's stylesheet has the classes of its EJS views (`DocsTailwind.ts`): a class
    /// that only a view here names would have no style.
    #[test]
    fn every_class_of_the_views_is_in_the_stylesheet() -> std::io::Result<()> {
        let views = "../../../packages/App/FeatureSet/APIReference/views";
        let mut styled = BTreeSet::new();
        read_words(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join(views),
            &mut styled,
        )?;
        let mut unstyled = Vec::new();
        for (name, view) in VIEWS {
            let text = without_tags(view);
            let named = text.split("class=\"").skip(1);
            let classes = named.filter_map(|rest| rest.split_once('"'));
            for class in classes.flat_map(|(classes, _)| classes.split_whitespace()) {
                if !styled.contains(class) {
                    unstyled.push(format!("{name}: {class}"));
                }
            }
        }
        assert_eq!(unstyled, Vec::<String>::new());
        Ok(())
    }
}
