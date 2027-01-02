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
/// that posts the link back, in the `fields` it is made of, and with a
/// `codeLabel` the code it asks for, with its `codeHint`, its `noCodeHint`
/// and its `codeRefusal`; and with a `linkUrl`, a link on.
pub fn render(vars: &Value) -> String {
    let read = |key: &str| escape(vars.get(key).and_then(Value::as_str).unwrap_or_default());
    let action = read("formAction");
    let form = match action.is_empty() {
        true => String::new(),
        false => {
            let mut fields = hidden_fields(&vars["fields"]);
            let label = read("codeLabel");
            if !label.is_empty() {
                let hints = [read("codeHint"), read("noCodeHint")];
                fields.push_str(&code_field(&label, &hints, &read("codeRefusal")));
            }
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

/// What the form posts of `fields`, by their names: what its link carries.
fn hidden_fields(fields: &Value) -> String {
    let fields = fields.as_object().into_iter().flatten();
    fields
        .map(|(name, value)| {
            let value = escape(value.as_str().unwrap_or_default());
            format!("                            <input type=\"hidden\" name=\"{name}\" value=\"{value}\" />\n")
        })
        .collect()
}

/// The field of the code an account's second step asks for, with where to find one, what to do
/// without one, and what was wrong with the last one.
fn code_field(label: &str, [hint, no_code_hint]: &[String; 2], refusal: &str) -> String {
    let (refused, described_by) = match refusal.is_empty() {
        true => (String::new(), "sso-confirmation-code-hint"),
        false => (
            format!(
                "                            <p id=\"sso-confirmation-code-error\" role=\"alert\" data-testid=\"sso-confirmation-code-error\" class=\"mt-1 text-sm text-red-700 dark:text-red-300\">{refusal}</p>\n"
            ),
            "sso-confirmation-code-error sso-confirmation-code-hint",
        ),
    };
    format!(
        concat!(
            "                            <label for=\"sso-confirmation-code\" class=\"block text-sm font-medium text-gray-700 dark:text-slate-200\">{label}</label>\n",
            "                            <input id=\"sso-confirmation-code\" name=\"code\" type=\"text\" required autofocus autocomplete=\"one-time-code\" autocapitalize=\"none\" spellcheck=\"false\" aria-describedby=\"{described_by}\" aria-invalid=\"{is_invalid}\" data-testid=\"sso-confirmation-code\"\n",
            "                                class=\"mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900 shadow-sm dark:border-slate-600 dark:bg-slate-900 dark:text-slate-50\" />\n",
            "{refused}",
            "                            <p id=\"sso-confirmation-code-hint\" class=\"mt-1 text-sm text-gray-500 dark:text-slate-400\">{hint}</p>\n",
            "                            <p data-testid=\"sso-confirmation-no-code\" class=\"mt-2 mb-6 text-sm text-gray-500 dark:text-slate-400\">{no_code_hint}</p>\n",
        ),
        label = label,
        described_by = described_by,
        is_invalid = !refusal.is_empty(),
        refused = refused,
        hint = hint,
        no_code_hint = no_code_hint,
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
            "fields": { "token": "tok", "signature": "sig" },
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

    /// The code's field is there when a code is asked for, with what was wrong with the last one,
    /// and a browser does not send the form without it.
    #[test]
    fn a_code_is_asked_for_with_its_refusal() {
        let page = |label: &str, refusal: &str| {
            render(&json!({
                "title": "Confirm single sign-on.",
                "message": "Allow it?",
                "formAction": "/confirm",
                "fields": { "token": "tok", "state": "<\"s\">" },
                "codeLabel": label,
                "codeHint": "An app's <code>",
                "noCodeHint": "No <code>?",
                "codeRefusal": refusal,
                "buttonText": "Confirm Sign-In",
            }))
        };
        assert!(!page("", "").contains("sso-confirmation-code"));
        for field in [
            r#"name="token" value="tok""#,
            r#"name="state" value="&lt;&#34;s&#34;&gt;""#,
        ] {
            assert!(page("", "").contains(field), "{field}");
        }
        let asked = page("Two-Factor Code", "");
        assert!(asked.contains(r#"name="code" type="text" required"#));
        assert!(asked.contains(">Two-Factor Code</label>"));
        for hint in [
            "An app&#39;s &lt;code&gt;</p>",
            r#"data-testid="sso-confirmation-no-code""#,
            "No &lt;code&gt;?</p>",
        ] {
            assert!(asked.contains(hint), "{hint}: {asked}");
        }
        assert!(!asked.contains("sso-confirmation-code-error"));
        let refused = page("Two-Factor Code", "That code is not right.");
        assert!(refused.contains(">That code is not right.</p>"));
        assert!(refused.contains(r#"aria-invalid="true""#));
    }
}
