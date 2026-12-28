//! The pages a project's single sign-on confirmation link opens and ends
//! on, rather than JSON: `FeatureSet/Identity/Views/SsoSignInConfirmation.ejs`,
//! as `Response.render` renders it with the route's variables.
//!
//! `confirmation_page.html` is Node's own rendering of that view with the
//! installation's default branding, with `{{title}}` and `{{message}}`
//! where the two go, and `{{form}}` and `{{link}}` where the view's button
//! and link go when the page has them, so the page is Node's byte for
//! byte. An Enterprise installation's own branding is not drawn: this
//! crate is not told it.

use crate::message_page::escape;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

const TEMPLATE: &str = include_str!("confirmation_page.html");

/// The page of `vars`, the view's variables, each escaped as EJS's `<%= %>`
/// escapes text: its `title` and `message`; with a `formAction`, a button
/// that posts the link back - a new account's `account`, or an account's
/// `token` and `signature`; and with a `linkUrl`, a link on.
pub fn render(vars: &Value) -> String {
    let read = |key: &str| escape(vars.get(key).and_then(Value::as_str).unwrap_or_default());
    let (action, account) = (read("formAction"), read("account"));
    let form = match (action.is_empty(), account.is_empty()) {
        (true, _) => String::new(),
        (false, false) => form(&action, &account_field(&account), &read("buttonText")),
        (false, true) => {
            let fields = signed_fields(&read("token"), &read("signature"));
            form(&action, &fields, &read("buttonText"))
        }
    };
    let link_url = read("linkUrl");
    let link = match link_url.is_empty() {
        true => String::new(),
        false => link(&link_url, &read("linkText")),
    };
    fill(
        TEMPLATE,
        &[
            ("{{title}}", &read("title")),
            ("{{message}}", &read("message")),
            ("{{form}}", &form),
            ("{{link}}", &link),
        ],
    )
}

/// The page as Node's `Response.render` answers it: `200`, as HTML.
pub fn response(vars: &Value) -> Response {
    let html = HeaderValue::from_static("text/html; charset=utf-8");
    (StatusCode::OK, [(header::CONTENT_TYPE, html)], render(vars)).into_response()
}

/// `text` with each slot of `slots` filled, in turn: a value put in is not
/// read again, so none can fill a slot of its own.
fn fill(text: &str, slots: &[(&str, &str)]) -> String {
    match slots.split_first() {
        None => text.to_string(),
        Some(((slot, value), rest)) => text
            .split(slot)
            .map(|part| fill(part, rest))
            .collect::<Vec<_>>()
            .join(value),
    }
}

/// The view's form: a POST behind a button, never a GET that acts, as a
/// mail scanner opens the links in an email before its person does.
fn form(action: &str, fields: &str, button: &str) -> String {
    format!(
        concat!(
            "                        \n",
            "                        <form method=\"POST\" action=\"{action}\" class=\"mt-6\">\n",
            "                            \n",
            "{fields}",
            "                            \n",
            "                            <button type=\"submit\" data-testid=\"sso-confirmation-submit\"\n",
            "                                class=\"inline-flex w-full justify-center rounded-md bg-indigo-600 px-4 py-2 text-sm font-semibold text-white shadow-sm hover:bg-indigo-700\">\n",
            "                                {button}\n",
            "                            </button>\n",
            "                        </form>\n",
            "                        \n",
        ),
        action = action,
        fields = fields,
        button = button,
    )
}

/// What a new account's form posts: the signed sign-in its link carries.
fn account_field(account: &str) -> String {
    format!(
        concat!(
            "                            \n",
            "                            <input type=\"hidden\" name=\"account\" value=\"{account}\" />\n",
        ),
        account = account,
    )
}

/// What an account's form posts: the link's token and its signature.
fn signed_fields(token: &str, signature: &str) -> String {
    format!(
        concat!(
            "                            <input type=\"hidden\" name=\"token\" value=\"{token}\" />\n",
            "                            <input type=\"hidden\" name=\"signature\" value=\"{signature}\" />\n",
        ),
        token = token,
        signature = signature,
    )
}

/// The view's link on, once a confirmation is done.
fn link(url: &str, text: &str) -> String {
    format!(
        concat!(
            "                        <div class=\"mt-6\">\n",
            "                            <a href=\"{url}\" data-testid=\"sso-confirmation-link\"\n",
            "                                class=\"inline-flex w-full justify-center rounded-md bg-indigo-600 px-4 py-2 text-sm font-semibold text-white shadow-sm hover:bg-indigo-700\">\n",
            "                                {text}\n",
            "                            </a>\n",
            "                        </div>\n",
            "                        \n",
        ),
        url = url,
        text = text,
    )
}

#[cfg(test)]
mod tests {
    use super::render;
    use serde_json::json;

    /// Single sign-on confirmation pages carry signed link parameters in their URL (#13780, #21225):
    /// `<meta name="referrer" content="no-referrer" />` must appear once, right after
    /// `<meta charset="utf-8" />` and before any `<script>`, `<link>`, `<img>`, `<a>`, or `<form>`.
    #[test]
    fn confirmation_page_places_no_referrer_meta_before_subresources(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let html = render(&json!({
            "title": "Confirm sign-in",
            "message": "Continue signing in to OneUptime.",
            "formAction": "/api/identity/sso-sign-in-confirmation/confirm",
            "token": "tok",
            "signature": "sig",
            "buttonText": "Continue",
            "linkUrl": "https://example.com/dashboard",
            "linkText": "Open Dashboard",
        }));
        let tag = r#"<meta name="referrer" content="no-referrer" />"#;
        assert_eq!(html.matches(tag).count(), 1);
        let charset = html
            .find(r#"<meta charset="utf-8" />"#)
            .ok_or("missing charset meta")?;
        let referrer = html.find(tag).ok_or("missing no-referrer meta")?;
        let head_end = html.find("</head>").ok_or("missing </head>")?;
        assert!(charset < referrer && referrer < head_end);
        for subresource in ["<script", "<link ", "<img ", "<a ", "<form "] {
            let pos = html
                .find(subresource)
                .ok_or_else(|| format!("expected {subresource} in confirmation page"))?;
            assert!(
                referrer < pos,
                "no-referrer meta must precede {subresource} in confirmation page"
            );
        }
        Ok(())
    }
}
