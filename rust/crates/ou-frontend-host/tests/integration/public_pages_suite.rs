//! Pins `ou_frontend_host::public_pages` to the Node rules it ports, by what Node's own code
//! answers: fixtures/node_rules.json holds the answers of
//! `CustomDomainResolutionCache.normalizeHostname`, `Domain.isValidDomain`,
//! `normalizeStatusPageHost`, `getStatusPageBootstrap(ScriptJson)`, `getStatusPageLanguageHead`,
//! the theme and style heads, `isSearchEngineIndexingAllowed`,
//! `getStatusPageCustomCodeClasses`, `decodeCharacterReferences` and
//! `isPrimaryStatusPageHost`, run under Node (jest) on the inputs it lists.

use ou_frontend_host::public_pages::{
    custom_domain_name, decode_character_references, express_hostname, is_primary_status_page_host,
    is_search_engine_indexing_allowed, is_uuid, is_valid_domain, normalize_status_page_host,
    public_page_theme_setting, request_hostname, status_page_custom_code_classes,
    status_page_favicon_url, status_page_language_head, status_page_style_setting, strip_port,
    StatusPageBootstrap,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What Node answered, by rule.
fn node() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("../fixtures/node_rules.json"))
}

/// The cases Node answered for `rule`: each an array of its inputs, then its answer.
fn cases<'a>(node: &'a Value, rule: &str) -> Result<&'a Vec<Value>, String> {
    node.get(rule)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("no answers for {rule}"))
}

/// The text at `index` of a case.
fn text(case: &Value, index: usize) -> Result<&str, String> {
    case.get(index)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("no text at {index} of {case}"))
}

/// The answer at `index` of a case, a text or `null`.
fn optional_text(case: &Value, index: usize) -> Option<&str> {
    case.get(index).and_then(Value::as_str)
}

#[test]
fn a_host_is_read_as_node_reads_it() -> TestResult {
    let node = node()?;
    for case in cases(&node, "customDomainName")? {
        let host = text(case, 0)?;
        assert_eq!(custom_domain_name(host), text(case, 1)?, "{host:?}");
    }
    for case in cases(&node, "isValidDomain")? {
        let host = text(case, 0)?;
        let answer = case.get(1).and_then(Value::as_bool);
        assert_eq!(Some(is_valid_domain(host)), answer, "{host:?}");
    }
    for case in cases(&node, "normalizeStatusPageHost")? {
        let host = text(case, 0)?;
        let answer = normalize_status_page_host(host);
        assert_eq!(answer.as_deref(), optional_text(case, 1), "{host:?}");
    }
    Ok(())
}

/// Express's `req.hostname` (express/lib/request.js): the `Host` header up to its port, a
/// bracketed IPv6 address with its brackets, its case kept.
#[test]
fn a_hostname_is_read_as_express_reads_it() {
    for (host, hostname) in [
        ("Status.Acme.Test:8443", "Status.Acme.Test"),
        ("status.acme.test", "status.acme.test"),
        ("[::1]:443", "[::1]"),
        ("[::1]", "[::1]"),
        ("::1", ""),
        ("a:b:c", "a"),
        ("", ""),
    ] {
        assert_eq!(express_hostname(host), hostname, "{host:?}");
    }
    // Node's page data falls back to the `Host` value where Express's hostname is empty.
    for (host, hostname) in [
        ("::1", "::1"),
        (":443", ":443"),
        ("[::1]:443", "[::1]"),
        ("status.acme.test:8443", "status.acme.test"),
        ("", ""),
    ] {
        assert_eq!(request_hostname(host), hostname, "{host:?}");
    }
    assert_eq!(strip_port(" [::1]:443 "), "[::1]");
    assert_eq!(strip_port("a:b:c"), "a:b:c");
}

#[test]
fn a_pages_bootstrap_is_written_as_node_writes_it() -> TestResult {
    let node = node()?;
    let id = "5f3c3b2a-1d4e-4f6a-8b7c-9d0e1f2a3b4c";
    for case in cases(&node, "statusPageBootstrapScriptJson")? {
        let host = text(case, 0)?;
        let open = case.get(1).and_then(Value::as_bool).ok_or("open")?;
        let written = StatusPageBootstrap::for_page(id, host, open).map(|page| page.script_json());
        assert_eq!(
            written.as_deref(),
            optional_text(case, 2),
            "{host:?} {open}"
        );
    }
    for case in cases(&node, "bootstrapIds")? {
        let asked = text(case, 0)?;
        let bootstrap = StatusPageBootstrap::for_page(asked, "a.test", true);
        let expected = case.get(1).cloned().unwrap_or(Value::Null);
        assert_eq!(serde_json::to_value(bootstrap)?, expected, "{asked:?}");
        assert_eq!(is_uuid(asked), !expected.is_null(), "{asked:?}");
    }
    Ok(())
}

#[test]
fn a_pages_head_is_written_as_node_writes_it() -> TestResult {
    let node = node()?;
    for case in cases(&node, "languageHead")? {
        let asked = optional_text(case, 0);
        let (lang, dir) = status_page_language_head(asked);
        assert_eq!(
            (lang.as_str(), dir),
            (text(case, 1)?, text(case, 2)?),
            "{asked:?}"
        );
    }
    for (rule, setting) in [
        (
            "statusPageTheme",
            public_page_theme_setting as fn(Option<&str>) -> &'static str,
        ),
        ("dashboardTheme", public_page_theme_setting),
        ("statusPageStyle", status_page_style_setting),
    ] {
        for case in cases(&node, rule)? {
            let asked = optional_text(case, 0);
            assert_eq!(setting(asked), text(case, 1)?, "{rule} {asked:?}");
        }
    }
    assert_eq!(
        node.get("dashboardThemeOfNone").and_then(Value::as_str),
        Some("system")
    );
    for case in cases(&node, "searchEngineIndexing")? {
        let path = text(case, 0)?;
        // The column is a boolean: Node's answers for other values are not the port's.
        let flag = match case.get(1) {
            Some(Value::Bool(flag)) => Some(*flag),
            Some(Value::Null) => None,
            _ => continue,
        };
        let allowed = case.get(2).and_then(Value::as_bool).ok_or("allowed")?;
        let is_preview = path.contains("/status-page/");
        assert_eq!(
            is_search_engine_indexing_allowed(is_preview, flag),
            allowed,
            "{path} {flag:?}"
        );
    }
    assert_eq!(
        status_page_favicon_url("a.test"),
        "/status-page-api/favicon/a.test"
    );
    Ok(())
}

#[test]
fn the_classes_a_pages_code_writes_are_read_as_node_reads_them() -> TestResult {
    let node = node()?;
    let classes = |answer: Option<&Value>| -> Option<Vec<String>> {
        let answer = answer?.as_array()?;
        Some(
            answer
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect(),
        )
    };
    for case in cases(&node, "customCodeClasses")? {
        let html = text(case, 0)?;
        let read = status_page_custom_code_classes(Some(html), None, None);
        assert_eq!(read, classes(case.get(1)), "{html:?}");
    }
    for case in cases(&node, "customCodeClassesFooter")? {
        let html = text(case, 0)?;
        let read =
            status_page_custom_code_classes(Some(r#"<i class="head">"#), Some(html), Some("  "));
        assert_eq!(read, classes(case.get(1)), "{html:?}");
    }
    for case in cases(&node, "customCodeClassesScript")? {
        let script = text(case, 0)?;
        let read = status_page_custom_code_classes(Some(r#"<i class="x">"#), None, Some(script));
        assert_eq!(read, classes(case.get(1)), "{script:?}");
    }
    // As many classes as are kept, one more, and more characters than are kept.
    let many: Vec<String> = (0..1001).map(|i| format!("c{i}")).collect();
    let kept = format!(r#"<i class="{}">"#, many[..1000].join(" "));
    let read = status_page_custom_code_classes(Some(&kept), None, None);
    assert_eq!(read.map(|read| read.len()), Some(1000));
    let too_many = format!(r#"<i class="{}">"#, many.join(" "));
    assert_eq!(
        status_page_custom_code_classes(Some(&too_many), None, None),
        None
    );
    let long = format!(r#"<i class="0{w} 1{w}">"#, w = "w".repeat(8200));
    assert_eq!(
        status_page_custom_code_classes(Some(&long), None, None),
        None
    );
    let limits = cases(&node, "customCodeClassesLimits")?;
    let node_kept = limits
        .first()
        .and_then(|case| case.get(1))
        .and_then(Value::as_u64);
    assert_eq!(node_kept, Some(1000));
    assert!(limits
        .iter()
        .skip(1)
        .all(|case| case.get(1) == Some(&Value::Null)));
    assert_eq!(
        status_page_custom_code_classes(None, None, None),
        Some(Vec::new())
    );

    for case in cases(&node, "decodeCharacterReferences")? {
        let encoded = text(case, 0)?;
        assert_eq!(
            decode_character_references(encoded),
            text(case, 1)?,
            "{encoded:?}"
        );
    }
    Ok(())
}

/// A status page's bootstrap goes into a `<script>` of its page: whatever its host holds, it
/// ends or hides nothing there (`Common/Utils/InlineScriptJson.ts`).
#[test]
fn a_pages_bootstrap_is_escaped_for_the_script_it_is_written_in() {
    let bootstrap = StatusPageBootstrap {
        status_page_id: "sp-1".to_string(),
        host: "</script><!--&\u{2028}\u{2029}".to_string(),
        is_open_to_everyone: false,
    };
    assert_eq!(
        bootstrap.script_json(),
        concat!(
            r#"{"statusPageId":"sp-1","host":"\u003c/script\u003e\u003c!--\u0026\u2028\u2029","#,
            r#""isOpenToEveryone":false}"#,
        )
    );
}

#[test]
fn a_pages_own_html_is_read_once_from_start_to_end() {
    let classes = |html: &str| status_page_custom_code_classes(Some(html), None, None);
    for html in [
        r#"<p class="lead">Gone on Monday = 2 &amp;c</p>"#,
        r#"<p on=1 class="lead" title="on">on</p>"#,
        "<p class=lead&#65&;>& ;&lead</p>",
    ] {
        let kept = classes(html).unwrap_or_default();
        assert!(
            kept.iter().any(|class| class.starts_with("lead")),
            "{html}: {kept:?}"
        );
    }
    for html in [
        "<p onclick=run()>",
        "<p/onclick = run()>",
        "<p title='a'ONCLICK=run()>",
        "<a href='java&#115;cript:run()'>",
        "<a href='java&#x73;cript:run()'>",
    ] {
        assert_eq!(classes(html), None, "{html}");
    }
    for piece in ["&", "&a", "on", " on", " one"] {
        let html = piece.repeat((8 << 20) / piece.len());
        assert_eq!(classes(&html), Some(Vec::new()), "{piece}");
    }
}

#[test]
fn the_installations_own_hosts_are_told_as_node_tells_them() -> TestResult {
    let node = node()?;
    for case in cases(&node, "isPrimaryStatusPageHost")? {
        let (configured, asked) = (text(case, 0)?, text(case, 1)?);
        let answer = case.get(2).and_then(Value::as_bool).ok_or("answer")?;
        assert_eq!(
            is_primary_status_page_host(asked, configured),
            answer,
            "HOST={configured:?} {asked:?}"
        );
    }
    Ok(())
}
