//! The page Node's identity routes answer a person with, rather than JSON:
//! `FeatureSet/Identity/Views/Message.ejs`, as `Response.render` renders it
//! with a title and a sentence.
//!
//! `message_page.html` is Node's own rendering of that view with the
//! installation's default branding (OneUptime's name, logo and favicons),
//! with `{{title}}` and `{{message}}` where the two go, so the page is
//! Node's byte for byte. An Enterprise installation's own branding
//! (`getProductBrandingViewVariables`) is not drawn: this crate is not told it.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

const TEMPLATE: &str = include_str!("message_page.html");
const TITLE_SLOT: &str = "{{title}}";
const MESSAGE_SLOT: &str = "{{message}}";

/// The page with `title` and `message`, each escaped as EJS's `<%= %>`
/// escapes text. Each is put in once, so neither can fill the other's slot.
pub fn render(title: &str, message: &str) -> String {
    let message = escape(message);
    TEMPLATE
        .split(TITLE_SLOT)
        .map(|part| part.replace(MESSAGE_SLOT, &message))
        .collect::<Vec<_>>()
        .join(&escape(title))
}

/// The page as Node's `Response.render` answers it: `200`, as HTML, here
/// with `Response.setNoCacheHeaders`' headers, which every route that
/// renders it sets.
pub fn response(title: &str, message: &str) -> Response {
    let mut page = (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        render(title, message),
    )
        .into_response();
    set_no_cache_headers(&mut page);
    page
}

/// Node's `Response.setNoCacheHeaders`: nothing on the way keeps the answer.
pub fn set_no_cache_headers(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
}

/// EJS's `escapeXML`: `&`, `<`, `>`, `"` and `'` as entities.
pub(crate) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&#34;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::render;

    /// The title and sentence as EJS's `<%= %>` writes them: Node rendered
    /// `Message.ejs` with this title and sentence to the same text. Neither
    /// fills the other's slot.
    #[test]
    fn the_title_and_sentence_are_escaped_as_ejs_escapes_them() {
        let page = render("A <b>&'\" {{message}}", "x<y>&'\"z {{title}}");
        let title = "A &lt;b&gt;&amp;&#39;&#34; {{message}}";
        let sentence = "x&lt;y&gt;&amp;&#39;&#34;z {{title}}";
        assert!(page.contains(&format!("<title> {title} </title>")));
        assert!(page.contains(&format!("dark:text-slate-50\">{title}</h2>")));
        assert!(page.contains(&format!("dark:text-slate-300\">{sentence}</p>")));
    }
}
