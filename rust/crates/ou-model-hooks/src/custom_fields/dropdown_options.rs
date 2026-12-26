//! The options of a dropdown field, as its `dropdownOptions` keeps them
//! (`CustomFieldDropdownOption.ts`): one to a line or, once one of them has a color, a JSON list.

use crate::js;
use serde_json::Value;

/// An option: the text that records keep of it, and the color it is shown in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DropdownOption {
    pub(crate) value: String,
    pub(crate) color: Option<String>,
}

impl DropdownOption {
    fn read(entry: &Value) -> Option<Self> {
        let (text, color) = match entry {
            Value::Object(option) => {
                let text = option.get("value").filter(|text| !text.is_null());
                (text.or_else(|| option.get("label"))?, option.get("color"))
            }
            text => (text, None),
        };
        let value = js::trim(text.as_str()?);
        (!value.is_empty()).then(|| Self {
            value: value.to_string(),
            color: color.and_then(Value::as_str).and_then(hex_color),
        })
    }
}

/// A color as options keep it: `#` and six digits.
fn hex_color(color: &str) -> Option<String> {
    let color = js::trim(color).to_ascii_lowercase();
    let digits = color.strip_prefix('#')?;
    let is_hex = digits.len() == 6 && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
    is_hex.then_some(color)
}

/// The options that `dropdownOptions` lists.
pub(crate) fn read(listed: Option<&str>) -> Vec<DropdownOption> {
    let listed = js::trim(listed.unwrap_or_default());
    // An option's text may start with a bracket too: only a list with a color is one.
    if let Some(Value::Array(entries)) = listed
        .starts_with('[')
        .then(|| serde_json::from_str(listed).ok())
        .flatten()
    {
        if entries.iter().any(|entry| entry.get("color").is_some()) {
            return entries.iter().filter_map(DropdownOption::read).collect();
        }
    }
    listed
        .split('\n')
        .filter_map(|line| DropdownOption::read(&Value::from(line)))
        .collect()
}

/// The texts of the options that `dropdownOptions` lists.
pub(crate) fn values(listed: Option<&str>) -> Vec<String> {
    read(listed)
        .into_iter()
        .map(|option| option.value)
        .collect()
}

/// `options` as `dropdownOptions` lists them.
pub(super) fn listed(options: &[DropdownOption]) -> String {
    if options.iter().all(|option| option.color.is_none()) {
        let values: Vec<&str> = options.iter().map(|option| option.value.as_str()).collect();
        return values.join("\n");
    }
    let entry = |option: &DropdownOption| {
        let value = Value::from(option.value.as_str());
        match &option.color {
            Some(color) => format!(r#"{{"value":{value},"color":"{color}"}}"#),
            None => format!(r#"{{"value":{value}}}"#),
        }
    };
    format!(
        "[{}]",
        options.iter().map(entry).collect::<Vec<_>>().join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(value: &str, color: Option<&str>) -> DropdownOption {
        DropdownOption {
            value: value.to_string(),
            color: color.map(str::to_string),
        }
    }

    #[test]
    fn options_are_listed_one_to_a_line_or_with_their_colors() {
        let plain = [option("Facility A", None), option("[B]", None)];
        assert_eq!(read(Some(" Facility A \n\n[B]\n")), plain);
        assert_eq!(listed(&plain), "Facility A\n[B]");

        let colored = [option("High", Some("#ff0000")), option("\"Low\"", None)];
        let list = r##"[{"value": " High ", "color": "#FF0000"}, "\"Low\"", {"value": ""}, 4]"##;
        assert_eq!(read(Some(list)), colored);
        let text = r##"[{"value":"High","color":"#ff0000"},{"value":"\"Low\""}]"##;
        assert_eq!(listed(&colored), text);
        assert_eq!(read(Some(text)), colored);

        // An older list names its options by a label; what is no color is none.
        let labelled = r#"[{"label": "High", "color": "red"}, {"value": null, "label": "Low"}]"#;
        assert_eq!(
            read(Some(labelled)),
            [option("High", None), option("Low", None)]
        );
        // Texts that look like a list, in a list without a color.
        for line in ["[1, 2]", r#"["High"]"#, "[High"] {
            assert_eq!(values(Some(line)), [line]);
        }
        assert_eq!(read(None), []);
        assert_eq!(read(Some("  ")), []);
    }
}
