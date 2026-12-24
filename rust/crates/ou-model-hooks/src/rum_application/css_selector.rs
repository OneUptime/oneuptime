//! Whether a text can find elements of a page as a CSS selector, told without a browser.
//!
//! What no browser reads is refused, and what finds nothing in any: a pseudo-element, which is
//! drawn and is no element. A pseudo-class that is not known here may be a new one, so that is
//! left to the browser, as is what stands in brackets after one such as `:nth-child`.

use crate::js;

/// How deep selectors inside selectors are read, such as `:not(:has(a))`. Of deeper ones only
/// the brackets and quotes are looked at.
const MAX_DEPTH: usize = 16;

/// The pseudo-elements that may be written with one colon.
const OLD_PSEUDO_ELEMENTS: [&str; 4] = ["before", "after", "first-line", "first-letter"];

/// What jQuery and Playwright add to CSS. No browser knows it.
const NOT_CSS: [&str; 34] = [
    "above",
    "animated",
    "below",
    "button",
    "checkbox",
    "contains",
    "eq",
    "even",
    "file",
    "first",
    "gt",
    "has-text",
    "header",
    "hidden",
    "image",
    "input",
    "last",
    "left-of",
    "lt",
    "near",
    "nth-match",
    "odd",
    "parent",
    "password",
    "radio",
    "reset",
    "right-of",
    "selected",
    "submit",
    "text",
    "text-is",
    "text-matches",
    "visible",
    "xpath",
];

/// What is wrong with `selector`, as it follows the quoted selector in a sentence, or nothing.
pub(super) fn problem(selector: &str) -> Option<String> {
    let mut reader = Reader {
        rest: selector,
        depth: 0,
    };
    let read = reader.list(false).and_then(|()| match reader.next() {
        Some(c) => Err(out_of_place(c)),
        None => Ok(()),
    });
    read.err()
}

const NOT_QUOTED: &str = "is not a CSS selector: the value of an attribute has to be in quotes, such as [data-id=\"5\"].";

/// How far a part could be read, or what is wrong with it.
type Read = Result<(), String>;

fn out_of_place(c: char) -> String {
    format!("is not a CSS selector: \"{c}\" cannot stand there.")
}

fn not_closed(bracket: char) -> String {
    format!("is not a CSS selector: \"{bracket}\" is not closed.")
}

struct Reader<'a> {
    rest: &'a str,
    depth: usize,
}

impl Reader<'_> {
    fn next(&self) -> Option<char> {
        self.rest.chars().next()
    }

    /// Takes `c` when it comes next.
    fn take(&mut self, c: char) -> bool {
        match self.rest.strip_prefix(c) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    /// Takes a comment, if one comes next.
    fn comment(&mut self) -> Result<bool, String> {
        let Some(comment) = self.rest.strip_prefix("/*") else {
            return Ok(false);
        };
        let (_, rest) = comment
            .split_once("*/")
            .ok_or("is not a CSS selector: a comment is not closed.")?;
        self.rest = rest;
        Ok(true)
    }

    /// Takes spaces and comments, and says whether there was a space: a comment alone does not
    /// keep two names apart.
    fn spaces(&mut self) -> Result<bool, String> {
        let mut is_apart = false;
        loop {
            let rest = self.rest.trim_start_matches(is_space);
            is_apart |= rest.len() < self.rest.len();
            self.rest = rest;
            if !self.comment()? {
                return Ok(is_apart);
            }
        }
    }

    /// Selectors with commas between them. Those of `:has()` may begin with a combinator.
    fn list(&mut self, are_of_has: bool) -> Read {
        loop {
            self.spaces()?;
            if are_of_has {
                self.combinator()?;
            }
            self.element()?;
            loop {
                let is_apart = self.spaces()?;
                let goes_on = is_apart && !matches!(self.next(), None | Some(',' | ')'));
                if !self.combinator()? && !goes_on {
                    break;
                }
                self.element()?;
            }
            if !self.take(',') {
                return Ok(());
            }
        }
    }

    /// Takes `>`, `+` or `~` and the spaces after it, and says whether there was one.
    fn combinator(&mut self) -> Result<bool, String> {
        let is_one = self.take('>') || self.take('+') || self.take('~');
        if is_one {
            self.spaces()?;
        }
        Ok(is_one)
    }

    /// What one element is: `a.link[href]:hover`.
    fn element(&mut self) -> Read {
        let is_any = self.take('*');
        let mut is_named = is_any || self.name();
        // `*|a` and `|a`: of any namespace, and of none.
        if (is_any || !is_named) && self.take('|') {
            is_named = self.take('*') || self.name();
            if !is_named {
                return Err(out_of_place('|'));
            }
        }
        loop {
            while self.comment()? {}
            match self.next() {
                Some(mark @ ('.' | '#')) => {
                    self.take(mark);
                    self.name_after(mark)?;
                }
                Some('[') => self.attribute()?,
                Some(':') => self.pseudo()?,
                _ if is_named => return Ok(()),
                None => {
                    return Err("is not a CSS selector: something is missing at its end.".into())
                }
                Some(c @ (',' | '>' | '+' | '~' | ')')) => {
                    return Err(format!(
                        "is not a CSS selector: something is missing before \"{c}\"."
                    ))
                }
                Some(c) => return Err(out_of_place(c)),
            }
            is_named = true;
        }
    }

    /// Takes a name, if one comes next: letters, digits, `-`, `_`, everything beyond ASCII and
    /// escaped characters, but no digit at its start.
    fn name(&mut self) -> bool {
        let start = self.rest.strip_prefix('-').unwrap_or(self.rest);
        let is_one = self.rest.starts_with("--")
            || !start.starts_with(|c: char| c == '-' || c.is_ascii_digit())
                && name_character(start).is_some();
        if is_one {
            while let Some(length) = name_character(self.rest) {
                self.rest = &self.rest[length..];
            }
        }
        is_one
    }

    /// The name of a class or an ID, after its `mark`.
    fn name_after(&mut self, mark: char) -> Read {
        let start = self.rest;
        if self.name() {
            return Ok(());
        }
        let is_digit = |c: char| c.is_ascii_digit();
        if !start.trim_start_matches('-').starts_with(is_digit) {
            return Err(self.next().map_or_else(
                || format!("is not a CSS selector: a name is missing after \"{mark}\"."),
                out_of_place,
            ));
        }
        let ends = start.find(|c| !is_name_letter(c)).unwrap_or(start.len());
        let attribute = if mark == '#' { "id" } else { "class~" };
        Err(format!(
            "is not a CSS selector: a name cannot start with a digit. Write [{attribute}=\"{}\"].",
            js::refused_value(&start[..ends])
        ))
    }

    /// `[href]`, `[href^="https" i]`.
    fn attribute(&mut self) -> Read {
        self.take('[');
        self.spaces()?;
        let named = self.rest.strip_prefix('*').unwrap_or(self.rest);
        self.rest = named.strip_prefix('|').unwrap_or(self.rest);
        if !self.name() {
            return Err(self.stopped('['));
        }
        self.spaces()?;
        if self.take(']') {
            return Ok(());
        }
        let compares = ["=", "~=", "|=", "^=", "$=", "*="];
        let after = compares
            .iter()
            .find_map(|sign| self.rest.strip_prefix(sign));
        self.rest = after.ok_or_else(|| self.stopped('['))?;
        self.spaces()?;
        if let Some(quote @ ('"' | '\'')) = self.next() {
            self.quoted(quote)?;
        } else if !self.name() {
            return Err(self
                .next()
                .map_or_else(|| not_closed('['), |_| NOT_QUOTED.to_string()));
        }
        // Whether capitals count: `i` for no, `s` for yes.
        self.spaces()?;
        if ['i', 'I', 's', 'S'].into_iter().any(|flag| self.take(flag)) {
            self.spaces()?;
        }
        if self.take(']') {
            Ok(())
        } else {
            Err(self.stopped('['))
        }
    }

    /// `:hover`, `:not(.a)`, `::before`.
    fn pseudo(&mut self) -> Read {
        self.take(':');
        let is_element = self.take(':');
        let start = self.rest;
        if !self.name() {
            return Err(self.next().map_or_else(
                || "is not a CSS selector: a name is missing after \":\".".to_string(),
                out_of_place,
            ));
        }
        let name = start[..start.len() - self.rest.len()].to_ascii_lowercase();
        if is_element || OLD_PSEUDO_ELEMENTS.contains(&name.as_str()) {
            return Err(format!(
                "finds no element: \"{}\" is only drawn. Name the element it belongs to.",
                js::refused_value(&name)
            ));
        }
        if NOT_CSS.contains(&name.as_str()) {
            return Err(format!(
                "is not a CSS selector: browsers do not know \":{name}\"."
            ));
        }
        if !self.take('(') {
            return Ok(());
        }
        // Of `:is()` and `:where()` a browser drops what it cannot read without a word, and what
        // that part was to hide would be shown.
        if self.depth == MAX_DEPTH || !matches!(name.as_str(), "is" | "where" | "not" | "has") {
            return self.read_to_closing();
        }
        self.depth += 1;
        self.list(name == "has")?;
        self.depth -= 1;
        if self.take(')') {
            Ok(())
        } else {
            Err(self.stopped('('))
        }
    }

    /// Takes everything up to the bracket that closes the one before.
    fn read_to_closing(&mut self) -> Read {
        let mut open = vec!['('];
        while let (Some(c), Some(last)) = (self.next(), open.last().copied()) {
            if matches!(c, '"' | '\'') {
                self.quoted(c)?;
                continue;
            }
            let length = name_character(self.rest).unwrap_or(c.len_utf8());
            self.rest = &self.rest[length..];
            match (last, c) {
                (_, '(' | '[' | '{') => open.push(c),
                ('(', ')') | ('[', ']') | ('{', '}') => {
                    open.pop();
                    if open.is_empty() {
                        return Ok(());
                    }
                }
                (_, ')' | ']' | '}') => return Err(out_of_place(c)),
                _ => {}
            }
        }
        Err(not_closed(open.last().copied().unwrap_or('(')))
    }

    /// Takes a text in quotes, whose first one comes next.
    fn quoted(&mut self, quote: char) -> Read {
        let mut characters = self.rest.char_indices().skip(1);
        while let Some((at, c)) = characters.next() {
            match c {
                '\\' => {
                    characters.next();
                }
                '\n' | '\r' => break,
                _ if c == quote => {
                    self.rest = &self.rest[at + 1..];
                    return Ok(());
                }
                _ => {}
            }
        }
        Err("is not a CSS selector: a quote is not closed.".to_string())
    }

    /// Why reading stopped inside the bracket `open`.
    fn stopped(&self, open: char) -> String {
        self.next().map_or_else(|| not_closed(open), out_of_place)
    }
}

/// What CSS takes for a space.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

fn is_name_letter(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

/// How many bytes the character of a name takes that `text` starts with, if it does. An escaped
/// one is a backslash with the character itself, or with its number in up to six digits and a
/// space that ends it.
fn name_character(text: &str) -> Option<usize> {
    let c = text.chars().next()?;
    if is_name_letter(c) {
        return Some(c.len_utf8());
    }
    let escaped = text.strip_prefix('\\')?;
    let digits = escaped
        .bytes()
        .take(6)
        .take_while(u8::is_ascii_hexdigit)
        .count();
    if digits > 0 {
        return Some(1 + digits + usize::from(escaped[digits..].starts_with(is_space)));
    }
    let c = escaped.chars().next()?;
    (!matches!(c, '\n' | '\r' | '\u{c}')).then(|| 1 + c.len_utf8())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_selector_a_browser_reads_is_taken() {
        for selector in [
            "div",
            "*",
            ".id-document",
            "#invoice-total",
            "iframe.payment",
            "a, button",
            "nav > ul li + li ~ li",
            "  .card  >  p\n.note ",
            "[data-secret]",
            "[data-secret='true']",
            "[ data-id = \"5\" ]",
            "a[href^=\"https\" i]",
            "[lang|=en]",
            "[class~=x]",
            "[data-x='a,b]']",
            "[data-x=\"say \\\"hi\\\"\"]",
            "input[type=text]:not([name=\"q\"])",
            ":not(.a, .b > .c)",
            "form:has(> input[type=password])",
            "tr:has(+ tr.total, .sum)",
            "li:nth-child(2n+1 of .shown)",
            ":is(.a, :not-yet-known(\"(\"), .b) > .c",
            "input:user-invalid",
            "x-card:state(open)",
            ":lang(de)",
            ".md\\:w-1\\/2",
            ".\\31 0",
            "#\\31\\30",
            ".-left.--right._under",
            ".größe",
            "名前",
            "*|a",
            "|a",
            "*|*.x",
            "[*|href]",
            "[|href]",
            "[type=\"A\"i]",
            "/* the total */ .sum",
            ".a/**/.b",
            "a/**/ b /**/> c",
        ] {
            assert_eq!(problem(selector), None, "{selector}");
        }
    }

    #[test]
    fn what_hides_nothing_is_refused_with_the_reason() {
        for (selector, reason) in [
            ("div[", "is not a CSS selector: \"[\" is not closed."),
            ("[data-x", "is not a CSS selector: \"[\" is not closed."),
            ("[data-x=", "is not a CSS selector: \"[\" is not closed."),
            ("[data-x='a'", "is not a CSS selector: \"[\" is not closed."),
            ("[data-x='a]", "is not a CSS selector: a quote is not closed."),
            (":not(.a", "is not a CSS selector: \"(\" is not closed."),
            (":is(.a", "is not a CSS selector: \"(\" is not closed."),
            (":is(a[b)", "is not a CSS selector: \")\" cannot stand there."),
            (":lang(de", "is not a CSS selector: \"(\" is not closed."),
            (":lang(a[b)", "is not a CSS selector: \")\" cannot stand there."),
            (".a /* .b", "is not a CSS selector: a comment is not closed."),
            ("", "is not a CSS selector: something is missing at its end."),
            (".a,", "is not a CSS selector: something is missing at its end."),
            (".a >", "is not a CSS selector: something is missing at its end."),
            (", .a", "is not a CSS selector: something is missing before \",\"."),
            (".a,,.b", "is not a CSS selector: something is missing before \",\"."),
            ("> .a", "is not a CSS selector: something is missing before \">\"."),
            (".a > > .b", "is not a CSS selector: something is missing before \">\"."),
            (":not()", "is not a CSS selector: something is missing before \")\"."),
            (":not(> .a)", "is not a CSS selector: something is missing before \">\"."),
            (".a)", "is not a CSS selector: \")\" cannot stand there."),
            ("//div[@id='a']", "is not a CSS selector: \"/\" cannot stand there."),
            (".a { color: red }", "is not a CSS selector: \"{\" cannot stand there."),
            (".a;", "is not a CSS selector: \";\" cannot stand there."),
            ("svg|a", "is not a CSS selector: \"|\" cannot stand there."),
            ("|.a", "is not a CSS selector: \"|\" cannot stand there."),
            ("a/**/b", "is not a CSS selector: \"b\" cannot stand there."),
            ("& > .a", "is not a CSS selector: \"&\" cannot stand there."),
            ("[data-x:5]", "is not a CSS selector: \":\" cannot stand there."),
            ("[data-x]div", "is not a CSS selector: \"d\" cannot stand there."),
            ("\".a\"", "is not a CSS selector: \"\"\" cannot stand there."),
            (".a\\", "is not a CSS selector: \"\\\" cannot stand there."),
            (".", "is not a CSS selector: a name is missing after \".\"."),
            (".a:", "is not a CSS selector: a name is missing after \":\"."),
            ("..a", "is not a CSS selector: \".\" cannot stand there."),
            (
                "#5a > b",
                "is not a CSS selector: a name cannot start with a digit. Write [id=\"5a\"].",
            ),
            (
                ".-2x",
                "is not a CSS selector: a name cannot start with a digit. Write [class~=\"-2x\"].",
            ),
            (
                "[data-id=5]",
                "is not a CSS selector: the value of an attribute has to be in quotes, such as [data-id=\"5\"].",
            ),
            (
                "p:contains('Total')",
                "is not a CSS selector: browsers do not know \":contains\".",
            ),
            (
                ".b :is(.a, p:contains('Total'))",
                "is not a CSS selector: browsers do not know \":contains\".",
            ),
            (
                ":where(.a, .b::after)",
                "finds no element: \"after\" is only drawn. Name the element it belongs to.",
            ),
            (
                "div:VISIBLE",
                "is not a CSS selector: browsers do not know \":visible\".",
            ),
            (
                ".total::before",
                "finds no element: \"before\" is only drawn. Name the element it belongs to.",
            ),
            (
                ".total:After",
                "finds no element: \"after\" is only drawn. Name the element it belongs to.",
            ),
        ] {
            assert_eq!(problem(selector).as_deref(), Some(reason), "{selector}");
        }
    }

    #[test]
    fn selectors_deep_inside_each_other_are_read_to_their_end() {
        let nested = |depth: usize| format!("{}a{}", ":not(".repeat(depth), ")".repeat(depth));
        assert_eq!(problem(&nested(MAX_DEPTH)), None);
        assert_eq!(problem(&nested(100_000)), None);
        let open = ":not(".repeat(100_000);
        assert_eq!(problem(&open), Some(not_closed('(')));
    }
}
