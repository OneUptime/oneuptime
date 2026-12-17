//! HTML or XML read as text: every tag and comment replaced with text of the caller's choosing,
//! the text between them kept exactly as it is (Node's `Types/HtmlMarkup.ts`,
//! `replaceHtmlMarkup`).
//!
//! - Every "<" opens markup. A comment ends at the first "-->" after its "<!--" ("<!-->" and
//!   "<!--->" end at once, as in a browser); a tag, at the first ">" outside a quoted attribute
//!   value. Each is replaced whole, across lines too.
//! - A "<" whose markup never ends is dropped on its own, and the text after it stays.
//! - Read with raw text elements (HTML), a script, style, iframe, noembed or noframes element is
//!   markup whole, to the ">" of its end tag; a title, textarea or xmp holds text, read on its own
//!   so that nothing in it runs past its end tag.
//!
//! Node's walk can also read a "<" as a browser reads one (`lessThanAsText`), for text that may
//! be plain rather than markup; no reader here asks for that, so it is not ported.
//!
//! It reads a text in time that grows with its length alone: once one tag is found never to end,
//! where every later tag ends is worked out once, from the end of the text, and looked up from
//! then on; the end of a comment that never closes is looked for once.

use crate::js::{is_js_white_space, JsStr, JsString};

const GREATER_THAN: u16 = 0x3e;
const EQUALS_SIGN: u16 = 0x3d;
const DOUBLE_QUOTE: u16 = 0x22;
const SINGLE_QUOTE: u16 = 0x27;
const LESS_THAN: u16 = 0x3c;
const SLASH: u16 = 0x2f;

/// An element read by its name when raw text elements are read: what a hidden one holds is never
/// shown, and a text one holds text.
struct NamedElement {
    name: &'static str,
    hidden: bool,
}

const NAMED_ELEMENTS: [NamedElement; 8] = [
    NamedElement {
        name: "script",
        hidden: true,
    },
    NamedElement {
        name: "style",
        hidden: true,
    },
    NamedElement {
        name: "iframe",
        hidden: true,
    },
    NamedElement {
        name: "noembed",
        hidden: true,
    },
    NamedElement {
        name: "noframes",
        hidden: true,
    },
    NamedElement {
        name: "title",
        hidden: false,
    },
    NamedElement {
        name: "textarea",
        hidden: false,
    },
    NamedElement {
        name: "xmp",
        hidden: false,
    },
];

/// Where the tag whose body starts at `body` (the character after its "<") ends: just past its
/// first ">" outside a quoted attribute value, or none when it never ends (`scanTagEnd`). A quote
/// opens a value only where one can start - after "=" and any whitespace.
fn scan_tag_end(html: &[u16], body: usize) -> Option<usize> {
    let mut quote: Option<u16> = None;
    let mut value_next = false;
    for (index, &code) in html.iter().enumerate().skip(body) {
        if let Some(open) = quote {
            if code == open {
                quote = None;
            }
            continue;
        }
        if code == GREATER_THAN {
            return Some(index + 1);
        }
        if value_next && (code == DOUBLE_QUOTE || code == SINGLE_QUOTE) {
            quote = Some(code);
            value_next = false;
            continue;
        }
        if code == EQUALS_SIGN {
            value_next = true;
        } else if !is_js_white_space(code) {
            value_next = false;
        }
    }
    None
}

/// [`scan_tag_end`] for every body position from `from` to the end of the text at once: entry 0
/// is position `from` (`findTagEnds`). Worked out from the end of the text, so each position is
/// read once, however many tags never end.
fn find_tag_ends(html: &[u16], from: usize) -> Vec<Option<usize>> {
    let size = html.len().saturating_sub(from);
    // The end, read from a position outside any attribute value.
    let mut tag_ends: Vec<Option<usize>> = vec![None; size + 1];
    // The end, read from a position after an "=", where a quote opens a value.
    let mut value_ends: Vec<Option<usize>> = vec![None; size + 1];
    // The nearest quote of each kind after the position being read.
    let mut next_double_quote: Option<usize> = None;
    let mut next_single_quote: Option<usize> = None;
    for entry in (0..size).rev() {
        let position = from + entry;
        let code = html[position];
        let next = entry + 1;
        if code == GREATER_THAN {
            tag_ends[entry] = Some(position + 1);
            value_ends[entry] = Some(position + 1);
        } else if code == EQUALS_SIGN {
            tag_ends[entry] = value_ends[next];
            value_ends[entry] = value_ends[next];
        } else if code == DOUBLE_QUOTE || code == SINGLE_QUOTE {
            let close = if code == DOUBLE_QUOTE {
                next_double_quote
            } else {
                next_single_quote
            };
            tag_ends[entry] = tag_ends[next];
            // The value runs to the next quote of its kind; the tag goes on after.
            value_ends[entry] = close.and_then(|close| tag_ends[close - from + 1]);
        } else if is_js_white_space(code) {
            tag_ends[entry] = tag_ends[next];
            value_ends[entry] = value_ends[next];
        } else {
            tag_ends[entry] = tag_ends[next];
            // Anything else after an "=" is an unquoted value, which no quote opens.
            value_ends[entry] = tag_ends[next];
        }
        if code == DOUBLE_QUOTE {
            next_double_quote = Some(position);
        } else if code == SINGLE_QUOTE {
            next_single_quote = Some(position);
        }
    }
    tag_ends
}

/// Where a tag's name ends, as a browser's tokenizer reads one: at ASCII whitespace (tab, line
/// feed, form feed, carriage return, space), a "/" or the ">".
fn ends_tag_name(code: Option<u16>) -> bool {
    matches!(
        code,
        Some(0x09 | 0x0a | 0x0c | 0x0d | 0x20 | SLASH | GREATER_THAN)
    )
}

/// Whether the name at `at` is `name`, in any letter case.
fn is_name_at(html: &[u16], at: usize, name: &str) -> bool {
    name.bytes().enumerate().all(|(offset, letter)| {
        html.get(at + offset)
            .is_some_and(|code| code | 0x20 == u16::from(letter))
    })
}

/// Which of [`NAMED_ELEMENTS`] the start tag at `open` starts, or none (`namedElementOf`).
fn named_element_of(html: &[u16], open: usize) -> Option<usize> {
    NAMED_ELEMENTS.iter().position(|element| {
        is_name_at(html, open + 1, element.name)
            && ends_tag_name(html.get(open + 1 + element.name.len()).copied())
    })
}

/// Where the first end tag of a named element at or after `from` starts: "</", the name in any
/// letter case, then the end of a name (`endTagOf`).
fn end_tag_at(html: &[u16], name: &str, from: usize) -> Option<usize> {
    let mut at = from;
    while at + 1 < html.len() {
        let open = at + html.get(at..)?.iter().position(|code| *code == LESS_THAN)?;
        if html.get(open + 1) == Some(&SLASH)
            && is_name_at(html, open + 2, name)
            && ends_tag_name(html.get(open + 2 + name.len()).copied())
        {
            return Some(open);
        }
        at = open + 1;
    }
    None
}

/// The text of `html` with every tag and comment replaced with what `replace` returns for it, read
/// as the top of this file says (`replaceHtmlMarkup`). `raw_text_elements`: script and style
/// elements are read whole, and a title's or a textarea's text on its own.
pub fn replace_html_markup(
    html: JsStr<'_>,
    replace: &dyn Fn(JsStr<'_>) -> JsString,
    raw_text_elements: bool,
) -> JsString {
    let units = html.units();
    let Some(first_open) = html.index_of_unit(LESS_THAN, 0) else {
        return JsString::from(html);
    };
    // No markup that starts after the last ">" can end.
    let last_greater_than = units.iter().rposition(|code| *code == GREATER_THAN);
    // With no ">" after the first "<", no markup ends: every "<" goes alone.
    if last_greater_than.is_none_or(|last| last < first_open) {
        return JsString::from(
            units
                .iter()
                .copied()
                .filter(|code| *code != LESS_THAN)
                .collect::<Vec<u16>>(),
        );
    }
    // Where every tag ends, from the body of the first tag found never to end; none until one is.
    let mut tag_ends: Option<(Vec<Option<usize>>, usize)> = None;
    // The first "-->" at or after where one was last looked for: None when not looked for yet,
    // Some(None) when there is none.
    let mut comment_close: Option<Option<usize>> = None;
    // For each named element, whether a start tag was found that no end tag follows.
    let mut no_end_tag = [false; NAMED_ELEMENTS.len()];
    let mut text = JsString::from(html.slice_to(first_open));
    let mut index = first_open;
    while index < units.len() {
        let Some(open) = html.index_of_unit(LESS_THAN, index) else {
            text.push(html.slice_from(index));
            return text;
        };
        text.push(html.slice(index, open));
        let mut end: Option<usize>;
        if last_greater_than.is_none_or(|last| open > last) {
            end = None;
        } else if html.starts_with_at("<!--", open) {
            // Looked for from the second "-", so "<!-->" and "<!--->" end at once.
            let search_from = open + 2;
            let known = match comment_close {
                Some(Some(close)) if close >= search_from => Some(close),
                Some(None) => None,
                _ => {
                    let found = html.index_of("-->", search_from);
                    comment_close = Some(found);
                    found
                }
            };
            end = known.map(|close| close + 3);
        } else {
            end = match &tag_ends {
                Some((ends, from)) => ends.get(open + 1 - from).copied().flatten(),
                None => {
                    let found = scan_tag_end(units, open + 1);
                    if found.is_none() {
                        tag_ends = Some((find_tag_ends(units, open + 1), open + 1));
                    }
                    found
                }
            };
            let element = end
                .filter(|_| raw_text_elements)
                .and_then(|_| named_element_of(units, open));
            if let (Some(element), Some(start_end)) = (element, end) {
                let named = &NAMED_ELEMENTS[element];
                let found_end_tag = if no_end_tag[element] {
                    None
                } else {
                    end_tag_at(units, named.name, start_end)
                };
                // A hidden element runs to the ">" of its end tag.
                let element_end = found_end_tag
                    .filter(|_| named.hidden)
                    .and_then(|at| html.index_of_unit(GREATER_THAN, at + 2 + named.name.len()));
                match found_end_tag {
                    None => no_end_tag[element] = true,
                    Some(_) if named.hidden && element_end.is_none() => no_end_tag[element] = true,
                    Some(_) if named.hidden => end = element_end.map(|at| at + 1),
                    Some(end_tag) => {
                        // A text element's content is read on its own, with no element in it, so
                        // nothing in it runs past its end tag, which comes next. A run of "<"
                        // that ends it goes, as it would anyway.
                        let mut text_end = end_tag;
                        while text_end > start_end && units.get(text_end - 1) == Some(&LESS_THAN) {
                            text_end -= 1;
                        }
                        text.push(replace(html.slice(open, start_end)).as_js());
                        text.push(
                            replace_html_markup(html.slice(start_end, text_end), replace, false)
                                .as_js(),
                        );
                        index = end_tag;
                        continue;
                    }
                }
            }
        }
        let Some(markup_end) = end else {
            index = open + 1;
            continue;
        };
        text.push(replace(html.slice(open, markup_end)).as_js());
        index = markup_end;
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn removed(html: &str, raw_text_elements: bool) -> String {
        replace_html_markup(
            JsString::from(html).as_js(),
            &|_| JsString::new(),
            raw_text_elements,
        )
        .to_string()
    }

    #[test]
    fn markup_is_taken_out_and_text_kept() {
        assert_eq!(removed("a<b>c</b>d", false), "acd");
        assert_eq!(removed("a <i title=\"x > y\">b", false), "a b");
        assert_eq!(removed("a<!-- c -->b<!-->d", false), "abd");
        assert_eq!(removed("x<y", false), "xy");
        assert_eq!(removed("<<<a", false), "a");
        assert_eq!(removed("<a <b>c", false), "c");
    }

    #[test]
    fn a_script_is_markup_whole_and_a_title_holds_text() {
        assert_eq!(removed("a<script>x<y</script >b", true), "ab");
        assert_eq!(removed("a<script>x<y</script >b", false), "axb");
        assert_eq!(removed("<title>x < y<</title>b", true), "x  yb");
        assert_eq!(removed("<style>never ends", true), "never ends");
    }

    #[test]
    fn a_text_of_unclosed_tags_is_read_once() {
        let html = format!("{}>", "<a=\"".repeat(20_000));
        assert_eq!(removed(&html, false), "");
        let quotes = "<\"".repeat(20_000);
        assert_eq!(removed(&quotes, false), "\"".repeat(20_000));
    }
}
