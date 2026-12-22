//! A small, strict XML reader for AWS's Query-protocol answers (Node's
//! `Executors/Cloud/CloudXml.ts`): elements by their local name (a namespace prefix dropped),
//! text with the five named entities and numeric references decoded, CDATA kept, comments and
//! declarations skipped. Anything else - a DOCTYPE, an unknown entity, an unclosed or crossed
//! element, more than one root - is no XML the agent reads (`None`). Bounded: at most
//! [`MAX_XML_DEPTH`] levels and [`MAX_XML_ELEMENTS`] elements, every scan linear.

/// How deep elements may nest.
pub const MAX_XML_DEPTH: usize = 64;

/// How many elements one answer may hold.
pub const MAX_XML_ELEMENTS: usize = 100_000;

/// One element: its local name, its children and its text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct XmlElement {
    pub name: String,
    pub children: Vec<XmlElement>,
    pub text: String,
}

fn is_name_character(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') || (c as u32) > 0x7f
}

fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

/// Text with its entity and character references decoded, or `None` for one the reader does not
/// know (`decodeXmlText`).
pub fn decode_xml_text(raw: &str) -> Option<String> {
    let mut decoded = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        decoded.push_str(rest.get(..amp)?);
        let after = rest.get(amp + 1..)?;
        let semicolon = after.find(';')?;
        if semicolon + 1 > 12 {
            return None;
        }
        let entity = after.get(..semicolon)?;
        if let Some(reference) = entity.strip_prefix('#') {
            let (digits, radix) = match reference
                .strip_prefix('x')
                .or_else(|| reference.strip_prefix('X'))
            {
                Some(hex) => (hex, 16),
                None => (reference, 10),
            };
            let valid = if radix == 16 {
                (1..=6).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_hexdigit())
            } else {
                (1..=7).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit())
            };
            if !valid {
                return None;
            }
            let code = u32::from_str_radix(digits, radix).ok()?;
            decoded.push(char::from_u32(code)?);
        } else {
            decoded.push(match entity {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => return None,
            });
        }
        rest = after.get(semicolon + 1..)?;
    }
    decoded.push_str(rest);
    Some(decoded)
}

/// Where a start tag ends (after its `>`), skipping quoted attribute values.
fn find_tag_end(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        match bytes.get(index) {
            Some(quote @ (b'"' | b'\'')) => {
                let quote = char::from(*quote);
                let close = text.get(index + 1..)?.find(quote)?;
                index = index + 1 + close + 1;
            }
            Some(b'>') => return Some(index + 1),
            _ => index += 1,
        }
    }
    None
}

/// The document's root element, or `None` when it is no XML this reader reads (`parseXml`).
pub fn parse_xml(text: &str) -> Option<XmlElement> {
    // Elements open on the way down; a closed one joins its parent's children.
    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;
    let mut elements = 0usize;
    let mut index = 0usize;
    let append_text = |stack: &mut Vec<XmlElement>, raw: &str| -> bool {
        match stack.last_mut() {
            None => raw.trim().is_empty(),
            Some(current) => match decode_xml_text(raw) {
                Some(decoded) => {
                    current.text.push_str(&decoded);
                    true
                }
                None => false,
            },
        }
    };
    while index < text.len() {
        let rest = text.get(index..)?;
        let Some(offset) = rest.find('<') else {
            if !append_text(&mut stack, rest) {
                return None;
            }
            break;
        };
        let open = index + offset;
        if offset > 0 && !append_text(&mut stack, text.get(index..open)?) {
            return None;
        }
        let tag = text.get(open..)?;
        if tag.starts_with("<?") {
            index = open + 2 + tag.get(2..)?.find("?>")? + 2;
            continue;
        }
        if tag.starts_with("<!--") {
            index = open + 4 + tag.get(4..)?.find("-->")? + 3;
            continue;
        }
        if let Some(cdata) = tag.strip_prefix("<![CDATA[") {
            let end = cdata.find("]]>")?;
            let current = stack.last_mut()?;
            current.text.push_str(cdata.get(..end)?);
            index = open + 9 + end + 3;
            continue;
        }
        if tag.starts_with("<!") {
            return None;
        }
        if let Some(closing) = tag.strip_prefix("</") {
            let end = closing.find('>')?;
            let current = stack.pop()?;
            if local_name(closing.get(..end)?.trim()) != current.name {
                return None;
            }
            match stack.last_mut() {
                Some(parent) => parent.children.push(current),
                None => root = Some(current),
            }
            index = open + 2 + end + 1;
            continue;
        }
        let name_length: usize = tag
            .get(1..)?
            .chars()
            .take_while(|c| is_name_character(*c))
            .map(char::len_utf8)
            .sum();
        let name_end = open + 1 + name_length;
        let name = local_name(text.get(open + 1..name_end)?).to_string();
        let tag_end = find_tag_end(text, name_end)?;
        if name.is_empty() || (root.is_some() && stack.is_empty()) {
            return None;
        }
        elements += 1;
        if elements > MAX_XML_ELEMENTS || stack.len() >= MAX_XML_DEPTH {
            return None;
        }
        let element = XmlElement {
            name,
            children: Vec::new(),
            text: String::new(),
        };
        let self_closing = text.as_bytes().get(tag_end.saturating_sub(2)) == Some(&b'/');
        if self_closing {
            match stack.last_mut() {
                Some(parent) => parent.children.push(element),
                None => root = Some(element),
            }
        } else {
            stack.push(element);
        }
        index = tag_end;
    }
    if stack.is_empty() {
        root
    } else {
        None
    }
}

/// The first child named `name` (`xmlChild`).
pub fn xml_child<'a>(element: Option<&'a XmlElement>, name: &str) -> Option<&'a XmlElement> {
    element?.children.iter().find(|child| child.name == name)
}

/// Every child named `name` (`xmlChildren`).
pub fn xml_children<'a>(element: Option<&'a XmlElement>, name: &str) -> Vec<&'a XmlElement> {
    element.map_or_else(Vec::new, |element| {
        element
            .children
            .iter()
            .filter(|child| child.name == name)
            .collect()
    })
}

/// The element down a path of child names (`xmlPath`).
pub fn xml_path<'a>(element: Option<&'a XmlElement>, names: &[&str]) -> Option<&'a XmlElement> {
    names
        .iter()
        .try_fold(element?, |current, name| xml_child(Some(current), name))
}

/// The trimmed text down a path of child names (`xmlText`).
pub fn xml_text(element: Option<&XmlElement>, names: &[&str]) -> Option<String> {
    xml_path(element, names).map(|found| found.text.trim().to_string())
}

/// The first element named `name`, the element itself included, depth first in document order
/// (`xmlFind`).
pub fn xml_find<'a>(element: Option<&'a XmlElement>, name: &str) -> Option<&'a XmlElement> {
    let mut pending: Vec<&XmlElement> = element.into_iter().collect();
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
    fn an_sts_answer_is_read_and_anything_else_is_no_xml() {
        let answer = "<?xml version=\"1.0\"?>\n<GetCallerIdentityResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\">\n  <GetCallerIdentityResult>\n    <Arn>arn:aws:sts::123456789012:assumed-role/A&amp;B/s</Arn>\n    <Account>123456789012</Account>\n  </GetCallerIdentityResult>\n  <!-- a comment -->\n  <ResponseMetadata><RequestId>r&#x31;</RequestId><Empty/></ResponseMetadata>\n</GetCallerIdentityResponse>";
        let root = parse_xml(answer);
        let result = xml_find(root.as_ref(), "GetCallerIdentityResult");
        assert_eq!(
            xml_text(result, &["Account"]).as_deref(),
            Some("123456789012")
        );
        assert_eq!(
            xml_text(result, &["Arn"]).as_deref(),
            Some("arn:aws:sts::123456789012:assumed-role/A&B/s")
        );
        assert_eq!(
            xml_text(root.as_ref(), &["ResponseMetadata", "RequestId"]).as_deref(),
            Some("r1")
        );
        assert!(xml_child(xml_find(root.as_ref(), "ResponseMetadata"), "Empty").is_some());
        for bad in [
            "<a><b></a></b>",
            "<a>&unknown;</a>",
            "<!DOCTYPE x><a/>",
            "<a/><b/>",
            "<a>",
            "text",
            "<a>&#xD800;</a>",
        ] {
            assert_eq!(parse_xml(bad), None, "{bad}");
        }
        assert_eq!(
            parse_xml("<x:a><x:b><![CDATA[<raw>]]></x:b></x:a>")
                .as_ref()
                .and_then(|root| xml_text(Some(root), &["b"])),
            Some("<raw>".to_string())
        );
        let deep = format!("{}{}", "<a>".repeat(70), "</a>".repeat(70));
        assert_eq!(parse_xml(&deep), None);
    }
}
