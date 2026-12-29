//! What an entry of a record's feed says, and how much of the record's description its channels
//! hear with it: all of it as in the feed, its first lines or nothing, as their rules ask (#14506).

use ou_db_pg::workspace_messaging::LessDescription;
use ou_markdown::{first_lines, FeedMarkdown, MarkdownArg};

/// The Markdown of an entry, written for each of these at once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EntryText {
    /// With all of the description.
    pub(crate) markdown: String,
    /// With less of it, once the description is in it.
    pub(crate) less_description: Option<LessDescription>,
}

impl EntryText {
    /// Goes on with `markdown`, which says nothing of the description.
    pub(crate) fn push_str(&mut self, markdown: &str) {
        self.markdown.push_str(markdown);
        if let Some(less) = &mut self.less_description {
            less.first_lines.push_str(markdown);
            less.none.push_str(markdown);
        }
    }

    /// Goes on with the description: `markdown` with all of it, `less` with less of it.
    pub(crate) fn push_description(&mut self, markdown: &str, less: &LessDescription) {
        let so_far = self
            .less_description
            .get_or_insert_with(|| LessDescription {
                first_lines: self.markdown.clone(),
                none: self.markdown.clone(),
            });
        so_far.first_lines.push_str(&less.first_lines);
        so_far.none.push_str(&less.none);
        self.markdown.push_str(markdown);
    }

    /// This text after `opening`.
    pub(crate) fn after(self, opening: &str) -> Self {
        let mut text = Self::default();
        text.push_str(opening);
        match &self.less_description {
            Some(less) => text.push_description(&self.markdown, less),
            None => text.push_str(&self.markdown),
        }
        text
    }
}

/// The first lines of a description, with a link to all of it on the record's page; all of it
/// where it is short.
pub(crate) fn first_lines_with_link(description: &str, page: &str) -> String {
    let Some(lines) = first_lines(description) else {
        return description.to_string();
    };
    let link = FeedMarkdown::link(MarkdownArg::Text("Read the full description"), page);
    if lines.is_empty() {
        link.into_string()
    } else {
        format!("{lines}\n\n{link}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_written_with_all_some_and_none_of_the_description() {
        let mut text = EntryText::default();
        text.push_str("Created: ");
        assert_eq!(text.less_description, None);
        let less = LessDescription {
            first_lines: "Down…".to_string(),
            none: String::new(),
        };
        text.push_description("Down since 10:00", &less);
        text.push_str(". Major.");
        let text = text.after("🚨 ");
        assert_eq!(text.markdown, "🚨 Created: Down since 10:00. Major.");
        assert_eq!(
            text.less_description,
            Some(LessDescription {
                first_lines: "🚨 Created: Down…. Major.".to_string(),
                none: "🚨 Created: . Major.".to_string(),
            })
        );

        let mut plain = EntryText::default();
        plain.push_str("Resolved.");
        let plain = plain.after("✅ ");
        assert_eq!(plain.markdown, "✅ Resolved.");
        assert_eq!(plain.less_description, None);
    }

    #[test]
    fn only_a_description_with_more_than_its_first_lines_links_to_the_rest() {
        let page = "https://ou.test/dashboard/p/incidents/i";
        assert_eq!(first_lines_with_link("One\n\nTwo", page), "One\n\nTwo");
        assert_eq!(
            first_lines_with_link("1\n2\n3\n4\n5\n6", page),
            format!("1\n2\n3\n4\n5\n\n[Read the full description]({page})")
        );
        // Where nothing can be shown in part, the link stands alone.
        let one_link = format!("[{}](https://example.com)", "word ".repeat(100));
        assert_eq!(
            first_lines_with_link(&one_link, page),
            format!("[Read the full description]({page})")
        );
    }
}
