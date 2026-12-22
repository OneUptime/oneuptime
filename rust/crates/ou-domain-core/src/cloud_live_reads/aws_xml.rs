//! A small XML reader for AWS's query protocol answers (Node's `LiveRead/AwsXml.ts`).
//!
//! EC2, RDS, Auto Scaling and Elastic Load Balancing answer in XML. This reads the part of XML
//! those answers use into a tree of elements:
//!
//! - elements, nested, with their text (the five named entities and numeric character
//!   references decoded) and CDATA sections (as they are);
//! - attributes are skipped (AWS puts only xmlns there), and a namespace prefix is dropped from
//!   an element's name;
//! - the XML declaration, processing instructions and comments are skipped; a DOCTYPE is
//!   refused, so no entity a document declares is ever expanded.
//!
//! It reads in one pass, finding each `<` and `>` and never with a regular expression, so its
//! time is linear in the answer whatever its shape; and it refuses an answer longer, deeper or
//! with more elements than a describe call's ever is ([`AwsXmlError`]), rather than holding it.

use super::format::utf16_len;

pub const AWS_XML_MAX_LENGTH: usize = 16 * 1024 * 1024;
pub const AWS_XML_MAX_DEPTH: usize = 64;
pub const AWS_XML_MAX_ELEMENTS: usize = 200_000;
/// The longest entity read (`&#x10FFFF;` is the longest one decoded).
const MAX_ENTITY_LENGTH: usize = 12;

/// One element: its name without its namespace prefix ("DBInstance", "item"), its element
/// children, and its own text, entities decoded and trimmed ("" for an element of elements).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AwsXmlElement {
    pub name: String,
    pub children: Vec<AwsXmlElement>,
    pub text: String,
}

/// Why an answer was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsXmlError(pub String);

impl std::fmt::Display for AwsXmlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// JavaScript's `String.prototype.trim`: its white space and line terminators.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// `decodeEntity`: one entity's text, or `None` when it is not one this reader decodes.
fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "lt" => return Some("<".to_string()),
        "gt" => return Some(">".to_string()),
        "amp" => return Some("&".to_string()),
        "quot" => return Some("\"".to_string()),
        "apos" => return Some("'".to_string()),
        _ => {}
    }
    let digits_and_marker = entity.strip_prefix('#')?;
    if digits_and_marker.is_empty() {
        return None;
    }
    let (digits, radix) = match digits_and_marker
        .strip_prefix('x')
        .or_else(|| digits_and_marker.strip_prefix('X'))
    {
        Some(hex) => (hex, 16),
        None => (digits_and_marker, 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let code_point = u32::from_str_radix(digits, radix).ok()?;
    if code_point == 0 || code_point > 0x10ffff || (0xd800..=0xdfff).contains(&code_point) {
        return None;
    }
    char::from_u32(code_point).map(String::from)
}

/// `decodeXmlEntities`: text with its entities decoded - the five named ones and numeric
/// references; anything else that starts with "&" stays as it is.
pub fn decode_xml_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0usize;
    let mut search = 0usize;
    while let Some(found) = text.get(search..).and_then(|rest| rest.find('&')) {
        let ampersand = search + found;
        // Looked for only as far as an entity can run: never a scan to the end per "&".
        let after = ampersand + 1;
        let tail = text.get(after..).unwrap_or_default();
        let window_end = tail
            .char_indices()
            .nth(MAX_ENTITY_LENGTH)
            .map_or(tail.len(), |(index, _)| index);
        let window = tail.get(..window_end).unwrap_or_default();
        let Some(within) = window.find(';') else {
            search = after;
            continue;
        };
        let semicolon = after + within;
        let entity = text.get(after..semicolon).unwrap_or_default();
        match decode_entity(entity) {
            Some(decoded) => {
                out.push_str(text.get(from..ampersand).unwrap_or_default());
                out.push_str(&decoded);
                from = semicolon + 1;
                search = from;
            }
            None => search = after,
        }
    }
    out.push_str(text.get(from..).unwrap_or_default());
    out
}

/// `findTagEnd`: the index of the `>` that ends the tag starting at `from`, outside quotes;
/// `None` when there is none.
fn find_tag_end(xml: &str, from: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (index, byte) in xml.bytes().enumerate().skip(from) {
        if let Some(open) = quote {
            if byte == open {
                quote = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'>' => return Some(index),
            b'<' => return None,
            _ => {}
        }
    }
    None
}

/// `readTagName`: "ns:DBInstance attr='x'" is "DBInstance"; "" when it names nothing.
fn read_tag_name(inner: &str) -> &str {
    let end = inner
        .find([' ', '\t', '\n', '\r', '/'])
        .unwrap_or(inner.len());
    let name = &inner[..end];
    match name.rfind(':') {
        Some(colon) => &name[colon + 1..],
        None => name,
    }
}

fn error(message: impl Into<String>) -> AwsXmlError {
    AwsXmlError(message.into())
}

/// `parseAwsXml`: the document's one top element, read whole; an [`AwsXmlError`] for anything
/// that is not a well-formed answer within the bounds.
pub fn parse_aws_xml(xml: &str) -> Result<AwsXmlElement, AwsXmlError> {
    if js_trim(xml).is_empty() {
        return Err(error("The answer is empty."));
    }
    if xml.len() > AWS_XML_MAX_LENGTH {
        let length = utf16_len(xml);
        if length > AWS_XML_MAX_LENGTH {
            return Err(error(format!(
                "The answer is {length} characters long; the most read is {AWS_XML_MAX_LENGTH}."
            )));
        }
    }
    // The open elements, the document first: each with the parts of its own text.
    let mut stack: Vec<(AwsXmlElement, Vec<String>)> = vec![(AwsXmlElement::default(), Vec::new())];
    let mut elements = 0usize;
    let mut index = 0usize;
    let bytes = xml.as_bytes();
    while index < xml.len() {
        let open = xml.get(index..).and_then(|rest| rest.find('<'));
        let Some(top) = stack.last_mut() else {
            return Err(error("An element is not closed."));
        };
        let Some(open) = open.map(|at| index + at) else {
            top.1
                .push(decode_xml_entities(xml.get(index..).unwrap_or_default()));
            break;
        };
        if open > index {
            top.1.push(decode_xml_entities(
                xml.get(index..open).unwrap_or_default(),
            ));
        }
        let rest = xml.get(open..).unwrap_or_default();
        if rest.starts_with("<!--") {
            let end = xml
                .get(open + 4..)
                .and_then(|after| after.find("-->"))
                .ok_or_else(|| error("A comment is not closed."))?;
            index = open + 4 + end + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end = xml
                .get(open + 9..)
                .and_then(|after| after.find("]]>"))
                .ok_or_else(|| error("A CDATA section is not closed."))?;
            top.1.push(
                xml.get(open + 9..open + 9 + end)
                    .unwrap_or_default()
                    .to_string(),
            );
            index = open + 9 + end + 3;
            continue;
        }
        if rest.starts_with("<?") {
            let end = xml
                .get(open + 2..)
                .and_then(|after| after.find("?>"))
                .ok_or_else(|| error("A declaration is not closed."))?;
            index = open + 2 + end + 2;
            continue;
        }
        if rest.starts_with("<!") {
            return Err(error("A DOCTYPE or other declaration is not read."));
        }
        if bytes.get(open + 1) == Some(&b'/') {
            let end = xml
                .get(open + 2..)
                .and_then(|after| after.find('>'))
                .map(|at| open + 2 + at)
                .ok_or_else(|| error("A closing tag is not closed."))?;
            let name = read_tag_name(js_trim(xml.get(open + 2..end).unwrap_or_default()));
            // The document itself is never closed by a tag.
            if stack.len() < 2 {
                return Err(error(format!(
                    "A closing tag does not match the element it closes (\"{}\").",
                    super::format::slice_whole(name, 64)
                )));
            }
            let Some((mut closing, text)) = stack.pop() else {
                return Err(error("An element is not closed."));
            };
            if closing.name != name {
                return Err(error(format!(
                    "A closing tag does not match the element it closes (\"{}\").",
                    super::format::slice_whole(name, 64)
                )));
            }
            closing.text = js_trim(&text.concat()).to_string();
            if let Some(parent) = stack.last_mut() {
                parent.0.children.push(closing);
            }
            index = end + 1;
            continue;
        }
        let end = find_tag_end(xml, open + 1).ok_or_else(|| error("A tag is not closed."))?;
        let inner = xml.get(open + 1..end).unwrap_or_default();
        let name = read_tag_name(inner);
        if name.is_empty() {
            return Err(error("A tag has no name."));
        }
        elements += 1;
        if elements > AWS_XML_MAX_ELEMENTS {
            return Err(error(format!(
                "The answer has more than {AWS_XML_MAX_ELEMENTS} elements."
            )));
        }
        let element = AwsXmlElement {
            name: name.to_string(),
            children: Vec::new(),
            text: String::new(),
        };
        if inner.ends_with('/') {
            top.0.children.push(element);
        } else {
            if stack.len() > AWS_XML_MAX_DEPTH {
                return Err(error(format!(
                    "The answer nests deeper than {AWS_XML_MAX_DEPTH} elements."
                )));
            }
            stack.push((element, Vec::new()));
        }
        index = end + 1;
    }
    if stack.len() != 1 {
        return Err(error("An element is not closed."));
    }
    let Some((mut document, _)) = stack.pop() else {
        return Err(error("An element is not closed."));
    };
    if document.children.len() != 1 {
        return Err(error("The answer does not have exactly one top element."));
    }
    document
        .children
        .pop()
        .ok_or_else(|| error("The answer does not have exactly one top element."))
}

/// `xmlChild`: the first child of that name.
pub fn xml_child<'a>(element: Option<&'a AwsXmlElement>, name: &str) -> Option<&'a AwsXmlElement> {
    element?.children.iter().find(|child| child.name == name)
}

/// `xmlAt`: the element at a path of child names ("instanceState/name").
pub fn xml_at<'a>(element: Option<&'a AwsXmlElement>, path: &str) -> Option<&'a AwsXmlElement> {
    let mut current = element;
    for part in path.split('/') {
        if part.is_empty() {
            continue;
        }
        current = Some(xml_child(current, part)?);
    }
    current
}

/// `xmlText`: the text at a path of child names, "" when it is absent.
pub fn xml_text(element: Option<&AwsXmlElement>, path: &str) -> String {
    xml_at(element, path).map_or_else(String::new, |found| found.text.clone())
}

/// `xmlList`: the items of the list at a path - its element children, whatever AWS names them
/// ("member", "item", "DBInstance"); none when it is absent.
pub fn xml_list<'a>(element: Option<&'a AwsXmlElement>, path: &str) -> &'a [AwsXmlElement] {
    xml_at(element, path).map_or(&[], |found| found.children.as_slice())
}

/// `xmlFind`: the first element of that name at any depth, the element itself included, depth
/// first - the list an answer holds, whether or not it is wrapped in an ...Result element.
/// Iterative, so a deep tree is no deep stack.
pub fn xml_find<'a>(element: Option<&'a AwsXmlElement>, name: &str) -> Option<&'a AwsXmlElement> {
    let mut pending: Vec<&AwsXmlElement> = vec![element?];
    while let Some(current) = pending.pop() {
        if current.name == name {
            return Some(current);
        }
        pending.extend(current.children.iter().rev());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_reads_as_a_tree_of_elements_with_their_text() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DescribeInstancesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
  <!-- a comment -->
  <requestId>r-1</requestId>
  <reservationSet>
    <item>
      <instancesSet>
        <item>
          <instanceId>i-0abc</instanceId>
          <instanceState><code>16</code><name>running</name></instanceState>
          <tagSet><item><key>Name</key><value>web &amp; api &#x263A; &#65;</value></item></tagSet>
          <ns:empty attr="a>b"/>
          <note><![CDATA[<kept> & as it is]]></note>
        </item>
      </instancesSet>
    </item>
  </reservationSet>
</DescribeInstancesResponse>"#;
        let root = parse_aws_xml(xml).unwrap_or_default();
        assert_eq!(root.name, "DescribeInstancesResponse");
        let reservations = xml_find(Some(&root), "reservationSet");
        let instance = reservations
            .and_then(|set| set.children.first())
            .map(|reservation| xml_list(Some(reservation), "instancesSet"))
            .and_then(|instances| instances.first());
        assert_eq!(xml_text(instance, "instanceId"), "i-0abc");
        assert_eq!(xml_text(instance, "instanceState/name"), "running");
        assert_eq!(
            xml_text(xml_list(instance, "tagSet").first(), "value"),
            "web & api \u{263a} A"
        );
        assert_eq!(xml_text(instance, "note"), "<kept> & as it is");
        assert!(xml_at(instance, "empty").is_some());
        assert_eq!(xml_text(instance, "missing/path"), "");
        assert!(xml_list(instance, "missing").is_empty());
        assert_eq!(
            decode_xml_entities("a &bogus; &#0; &#xD800; &lt;"),
            "a &bogus; &#0; &#xD800; <"
        );
    }

    #[test]
    fn what_is_not_a_bounded_well_formed_answer_is_refused() {
        for (xml, said) in [
            ("  ", "The answer is empty."),
            (
                "<a><b></a>",
                "A closing tag does not match the element it closes (\"a\").",
            ),
            ("<a>", "An element is not closed."),
            (
                "<a/><b/>",
                "The answer does not have exactly one top element.",
            ),
            (
                "<!DOCTYPE x [<!ENTITY e 'boom'>]><a>&e;</a>",
                "A DOCTYPE or other declaration is not read.",
            ),
            ("<a><!-- open", "A comment is not closed."),
            ("<a><![CDATA[ open", "A CDATA section is not closed."),
            ("<a x='>", "A tag is not closed."),
            ("< >", "A tag has no name."),
            (
                "</a>",
                "A closing tag does not match the element it closes (\"a\").",
            ),
        ] {
            assert_eq!(
                parse_aws_xml(xml),
                Err(AwsXmlError(said.to_string())),
                "{xml}"
            );
        }
        let deep = format!(
            "{}{}",
            "<a>".repeat(AWS_XML_MAX_DEPTH + 1),
            "</a>".repeat(AWS_XML_MAX_DEPTH + 1)
        );
        assert_eq!(
            parse_aws_xml(&deep),
            Err(AwsXmlError(format!(
                "The answer nests deeper than {AWS_XML_MAX_DEPTH} elements."
            )))
        );
        let wide = format!("<a>{}</a>", "<b/>".repeat(AWS_XML_MAX_ELEMENTS));
        assert_eq!(
            parse_aws_xml(&wide),
            Err(AwsXmlError(format!(
                "The answer has more than {AWS_XML_MAX_ELEMENTS} elements."
            )))
        );

        // Display impl + remaining entity & malformed-tag branches
        let err_display = format!("{}", AwsXmlError("bad xml".into()));
        assert_eq!(err_display, "bad xml");
        assert_eq!(
            decode_xml_entities("&lt;&gt;&amp;&quot;&apos; &#; &#x; &#0; &#xD800; &#x110000; &#xZZ; &unknown; &unclosed"),
            "<>&\"' &#; &#x; &#0; &#xD800; &#x110000; &#xZZ; &unknown; &unclosed"
        );
        for (bad_xml, msg) in [
            ("   ", "The answer is empty."),
            ("<?xml version='1.0'", "A declaration is not closed."),
            ("<a></a", "A closing tag is not closed."),
            (
                "<a></b>",
                "A closing tag does not match the element it closes (\"b\").",
            ),
            ("<a<b></a>", "A tag is not closed."),
            ("<a>unclosed", "An element is not closed."),
        ] {
            assert_eq!(
                parse_aws_xml(bad_xml),
                Err(AwsXmlError(msg.to_string())),
                "{bad_xml}"
            );
        }
    }
}
