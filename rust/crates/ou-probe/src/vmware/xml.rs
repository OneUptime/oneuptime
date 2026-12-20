//! Strict bounded XML parser for vSphere SOAP (`vim25` and `urn:vsan`) answers
//! (`packages/Probe/Utils/VMware/VSphereXml.ts` at `9d77202ce4e`).
//!
//! Refuses `<!DOCTYPE` outright, bounds length/depth/elements, strips namespace prefixes
//! to local names, preserves raw entity-decoded element text, and locates `xsi:type`
//! regardless of prefix.

use std::collections::BTreeMap;
use thiserror::Error;

/// Bounds for XML parsing (`DEFAULT_XML_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmlLimits {
    /// Maximum input length in bytes.
    pub max_length: usize,
    /// Maximum element nesting depth.
    pub max_depth: usize,
    /// Maximum total elements parsed.
    pub max_elements: usize,
}

/// Default XML limits matching `DEFAULT_XML_LIMITS` in `VSphereXml.ts`.
pub const DEFAULT_XML_LIMITS: XmlLimits = XmlLimits {
    max_length: 64 * 1024 * 1024,
    max_depth: 64,
    max_elements: 4_000_000,
};

/// Error raised when an XML answer is malformed or violates bounds.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct XmlParseError(pub String);

/// One parsed XML element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlElement {
    /// Local element name (without namespace prefix).
    pub name: String,
    /// Attributes keyed exactly as written (so prefixed `xsi:type` is distinguishable from `type`).
    pub attributes: BTreeMap<String, String>,
    /// Child elements in document order.
    pub children: Vec<XmlElement>,
    /// Entity-decoded element text, preserving whitespace.
    pub text: String,
}

impl XmlElement {
    /// First direct child with local name `name`.
    pub fn child(&self, name: &str) -> Option<&XmlElement> {
        self.children.iter().find(|c| c.name == name)
    }

    /// All direct children with local name `name`.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlElement> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Walks a sequence of local child names (`VSphereXml.path`).
    pub fn path(&self, names: &[&str]) -> Option<&XmlElement> {
        let mut current = self;
        for name in names {
            current = current.child(name)?;
        }
        Some(current)
    }

    /// Text of the first direct child named `name` (`VSphereXml.childText`).
    pub fn child_text(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.as_str())
    }

    /// Returns the local `xsi:type` value (any prefixed `*:type` attribute), ignoring unprefixed `type`.
    pub fn xsi_type(&self) -> Option<&str> {
        for (key, value) in &self.attributes {
            if let Some((_, local)) = key.split_once(':') {
                if local == "type" {
                    return Some(local_name(value));
                }
            }
        }
        None
    }
}

/// Returns the local name after the first `:` (or the whole string if unprefixed).
pub fn local_name(qualified: &str) -> &str {
    match qualified.split_once(':') {
        Some((_, local)) => local,
        None => qualified,
    }
}

fn is_name_byte(b: u8) -> bool {
    !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>' | b'=')
}

/// Decodes standard XML named and numeric entities (`decodeXmlEntities`).
pub fn decode_xml_entities(value: &str) -> String {
    if !value.contains('&') {
        return value.to_string();
    }
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut index = 0usize;

    while index < bytes.len() {
        let Some(rel_amp) = value[index..].find('&') else {
            out.push_str(&value[index..]);
            break;
        };
        let amp = index + rel_amp;
        out.push_str(&value[index..amp]);

        let rest = &value[amp..];
        let Some(rel_semi) = rest.find(';') else {
            out.push('&');
            index = amp + 1;
            continue;
        };
        if rel_semi > 12 {
            out.push('&');
            index = amp + 1;
            continue;
        }
        let entity = &value[amp + 1..amp + rel_semi];
        let decoded: Option<char> = if let Some(hex) = entity
            .strip_prefix("#x")
            .or_else(|| entity.strip_prefix("#X"))
        {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
        } else if let Some(dec) = entity.strip_prefix('#') {
            dec.parse::<u32>().ok().and_then(char::from_u32)
        } else {
            match entity {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => None,
            }
        };

        if let Some(ch) = decoded {
            out.push(ch);
        } else {
            out.push_str(&value[amp..=amp + rel_semi]);
        }
        index = amp + rel_semi + 1;
    }

    out
}

/// Escapes XML special characters for SOAP request bodies (`escapeXml`).
pub fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn parse_attributes(source: &str) -> Result<BTreeMap<String, String>, XmlParseError> {
    let bytes = source.as_bytes();
    let mut attrs = BTreeMap::new();
    let mut index = 0usize;

    while index < bytes.len() {
        while index < bytes.len() && !is_name_byte(bytes[index]) {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let name_start = index;
        while index < bytes.len() && is_name_byte(bytes[index]) {
            index += 1;
        }
        let name = &source[name_start..index];

        while index < bytes.len() && bytes[index] <= 32 {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] != b'=' {
            continue;
        }
        index += 1;

        while index < bytes.len() && bytes[index] <= 32 {
            index += 1;
        }
        if index >= bytes.len() || !matches!(bytes[index], b'"' | b'\'') {
            return Err(XmlParseError(format!(
                "Attribute {name} has no quoted value."
            )));
        }
        let quote = bytes[index];
        let val_start = index + 1;
        let Some(rel_end) = source[val_start..].find(quote as char) else {
            return Err(XmlParseError(format!("Attribute {name} is not closed.")));
        };
        let val_end = val_start + rel_end;
        attrs.insert(
            name.to_string(),
            decode_xml_entities(&source[val_start..val_end]),
        );
        index = val_end + 1;
    }

    Ok(attrs)
}

fn find_tag_end(xml: &str, from: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut index = from;
    let mut quote: Option<u8> = None;

    while index < bytes.len() {
        let b = bytes[index];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// Parses an XML string using [`DEFAULT_XML_LIMITS`].
pub fn parse_xml(xml: &str) -> Result<XmlElement, XmlParseError> {
    parse_xml_with_limits(xml, DEFAULT_XML_LIMITS)
}

/// Parses an XML string enforcing explicit [`XmlLimits`].
pub fn parse_xml_with_limits(xml: &str, limits: XmlLimits) -> Result<XmlElement, XmlParseError> {
    if xml.len() > limits.max_length {
        return Err(XmlParseError(format!(
            "The answer is {} characters long, more than the {} read.",
            xml.len(),
            limits.max_length
        )));
    }

    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let mut stack: Vec<XmlElement> = vec![XmlElement {
        name: "#document".to_string(),
        attributes: BTreeMap::new(),
        children: Vec::new(),
        text: String::new(),
    }];
    let mut element_count = 0usize;
    let mut index = 0usize;

    while index < xml.len() {
        let Some(rel_start) = xml[index..].find('<') else {
            if stack.len() > 1 {
                if let Some(current) = stack.last_mut() {
                    current.text.push_str(&decode_xml_entities(&xml[index..]));
                }
            }
            break;
        };
        let tag_start = index + rel_start;

        if tag_start > index && stack.len() > 1 {
            if let Some(current) = stack.last_mut() {
                current
                    .text
                    .push_str(&decode_xml_entities(&xml[index..tag_start]));
            }
        }

        let rest = &xml[tag_start..];
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(rel_end) = after.find("?>") else {
                return Err(XmlParseError(
                    "A processing instruction is not closed.".to_string(),
                ));
            };
            index = tag_start + 2 + rel_end + 2;
            continue;
        }

        if let Some(after) = rest.strip_prefix("<!--") {
            let Some(rel_end) = after.find("-->") else {
                return Err(XmlParseError("A comment is not closed.".to_string()));
            };
            index = tag_start + 4 + rel_end + 3;
            continue;
        }

        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let Some(rel_end) = after.find("]]>") else {
                return Err(XmlParseError("A CDATA section is not closed.".to_string()));
            };
            if stack.len() > 1 {
                if let Some(current) = stack.last_mut() {
                    current.text.push_str(&after[..rel_end]);
                }
            }
            index = tag_start + 9 + rel_end + 3;
            continue;
        }

        if rest.starts_with("<!") {
            return Err(XmlParseError(
                "The answer declares a DOCTYPE, which a vSphere answer never does.".to_string(),
            ));
        }

        if let Some(after) = rest.strip_prefix("</") {
            let Some(rel_end) = after.find('>') else {
                return Err(XmlParseError("A closing tag is not closed.".to_string()));
            };
            let close_name = local_name(after[..rel_end].trim());
            let current_name = stack.last().map(|e| e.name.as_str()).unwrap_or_default();
            if stack.len() <= 1 || current_name != close_name {
                return Err(XmlParseError(format!(
                    "Closing tag </{close_name}> does not match <{current_name}>."
                )));
            }
            if let Some(completed) = stack.pop() {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(completed);
                }
            }
            index = tag_start + 2 + rel_end + 1;
            continue;
        }

        let Some(tag_end) = find_tag_end(xml, tag_start + 1) else {
            return Err(XmlParseError("A start tag is not closed.".to_string()));
        };
        let is_self_closing = tag_end > tag_start + 1 && xml.as_bytes()[tag_end - 1] == b'/';
        let content_end = if is_self_closing {
            tag_end - 1
        } else {
            tag_end
        };
        let content = &xml[tag_start + 1..content_end];

        let mut name_end = 0usize;
        let content_bytes = content.as_bytes();
        while name_end < content_bytes.len() && is_name_byte(content_bytes[name_end]) {
            name_end += 1;
        }
        let qualified_name = &content[..name_end];
        if qualified_name.is_empty() {
            return Err(XmlParseError("A start tag has no name.".to_string()));
        }

        element_count += 1;
        if element_count > limits.max_elements {
            return Err(XmlParseError(format!(
                "The answer has more than {} elements.",
                limits.max_elements
            )));
        }

        let element = XmlElement {
            name: local_name(qualified_name).to_string(),
            attributes: parse_attributes(&content[name_end..])?,
            children: Vec::new(),
            text: String::new(),
        };

        if is_self_closing {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(element);
            }
        } else {
            if stack.len() > limits.max_depth {
                return Err(XmlParseError(format!(
                    "The answer nests deeper than {} elements.",
                    limits.max_depth
                )));
            }
            stack.push(element);
        }

        index = tag_end + 1;
    }

    if stack.len() > 1 {
        let open_name = stack.last().map(|e| e.name.as_str()).unwrap_or_default();
        return Err(XmlParseError(format!(
            "The answer ends inside <{open_name}>."
        )));
    }

    let root = stack.into_iter().next();
    root.and_then(|r| r.children.into_iter().next())
        .ok_or_else(|| XmlParseError("The answer is not XML.".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_soap_envelope_entities_cdata_and_xsi_type() -> Result<(), XmlParseError> {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <soapenv:Body>
    <!-- comment -->
    <val _XMLSchema-instance:type="vim:ArrayOfString" type="ignored">
      <item>A &amp; B &#x26; <![CDATA[<raw>]]></item>
      <empty/>
    </val>
  </soapenv:Body>
</soapenv:Envelope>"#;
        let doc = parse_xml(xml)?;
        assert_eq!(doc.name, "Envelope");
        let val = doc
            .path(&["Body", "val"])
            .ok_or_else(|| XmlParseError("missing val".to_string()))?;
        assert_eq!(val.xsi_type(), Some("ArrayOfString"));
        assert_eq!(val.child_text("item"), Some("A & B & <raw>"));
        assert!(val.child("empty").is_some());
        Ok(())
    }

    #[test]
    fn rejects_doctype_and_depth_and_element_limits() {
        let doctype = r#"<!DOCTYPE foo [<!ENTITY x "y">]><root/>"#;
        assert!(parse_xml(doctype).is_err());

        let deep = "<a><b><c/></b></a>";
        let err = parse_xml_with_limits(
            deep,
            XmlLimits {
                max_length: 1000,
                max_depth: 1,
                max_elements: 100,
            },
        );
        assert!(err.is_err());

        let many = "<a><b/><c/></a>";
        let err = parse_xml_with_limits(
            many,
            XmlLimits {
                max_length: 1000,
                max_depth: 10,
                max_elements: 2,
            },
        );
        assert!(err.is_err());
    }
}
