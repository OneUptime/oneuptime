//! A form as `multipart/form-data` (RFC 7578), as browsers and Node's `form-data` send one.

use sha2::{Digest, Sha256};

/// A form to send. Its receiver tells the parts apart by the boundary that `content_type` names,
/// so that is the request's `Content-Type`, in place of one that a person wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartForm {
    pub content_type: String,
    pub body: String,
}

/// The form of these fields, a name and a text each, in their order.
pub fn multipart_form<'a>(fields: impl IntoIterator<Item = (&'a str, &'a str)>) -> MultipartForm {
    let mut parts = Vec::new();
    let mut digest = Sha256::new();
    for (name, value) in fields {
        let part = format!(
            "\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",
            quoted(name)
        );
        digest.update(&part);
        parts.push(part);
    }
    // Made of the parts themselves, so none of them can hold it.
    let boundary = format!("{:->26}{}", "", hex::encode(&digest.finalize()[..12]));
    let mut body = String::new();
    for part in parts {
        body.extend(["--", &boundary, &part]);
    }
    body.extend(["--", &boundary, "--\r\n"]);
    MultipartForm {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        body,
    }
}

/// A field's name as it stands between quotes.
fn quoted(name: &str) -> String {
    name.replace('\r', "%0D")
        .replace('\n', "%0A")
        .replace('"', "%22")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boundary_of(form: &MultipartForm) -> &str {
        let boundary = form
            .content_type
            .strip_prefix("multipart/form-data; boundary=");
        boundary.unwrap_or_default()
    }

    #[test]
    fn each_field_is_a_part_of_its_own() {
        let form = multipart_form([
            ("name", "Zoë\r\nand Bob"),
            ("tags[]", "a"),
            ("tags[]", ""),
            ("say \"hi\"\r\n", "\"hi\""),
        ]);
        let expected = [
            "--LINE",
            "Content-Disposition: form-data; name=\"name\"",
            "",
            "Zoë",
            "and Bob",
            "--LINE",
            "Content-Disposition: form-data; name=\"tags[]\"",
            "",
            "a",
            "--LINE",
            "Content-Disposition: form-data; name=\"tags[]\"",
            "",
            "",
            "--LINE",
            "Content-Disposition: form-data; name=\"say %22hi%22%0D%0A\"",
            "",
            "\"hi\"",
            "--LINE--",
            "",
        ]
        .join("\r\n");
        assert_eq!(form.body, expected.replace("LINE", boundary_of(&form)));
        // RFC 2046: at most 70 characters.
        assert_eq!(boundary_of(&form).len(), 50);

        let empty = multipart_form([]);
        assert_eq!(empty.body, format!("--{}--\r\n", boundary_of(&empty)));
    }

    #[test]
    fn a_field_that_holds_a_form_does_not_end_its_part() {
        let inner = multipart_form([("a", "1")]);
        let outer = multipart_form([("form", inner.body.as_str()), ("b", "2")]);
        let line = format!("--{}", boundary_of(&outer));
        assert_eq!(outer.body.matches(&line).count(), 3);
        assert!(outer.body.contains(&inner.body));
    }
}
