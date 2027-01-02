//! The first link in a text, for a record that keeps where one thing it says is.

use pulldown_cmark::{Event, Options, Parser, Tag};

use crate::email::bare_addresses::{as_links, starts_with};
use crate::nesting::with_few_levels;

/// Where the first link to a web page in `markdown` leads: `[words](address)`, `<address>`, or an
/// address by itself, which the Dashboard shows as a link too. A picture is no link, and code holds
/// none.
pub fn first_web_link(markdown: &str) -> Option<String> {
    let markdown = with_few_levels(markdown);
    let events = Parser::new_ext(&markdown, Options::ENABLE_STRIKETHROUGH).into_offset_iter();
    as_links(&markdown, events).find_map(|event| match event {
        Event::Start(Tag::Link { dest_url, .. })
            if starts_with(&dest_url, "https://") || starts_with(&dest_url, "http://") =>
        {
            Some(dest_url.into_string())
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICKET: &str = "https://tracker.example.com/browse/OPS-12";

    #[test]
    fn a_link_is_read_however_it_is_written() {
        for markdown in [
            "Raise the pool limit ([OPS-12](https://tracker.example.com/browse/OPS-12))",
            "[**Raise** the pool](https://tracker.example.com/browse/OPS-12 \"In the tracker\")",
            "[[OPS-12] Raise the pool](<https://tracker.example.com/browse/OPS-12>)",
            "Raise the pool limit <https://tracker.example.com/browse/OPS-12>",
            "Raise the pool limit https://tracker.example.com/browse/OPS-12",
            "Raise the pool limit (see https://tracker.example.com/browse/OPS-12).",
            "**https://tracker.example.com/browse/OPS-12**, then the runbook",
            // The first of two, and the first that leads to a page.
            "[OPS-12](https://tracker.example.com/browse/OPS-12) or [OPS-13](https://tracker.example.com/browse/OPS-13)",
            "[Ana](mailto:ana@example.com): [OPS-12](https://tracker.example.com/browse/OPS-12)",
            "[The runbook](../runbook.md), https://tracker.example.com/browse/OPS-12",
            // A picture that is a link.
            "[![OPS-12](https://tracker.example.com/badge.svg)](https://tracker.example.com/browse/OPS-12)",
            "![The graph](https://files.example.com/graph.png) https://tracker.example.com/browse/OPS-12",
        ] {
            assert_eq!(first_web_link(markdown).as_deref(), Some(TICKET), "{markdown}");
        }
        assert_eq!(
            first_web_link("Raise it, www.tracker.example.com/OPS-12").as_deref(),
            Some("http://www.tracker.example.com/OPS-12")
        );
        assert_eq!(
            first_web_link("[Failover](HTTP://wiki.example.com/Failover_(databases))").as_deref(),
            Some("HTTP://wiki.example.com/Failover_(databases)")
        );
    }

    #[test]
    fn what_leads_to_no_page_is_no_link() {
        for markdown in [
            "",
            "Raise the pool limit (OPS-12)",
            "![The graph](https://files.example.com/graph.png)",
            "Probe `https://api.example.com/health`",
            "Probe [the API](`https://api.example.com/health`)",
            "[Ana](mailto:ana@example.com) and <ana@example.com>",
            "[The runbook](/runbooks/12)",
            "[Raise it](javascript:alert(1))",
            "[Raise it]()",
            "https:// is not an address",
        ] {
            assert_eq!(first_web_link(markdown), None, "{markdown}");
        }
    }
}
