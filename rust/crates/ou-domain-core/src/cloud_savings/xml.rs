//! The few pieces of XML an AWS query API answers with, read as Node's `AwsApi.ts` reads
//! them: an element's text, every element of a name at any depth (nesting counted), and
//! an element's own children only.

/// Whether the character after an element's name ends it.
fn is_name_end(byte: Option<u8>) -> bool {
    matches!(
        byte,
        None | Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r')
    )
}

/// An element's text with XML's five entities read back, trimmed.
fn decode(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

/// A leaf's text decoded; a parent's content as written.
fn content(text: &str) -> String {
    if text.contains('<') {
        text.trim().to_string()
    } else {
        decode(text)
    }
}

/// The longest element name read: AWS's are a few dozen characters.
const MAX_NAME_LENGTH: usize = 256;

/// The name of the element whose "<" is at `start`, or "" when none is there.
fn read_name(xml: &str, start: usize) -> &str {
    let bytes = xml.as_bytes();
    let mut end = start + 1;
    while end < bytes.len() && end - start <= MAX_NAME_LENGTH && !is_name_end(Some(bytes[end])) {
        end += 1;
    }
    xml.get(start + 1..end).unwrap_or("")
}

struct Element {
    content_start: usize,
    content_end: usize,
    end: usize,
}

fn find_from(xml: &str, from: usize, needle: &str) -> Option<usize> {
    xml.get(from..)
        .and_then(|rest| rest.find(needle))
        .map(|at| from + at)
}

/// Where the element named `name` that opens at `start` has its content and ends: past
/// "/>" for an empty one, else past its own closing tag, with elements of the same name
/// inside it counted. `None` when it never closes.
fn find_element(xml: &str, start: usize, name: &str) -> Option<Element> {
    let bytes = xml.as_bytes();
    let open_end = find_from(xml, start, ">")?;
    if open_end > 0 && bytes.get(open_end - 1) == Some(&b'/') {
        return Some(Element {
            content_start: open_end + 1,
            content_end: open_end + 1,
            end: open_end + 1,
        });
    }
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut depth = 1usize;
    let mut cursor = open_end + 1;
    loop {
        let next_close = find_from(xml, cursor, &close)?;
        // An element of the same name opened inside, before this closing tag.
        let mut nested: Option<usize> = None;
        let mut search = cursor;
        while let Some(candidate) = find_from(xml, search, &open) {
            if candidate >= next_close {
                break;
            }
            if is_name_end(bytes.get(candidate + open.len()).copied()) {
                if let Some(candidate_end) = find_from(xml, candidate, ">") {
                    if candidate_end > 0 && bytes.get(candidate_end - 1) != Some(&b'/') {
                        nested = Some(candidate_end);
                        break;
                    }
                }
            }
            search = candidate + open.len();
        }
        if let Some(nested_end) = nested {
            depth += 1;
            cursor = nested_end + 1;
            continue;
        }
        depth -= 1;
        if depth == 0 {
            return Some(Element {
                content_start: open_end + 1,
                content_end: next_close,
                end: next_close + close.len(),
            });
        }
        cursor = next_close + close.len();
    }
}

/// An element's content as its text: XML's entities read back, trimmed.
pub fn decoded(text: &str) -> String {
    decode(text)
}

/// The content of the first `<tag>` element (accepting attributes on the opening tag, as
/// `read_tags` does), with leaf text XML-decoded and trimmed; "" when there is none.
pub fn read_tag(xml: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let mut cursor = 0usize;
    while let Some(start) = find_from(xml, cursor, &open) {
        if !is_name_end(xml.as_bytes().get(start + open.len()).copied()) {
            cursor = start + open.len();
            continue;
        }
        let Some(element) = find_element(xml, start, tag) else {
            return String::new();
        };
        return xml
            .get(element.content_start..element.content_end)
            .map(content)
            .unwrap_or_default();
    }
    String::new()
}

/// Every `<tag>` element of the text, at any depth, in document order.
pub fn read_tags(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}");
    let mut values = Vec::new();
    let mut cursor = 0usize;
    while let Some(start) = find_from(xml, cursor, &open) {
        if !is_name_end(xml.as_bytes().get(start + open.len()).copied()) {
            cursor = start + open.len();
            continue;
        }
        let Some(element) = find_element(xml, start, tag) else {
            break;
        };
        values.push(
            xml.get(element.content_start..element.content_end)
                .map(content)
                .unwrap_or_default(),
        );
        cursor = element.end;
    }
    values
}

/// The `<tag>` elements directly inside the content given: an item's own fields, never
/// those of an element inside it.
pub fn read_children(xml: &str, tag: &str) -> Vec<String> {
    let bytes = xml.as_bytes();
    let mut values = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let Some(start) = find_from(xml, cursor, "<") else {
            break;
        };
        // A declaration, a comment or a stray closing tag: not an element.
        if matches!(bytes.get(start + 1), Some(b'?' | b'!' | b'/')) {
            let Some(end) = find_from(xml, start, ">") else {
                break;
            };
            cursor = end + 1;
            continue;
        }
        let name = read_name(xml, start);
        if name.is_empty() {
            cursor = start + 1;
            continue;
        }
        let Some(element) = find_element(xml, start, name) else {
            break;
        };
        if name == tag {
            values.push(
                xml.get(element.content_start..element.content_end)
                    .map(content)
                    .unwrap_or_default(),
            );
        }
        cursor = element.end;
    }
    values
}

/// The first `<tag>` element directly inside `xml`, or `""` when absent (`readXmlChild`).
pub fn read_child(xml: &str, tag: &str) -> String {
    read_children(xml, tag)
        .into_iter()
        .next()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIBE_INSTANCES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<DescribeInstancesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
  <requestId>r-1</requestId>
  <reservationSet>
    <item>
      <reservationId>r-0abc</reservationId>
      <instancesSet>
        <item>
          <instanceId>i-0abc12345def67890</instanceId>
          <instanceState><code>16</code><name>running</name></instanceState>
          <tagSet><item><key>env</key><value>dev &amp; test</value></item></tagSet>
          <instanceType>t3.micro</instanceType>
        </item>
      </instancesSet>
    </item>
  </reservationSet>
</DescribeInstancesResponse>"#;

    #[test]
    fn nested_items_are_counted() {
        let set = read_tags(DESCRIBE_INSTANCES, "instancesSet");
        let first = set.first().map(String::as_str).unwrap_or("");
        let item = read_tags(first, "item");
        let instance = item.first().map(String::as_str).unwrap_or("");
        assert!(instance.contains("<instanceType>t3.micro</instanceType>"));
        let state = read_tags(instance, "instanceState");
        assert_eq!(
            read_tag(state.first().map(String::as_str).unwrap_or(""), "name"),
            "running"
        );
        assert_eq!(read_children(instance, "instanceType"), vec!["t3.micro"]);
        assert_eq!(read_tag(instance, "value"), "dev & test");
    }

    #[test]
    fn children_skip_what_is_inside_another_element() {
        let xml = "<DBInstance><DBInstanceStatus>available</DBInstanceStatus><PendingModifiedValues><DBInstanceStatus>x</DBInstanceStatus></PendingModifiedValues><Empty/></DBInstance>";
        let instance = read_tags(xml, "DBInstance");
        assert_eq!(
            read_children(
                instance.first().map(String::as_str).unwrap_or(""),
                "DBInstanceStatus"
            ),
            vec!["available"]
        );
    }

    #[test]
    fn missing_or_unclosed_elements_read_as_nothing() {
        assert_eq!(read_tag("<a>1", "a"), "");
        assert!(read_tags("<a><b>", "a").is_empty());
        assert!(read_children("", "a").is_empty());

        // Cover decoded, read_child, nested same-name elements, self-closing tags, comments/PI, prefix tag-name skipping
        assert_eq!(
            decoded("  &lt;a&gt; &quot;b&quot; &apos;c&apos; &amp; d  "),
            "<a> \"b\" 'c' & d"
        );
        let nested = r#"<?xml version="1.0"?><!-- comment --><itemSet><item>outer<item>inner</item></item><item/><itemExtra>skip</itemExtra></itemSet>"#;
        let items = read_tags(nested, "item");
        assert_eq!(items.len(), 2);
        assert!(items[0].contains("<item>inner</item>"));
        assert_eq!(items[1], "");

        let children_xml = r#"<?pi?><!-- c --></stray><>empty<foo>1</foo><foo>2</foo><unclosed>"#;
        assert_eq!(read_children(children_xml, "foo"), vec!["1", "2"]);
        assert_eq!(read_child(children_xml, "foo"), "1");
        assert_eq!(read_child(children_xml, "missing"), "");
    }

    #[test]
    fn read_tag_accepts_attributes_self_closing_and_skips_prefix_names() {
        let grant = r#"<Grant><GranteeExtra><URI>wrong</URI></GranteeExtra><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>http://acs.amazonaws.com/groups/global/AllUsers</URI></Grantee><Permission>READ</Permission></Grant>"#;
        let grantee = read_tag(grant, "Grantee");
        assert_eq!(
            read_tag(&grantee, "URI"),
            "http://acs.amazonaws.com/groups/global/AllUsers"
        );
        let location = r#"<?xml version="1.0" encoding="UTF-8"?><LocationConstraint xmlns="http://s3.amazonaws.com/doc/2006-03-01/">eu-west-1</LocationConstraint>"#;
        assert_eq!(read_tag(location, "LocationConstraint"), "eu-west-1");
        let us_east_1 = r#"<LocationConstraint xmlns="http://s3.amazonaws.com/doc/2006-03-01/"/>"#;
        assert_eq!(read_tag(us_east_1, "LocationConstraint"), "");
    }
}
