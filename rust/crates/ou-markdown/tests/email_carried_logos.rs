//! `EmailCarriedLogos::carry`: the logos an email carries in place of their addresses, read
//! as Node's EmailCarriedLogos.ts reads them.

use std::cell::RefCell;

use ou_markdown::{to_carried_logo, CarriedLogo, EmailCarriedLogos, EmailWithCarriedLogos};

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// A PNG logo, its bytes after the signature all `fill`.
fn png_logo(fill: u8, name: &str) -> Result<CarriedLogo, String> {
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend([fill; 10]);
    to_carried_logo(&bytes, name).ok_or_else(|| format!("{name} is a PNG"))
}

/// `html` carried with a reader that knows each of `known`'s addresses, and the addresses
/// it was asked about, in order.
fn carry(html: &str, known: &[(&str, &CarriedLogo)]) -> (EmailWithCarriedLogos, Vec<String>) {
    let asked = RefCell::new(Vec::new());
    let carried = EmailCarriedLogos::carry(html, |address| {
        asked.borrow_mut().push(address.to_owned());
        known
            .iter()
            .find(|(known_address, _)| *known_address == address)
            .map(|(_, logo)| (*logo).clone())
    });
    (carried, asked.into_inner())
}

// ---------------------------------------------------------------------------
// The addresses read.
// ---------------------------------------------------------------------------

#[test]
fn an_address_of_2048_utf16_code_units_is_read_whatever_its_bytes() -> Result<(), String> {
    // 2,048 code units, but 4,084 bytes of UTF-8: Node reads it, and so does this now.
    let address = format!("https://x.y/{}", "é".repeat(2036));
    let logo = png_logo(1, "logo")?;
    let (carried, asked) = carry(&format!(r#"<img src="{address}">"#), &[(&address, &logo)]);
    assert_eq!(asked, [address]);
    assert_eq!(carried.html, format!(r#"<img src="{}">"#, logo.data_uri));
    Ok(())
}

#[test]
fn an_address_longer_than_2048_utf16_code_units_is_never_read() {
    let html = format!(r#"<img src="https://x.y/{}">"#, "é".repeat(2037));
    let (carried, asked) = carry(&html, &[]);
    assert!(asked.is_empty());
    assert_eq!(carried.html, html);
}

#[test]
fn a_byte_order_mark_around_an_address_is_trimmed_away() -> Result<(), String> {
    let logo = png_logo(1, "logo")?;
    let (carried, asked) = carry(
        "<img src=\"\u{FEFF}https://x.y/logo.png&#xFEFF;\">",
        &[("https://x.y/logo.png", &logo)],
    );
    assert_eq!(asked, ["https://x.y/logo.png"]);
    assert_eq!(carried.logos, [logo]);
    Ok(())
}

#[test]
fn a_next_line_character_is_part_of_an_address() -> Result<(), String> {
    let logo = png_logo(1, "logo")?;
    let html = "<img src=\"https://x.y/logo.png\u{85}\">";
    let (carried, asked) = carry(html, &[("https://x.y/logo.png", &logo)]);
    assert_eq!(asked, ["https://x.y/logo.png\u{85}"]);
    assert_eq!(carried.html, html);
    assert!(carried.logos.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// The logos carried.
// ---------------------------------------------------------------------------

#[test]
fn logos_go_in_the_order_the_email_shows_them() -> Result<(), String> {
    let (one, two, three) = (
        png_logo(1, "one")?,
        png_logo(2, "two")?,
        png_logo(3, "three")?,
    );
    let (carried, _) = carry(
        r#"<img src="https://a/1"><img src="https://b/2"><img src="https://c/3">"#,
        &[
            ("https://c/3", &three),
            ("https://a/1", &one),
            ("https://b/2", &two),
        ],
    );
    assert_eq!(carried.logos, [one, two, three]);
    Ok(())
}

#[test]
fn a_logo_two_addresses_show_goes_once_under_the_first_ones_name() -> Result<(), String> {
    let first = png_logo(1, "first")?;
    let second = png_logo(1, "second")?;
    let (carried, _) = carry(
        r#"<img src="https://a/1"><img src="https://b/2">"#,
        &[("https://a/1", &first), ("https://b/2", &second)],
    );
    assert_eq!(
        carried.html,
        format!(r#"<img src="{0}"><img src="{0}">"#, first.data_uri)
    );
    assert_eq!(carried.logos, [first]);
    Ok(())
}
