//! `EmailCarriedLogos::carry`: the logos an email carries in place of their addresses, read
//! as Node's EmailCarriedLogos.ts reads them.

use std::cell::RefCell;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_markdown::{
    to_carried_logo, CarriedLogo, EmailCarriedLogos, EmailWithCarriedLogos, MAX_CARRIED_LOGO_BYTES,
};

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

#[test]
fn an_image_not_from_the_web_is_never_read() {
    let html = r#"<img src="cid:x"><img src="data:image/png;base64,AAAA"><img src="/logo.png">"#;
    let (carried, asked) = carry(html, &[]);
    assert!(asked.is_empty());
    assert_eq!(carried.html, html);
}

#[test]
fn an_address_shown_twice_is_read_once_and_carried_in_both() -> Result<(), String> {
    let logo = png_logo(1, "logo")?;
    let (carried, asked) = carry(
        r#"<img src="https://a/1"><img src="https://a/1">"#,
        &[("https://a/1", &logo)],
    );
    assert_eq!(asked, ["https://a/1"]);
    assert_eq!(
        carried.html,
        format!(r#"<img src="{0}"><img src="{0}">"#, logo.data_uri)
    );
    Ok(())
}

#[test]
fn only_the_first_50_addresses_are_read() {
    let html: String = (0..60)
        .map(|i| format!(r#"<img src="https://a/{i}">"#))
        .collect();
    let (_, asked) = carry(&html, &[]);
    let first_50: Vec<String> = (0..50).map(|i| format!("https://a/{i}")).collect();
    assert_eq!(asked, first_50);
}

/// `html`'s one image, carried when a reader answers `logo` for it.
fn carry_answered(logo: CarriedLogo) -> EmailWithCarriedLogos {
    carry(r#"<img src="https://a/1">"#, &[("https://a/1", &logo)]).0
}

fn data_url(media_type: &str, bytes: &[u8]) -> String {
    format!("data:{media_type};base64,{}", STANDARD.encode(bytes))
}

fn png_bytes(length: usize) -> Vec<u8> {
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.resize(length, 0);
    bytes
}

#[test]
fn a_webp_logo_is_not_carried() {
    let mut webp = b"RIFF\0\0\0\0WEBP".to_vec();
    webp.extend([0; 10]);
    let carried = carry_answered(CarriedLogo {
        data_uri: data_url("image/webp", &webp),
        file_name: "logo.webp".to_owned(),
    });
    assert_eq!(carried.html, r#"<img src="https://a/1">"#);
    assert!(carried.logos.is_empty());
}

#[test]
fn a_logo_whose_data_url_is_not_written_as_its_bytes_say_is_not_carried() {
    let carried = carry_answered(CarriedLogo {
        data_uri: data_url("image/gif", &png_bytes(18)),
        file_name: "logo.png".to_owned(),
    });
    assert!(carried.logos.is_empty());
}

#[test]
fn a_logo_of_more_than_512_kib_is_not_carried() {
    let carried = carry_answered(CarriedLogo {
        data_uri: data_url("image/png", &png_bytes(MAX_CARRIED_LOGO_BYTES + 1)),
        file_name: "logo.png".to_owned(),
    });
    assert!(carried.logos.is_empty());
}

#[test]
fn a_logo_of_512_kib_is_carried() {
    let data_uri = data_url("image/png", &png_bytes(MAX_CARRIED_LOGO_BYTES));
    let carried = carry_answered(CarriedLogo {
        data_uri: data_uri.clone(),
        file_name: "logo.png".to_owned(),
    });
    assert_eq!(carried.html, format!(r#"<img src="{data_uri}">"#));
}

#[test]
fn a_logo_named_with_more_than_a_plain_file_name_goes_as_logo() -> Result<(), String> {
    let logo = png_logo(1, "logo")?;
    let carried = carry_answered(CarriedLogo {
        data_uri: logo.data_uri.clone(),
        file_name: "bad name.png".to_owned(),
    });
    assert_eq!(carried.logos, [logo]);
    Ok(())
}

#[test]
fn a_logo_answered_as_no_data_url_is_not_carried() {
    let carried = carry_answered(CarriedLogo {
        data_uri: "https://x.y/logo.png".to_owned(),
        file_name: "logo.png".to_owned(),
    });
    assert_eq!(carried.html, r#"<img src="https://a/1">"#);
    assert!(carried.logos.is_empty());
}

#[test]
fn bytes_that_are_no_image_make_no_logo() {
    assert_eq!(to_carried_logo(b"<svg/>", "logo"), None);
}
