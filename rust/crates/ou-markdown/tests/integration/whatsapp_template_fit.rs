//! WhatsApp template variables held to what Meta takes, as Node's
//! `Utils/WhatsAppTemplateFit.ts` holds them. The expected values are what
//! the Node function returns for the same template and variables.

use ou_markdown::fit_whatsapp_template_variables;
use std::collections::HashMap;

fn variables(pairs: &[(&str, String)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect()
}

#[test]
fn placeholder_with_no_value_is_left_alone() {
    let fitted = fit_whatsapp_template_variables(
        "Hi {{name}} {{title}}",
        &variables(&[("title", "T".repeat(2_000))]),
    );
    assert_eq!(
        fitted,
        variables(&[("title", format!("{}…", "T".repeat(917)))])
    );
}

#[test]
fn placeholder_right_after_a_brace_is_read() {
    // Node's pattern is tried again from the next character, so "{{{title}}}"
    // holds "{{title}}".
    let fitted =
        fit_whatsapp_template_variables("{{{title}}}", &variables(&[("title", "T".repeat(2_000))]));
    assert_eq!(
        fitted,
        variables(&[("title", format!("{}…", "T".repeat(918)))])
    );
}

#[test]
fn variable_used_twice_is_cut_for_both_and_a_link_is_never_cut() {
    let link = format!("HTTPS://x.test/{}", "p".repeat(300));
    let fitted = fit_whatsapp_template_variables(
        "Incident {{title}} - {{ title }} at {{link}}",
        &variables(&[("title", "T".repeat(2_000)), ("link", link.clone())]),
    );
    assert_eq!(
        fitted,
        variables(&[("title", format!("{}…", "T".repeat(310))), ("link", link)])
    );
}
