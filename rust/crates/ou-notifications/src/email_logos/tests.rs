use super::draw::{draw, NotDrawn};
use super::{EmailLogos, Logo, LogoPainter, KEPT_FOR, READ_AGAIN_AFTER};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use image::codecs::gif::GifEncoder;
use image::codecs::png::PngEncoder;
use image::{
    DynamicImage, Frame, ImageEncoder as _, ImageFormat, ImageResult, Rgb, RgbImage, Rgba,
};
use image::{ExtendedColorType, RgbaImage};
use moxcms::ColorProfile;
use ou_db_pg::DbError;
use ou_markdown::{to_carried_logo, MAX_CARRIED_LOGO_BYTES};
use ou_runtime::helper_process::HANDS_MEMORY_BACK_AT_ONCE;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RED: Rgb<u8> = Rgb([255, 0, 0]);
const BLUE: Rgb<u8> = Rgb([0, 0, 255]);

/// What an email of a status page carries for `file`.
fn drawn(file: &[u8]) -> Result<Option<Vec<u8>>, NotDrawn> {
    draw(file, 600, 144)
}

/// The same as a picture, and the kind of file it is.
fn picture(file: &[u8]) -> Result<(RgbaImage, ImageFormat), Box<dyn std::error::Error>> {
    let image = drawn(file)?.ok_or("it goes as it is")?;
    let format = image::guess_format(&image)?;
    Ok((image::load_from_memory(&image)?.into_rgba8(), format))
}

fn saved(picture: impl Into<DynamicImage>, format: ImageFormat) -> ImageResult<Vec<u8>> {
    let mut file = Cursor::new(Vec::new());
    picture.into().write_to(&mut file, format)?;
    Ok(file.into_inner())
}

/// Red on the left, blue on the right.
fn two_halves(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, _| if x < width / 2 { RED } else { BLUE })
}

/// Another colour in every cell of `side` by `side` pixels.
fn many_colours(width: u32, height: u32, side: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let cell = (x / side).wrapping_mul(73_856_093) ^ (y / side).wrapping_mul(19_349_663);
        let [red, green, blue, _] = cell.wrapping_mul(2_654_435_761).to_be_bytes();
        Rgb([red, green, blue])
    })
}

/// `file` with so many bytes after its end that no email carries it as it is.
fn too_long(mut file: Vec<u8>) -> Vec<u8> {
    file.resize(MAX_CARRIED_LOGO_BYTES + 1, 0);
    file
}

fn svg(attributes: &str, content: &str) -> Vec<u8> {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" {attributes}>{content}</svg>"#).into_bytes()
}

const HALVES: &str =
    r##"<rect width="60" height="40" fill="#f00"/><path d="M60 0h60v40H60z" fill="#00f"/>"##;

/// Whether two colours are the same to the eye. A JPEG does not keep them to the last digit.
fn is_near(pixel: &Rgba<u8>, colour: [u8; 3]) -> bool {
    pixel.0[3] == 255 && (0..3).all(|part| pixel.0[part].abs_diff(colour[part]) <= 3)
}

fn assert_shows_two_halves(picture: &RgbaImage) {
    let (right, middle) = (picture.width() - 5, picture.height() / 2);
    for (x, colour) in [(5, RED.0), (right, BLUE.0)] {
        let pixel = picture.get_pixel(x, middle);
        assert!(is_near(pixel, colour), "{pixel:?} at {x}");
    }
}

#[test]
fn an_svg_is_drawn_as_large_as_the_header_shows_it() -> TestResult {
    let view = r#"viewBox="0 0 120 40""#;
    for attributes in [
        r#"width="120" height="40""#.to_string(),
        view.to_string(),
        format!(r#"width="100%" height="100%" {view}"#),
        format!(r#"width="120000" height="40000" {view}"#),
        format!(r#"width="3" height="1" class="text" {view}"#),
    ] {
        let title = "<title>text</title><!-- <text>Acme</text> -->";
        let (picture, format) = picture(&svg(&attributes, &format!("{title}{HALVES}")))?;
        assert_eq!(format, ImageFormat::Png, "{attributes}");
        assert_eq!(picture.dimensions(), (432, 144), "{attributes}");
        assert_shows_two_halves(&picture);
    }

    let (picture, _) = picture(&svg(view, r#"<circle cx="20" cy="20" r="10"/>"#))?;
    assert_eq!(picture.get_pixel(72, 72).0, [0, 0, 0, 255]);
    assert_eq!(
        picture.get_pixel(400, 72).0[3],
        0,
        "clear where it is empty"
    );
    Ok(())
}

#[test]
fn an_svg_with_words_is_not_drawn_without_them() {
    for words in [
        "<text>Acme</text>",
        "<g><text><tspan>Acme</tspan></text></g>",
        "<defs><textPath>Acme</textPath></defs>",
        "<foreignObject><p>Acme</p></foreignObject>",
        r#"<s:text xmlns:s="http://www.w3.org/2000/svg">Acme</s:text>"#,
    ] {
        let drawn = drawn(&svg("", &format!("{HALVES}{words}")));
        assert!(matches!(drawn, Err(NotDrawn::HasWords)), "{words}");
    }
}

#[test]
fn an_svg_is_drawn_without_the_files_and_addresses_it_names() -> TestResult {
    let folder = tempfile::tempdir()?;
    let file = folder.path().join("blue.png");
    let blue = saved(RgbImage::from_pixel(30, 10, BLUE), ImageFormat::Png)?;
    std::fs::write(&file, &blue)?;
    let elsewhere = std::net::TcpListener::bind("127.0.0.1:0")?;
    elsewhere.set_nonblocking(true)?;
    let drawn_with = |name: &str| {
        let image = format!(r#"<image href="{name}" width="120" height="40"/>"#);
        let red = r#"<rect width="120" height="40" fill="red"/>"#;
        picture(&svg(r#"viewBox="0 0 120 40""#, &format!("{red}{image}")))
    };

    let path = file.display();
    for name in [
        path.to_string(),
        format!("file://{path}"),
        format!("http://{}/blue.png", elsewhere.local_addr()?),
    ] {
        let (picture, _) = drawn_with(&name)?;
        assert!(
            picture.pixels().all(|pixel| is_near(pixel, RED.0)),
            "{name}"
        );
    }
    assert!(elsewhere.accept().is_err(), "nobody asked for it");

    // What it holds itself is part of the logo.
    let (picture, _) = drawn_with(&format!("data:image/png;base64,{}", STANDARD.encode(blue)))?;
    assert!(is_near(picture.get_pixel(200, 72), BLUE.0));
    Ok(())
}

#[test]
fn a_picture_larger_than_the_header_shows_it_is_made_smaller() -> TestResult {
    // One of 600 KB, as a camera makes it: every pixel is another.
    let png = saved(many_colours(700, 300, 1), ImageFormat::Png)?;
    assert!(png.len() > MAX_CARRIED_LOGO_BYTES);
    let halves = two_halves(1200, 400);
    let gif = saved(
        DynamicImage::from(halves.clone()).into_rgba8(),
        ImageFormat::Gif,
    )?;
    let jpeg = too_long(saved(halves.clone(), ImageFormat::Jpeg)?);
    let webp = saved(halves, ImageFormat::WebP)?;
    for (file, sides, is) in [
        (png, (336, 144), ImageFormat::Png),
        (too_long(gif), (432, 144), ImageFormat::Png),
        (jpeg, (432, 144), ImageFormat::Jpeg),
        (webp, (432, 144), ImageFormat::Png),
    ] {
        let image = drawn(&file)?.ok_or("it goes as it is")?;
        assert!(to_carried_logo(&image, "logo").is_some());
        // Only the WebP is small enough itself.
        assert!(image.len() < file.len() || file.len() < MAX_CARRIED_LOGO_BYTES);
        let (picture, format) = picture(&file)?;
        assert_eq!((picture.dimensions(), format), (sides, is));
        if sides.0 == 432 {
            assert_shows_two_halves(&picture);
        }
    }
    // Thinner than one pixel of the header.
    let thin = too_long(saved(two_halves(3000, 4), ImageFormat::Png)?);
    assert_eq!(picture(&thin)?.0.dimensions(), (600, 1));
    Ok(())
}

/// Outlook draws no WebP of any size.
#[test]
fn a_small_webp_becomes_a_png_of_the_same_pixels() -> TestResult {
    let webp = saved(two_halves(120, 40), ImageFormat::WebP)?;
    let (picture, format) = picture(&webp)?;
    assert_eq!(format, ImageFormat::Png);
    assert_eq!(DynamicImage::from(picture).into_rgb8(), two_halves(120, 40));
    Ok(())
}

#[test]
fn a_logo_that_can_go_as_it_is_does() -> TestResult {
    for format in [ImageFormat::Png, ImageFormat::Jpeg] {
        for sides in [(120, 40), (600, 144)] {
            let file = saved(two_halves(sides.0, sides.1), format)?;
            assert_eq!(drawn(&file)?, None, "{format:?} {sides:?}");
        }
    }
    let small = DynamicImage::from(two_halves(120, 40)).into_rgba8();
    assert_eq!(drawn(&saved(small, ImageFormat::Gif)?)?, None);

    // It would lose what moves.
    let frames = [RED, BLUE, RED].map(|Rgb([red, green, blue])| {
        Frame::new(RgbaImage::from_pixel(
            700,
            200,
            Rgba([red, green, blue, 255]),
        ))
    });
    let mut moving = Vec::new();
    let mut encoder = GifEncoder::new_with_speed(&mut moving, 30);
    for frame in frames {
        encoder.encode_frame(frame)?;
    }
    drop(encoder);
    assert_eq!(drawn(&moving)?, None);
    // One that is too long for an email shows its first picture.
    let (still, _) = picture(&too_long(moving))?;
    assert!(is_near(still.get_pixel(9, 9), RED.0));

    // Smaller, its cells run into one another, which takes more bytes than it saves.
    let cells = saved(many_colours(1400, 336, 14), ImageFormat::Png)?;
    assert!(cells.len() < MAX_CARRIED_LOGO_BYTES);
    assert_eq!(drawn(&cells)?, None);
    Ok(())
}

#[test]
fn a_photo_is_turned_as_it_says_it_was_taken() -> TestResult {
    // Upright: red above blue, to be turned by a quarter to the right.
    let upright = RgbImage::from_fn(300, 900, |_, y| if y < 450 { RED } else { BLUE });
    let mut file = saved(upright, ImageFormat::Jpeg)?;
    let turned =
        b"\xff\xe1\0\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    file.splice(2..2, turned.iter().copied());

    let (picture, format) = picture(&file)?;
    assert_eq!(format, ImageFormat::Jpeg);
    assert_eq!(picture.dimensions(), (432, 144));
    assert!(is_near(picture.get_pixel(5, 72), BLUE.0));
    assert!(is_near(picture.get_pixel(427, 72), RED.0));
    Ok(())
}

#[test]
fn a_logo_keeps_its_colours_and_its_edges() -> TestResult {
    // Red beside something clear, which would be green if it could be seen.
    let edge = RgbaImage::from_fn(900, 300, |x, _| {
        Rgba(if x < 451 {
            [255, 0, 0, 255]
        } else {
            [0, 255, 0, 0]
        })
    });
    let (picture, _) = picture(&too_long(saved(edge, ImageFormat::Png)?))?;
    for pixel in picture.pixels().filter(|pixel| pixel.0[3] > 0) {
        assert_eq!(pixel.0[..3], RED.0);
    }

    // The numbers of a colour are others on a screen that shows more of them.
    let wide = RgbImage::from_pixel(900, 300, Rgb([100, 150, 200]));
    let mut file = Vec::new();
    let mut encoder = PngEncoder::new(&mut file);
    encoder.set_icc_profile(ColorProfile::new_display_p3().encode()?)?;
    encoder.write_image(wide.as_raw(), 900, 300, ExtendedColorType::Rgb8)?;
    let (picture, _) = self::picture(&too_long(file))?;
    let pixel = picture.get_pixel(100, 72);
    assert!(is_near(pixel, [83, 152, 205]), "{pixel:?}");
    Ok(())
}

#[test]
fn what_is_no_logo_is_refused() -> TestResult {
    let png = too_long(saved(many_colours(700, 300, 1), ImageFormat::Png)?);
    let broken = drawn(&png[..MAX_CARRIED_LOGO_BYTES / 2]);
    assert!(matches!(broken, Err(NotDrawn::Picture(_))), "{broken:?}");

    // It says that it is this large, in fifteen bytes: the header, and the start of a picture.
    let huge = drawn(b"GIF89a\xff\xff\xff\xff\0\0\0,\0");
    assert!(matches!(huge, Err(NotDrawn::TooLarge)), "{huge:?}");

    for other in [
        &b"II*\0\x08\0\0\0"[..],
        b"BM\x46\0\0\0",
        b"\x1f\x8b\x08\0\0\0\0\0",
        b"",
    ] {
        assert!(drawn(other).is_err(), "{other:?}");
    }
    assert!(drawn(b"<html><body>Not a picture</body></html>").is_err());

    let nothing = drawn(&svg(r#"width="120" height="40""#, "<g/>"));
    assert!(matches!(nothing, Err(NotDrawn::Empty)), "{nothing:?}");

    // Each entity stands for ten of the one before.
    let mut entities = r#"<!ENTITY e0 "laugh">"#.to_string();
    for number in 1..12 {
        let ten = format!("&e{};", number - 1).repeat(10);
        entities.push_str(&format!(r#"<!ENTITY e{number} "{ten}">"#));
    }
    let picture = String::from_utf8(svg("", &format!("<title>&e11;</title>{HALVES}")))?;
    let laughs = drawn(format!("<!DOCTYPE svg [{entities}]>{picture}").as_bytes());
    assert!(matches!(laughs, Err(NotDrawn::Xml(_))), "{laughs:?}");
    Ok(())
}

#[test]
fn the_sides_are_those_of_the_headers() {
    let page = include_str!("../../templates/Partials/CustomLogo.hbs");
    assert!(page.contains("max-height: 48px; max-width: 200px;"));
    let own = include_str!("../../templates/Partials/Logo.hbs");
    assert!(own.contains("height: 32px; width: auto; max-width: 200px;"));
    assert_eq!(page_logo().sides(), [600, 144]);
    assert_eq!(Logo::Installation(String::new()).sides(), [600, 96]);
}

fn page_logo() -> Logo {
    Logo::StatusPage("9c3a7b52-6b1e-4f0a-8d5c-2e4f6a8b0c1d".to_string())
}

/// Draws with a shell in place of the server's own binary. `$0` and `$1` are the sides.
fn shell(script: &str) -> LogoPainter {
    LogoPainter::new("/bin/sh", &["-c", script])
}

#[tokio::test]
async fn the_emails_of_a_minute_share_one_read_and_one_drawing() -> TestResult {
    let folder = tempfile::tempdir()?;
    let made = saved(two_halves(9, 3), ImageFormat::Png)?;
    std::fs::write(folder.path().join("made"), &made)?;
    let path = folder.path().display();
    let logos = EmailLogos::drawn_by(Some(shell(&format!(
        "cat > {path}/file; echo $0 $1 >> {path}/sides; cat {path}/made"
    ))));
    let file = svg("", HALVES);
    let reads = AtomicUsize::new(0);
    for of in [page_logo(), Logo::Installation("data:".to_string())] {
        let emails = (0..5).map(|_| {
            logos.get(&of, async {
                reads.fetch_add(1, Ordering::SeqCst);
                Ok(Some(file.clone()))
            })
        });
        for logo in futures::future::join_all(emails).await {
            assert_eq!(logo, to_carried_logo(&made, of.name()));
        }
    }
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(std::fs::read(folder.path().join("file"))?, file);
    let sides = std::fs::read_to_string(folder.path().join("sides"))?;
    assert_eq!(sides, "600 144\n600 96\n");
    Ok(())
}

/// The limit on its memory counts what its allocator keeps, so it is to keep nothing.
#[tokio::test]
async fn the_process_keeps_no_memory_and_sees_none_of_the_servers_settings() -> TestResult {
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let sees = shell("cat > /dev/null; env").draw(b"", [600, 144]).await?;
    let sees = String::from_utf8(sees.ok_or("it sees nothing")?)?;
    let (name, value) = HANDS_MEMORY_BACK_AT_ONCE;
    assert!(sees.contains(&format!("{name}={value}\n")), "{sees}");
    assert!(!sees.contains("CARGO"), "{sees}");
    Ok(())
}

#[tokio::test]
async fn a_logo_that_is_not_drawn_goes_as_it_was_uploaded_or_not_at_all() -> TestResult {
    let small = saved(two_halves(120, 40), ImageFormat::Png)?;
    let drawing = svg("", HALVES);
    for painter in [
        shell("cat > /dev/null; exit 0"),
        shell("cat > /dev/null; echo it cannot be >&2; exit 1"),
        shell("cat > /dev/null; echo this is no picture"),
        shell("exit 3"),
        shell("kill -ABRT $$"),
        shell("exec sleep 60").within(Duration::from_millis(200)),
        LogoPainter::new("/nonexistent/program", &[]),
    ] {
        let what = format!("{painter:?}");
        for (file, carried) in [(&small, to_carried_logo(&small, "logo")), (&drawing, None)] {
            let logos = EmailLogos::drawn_by(Some(painter.clone()));
            let own = Logo::Installation("data:".to_string());
            let logo = logos.get(&own, async { Ok(Some(file.clone())) }).await;
            assert_eq!(logo, carried, "{what}");
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_process_that_takes_too_long_is_ended() -> TestResult {
    let folder = tempfile::tempdir()?;
    let id = folder.path().join("id");
    let script = format!("echo $$ > {}; exec sleep 300", id.display());
    let painter = shell(&script).within(Duration::from_secs(3));
    let logos = EmailLogos::drawn_by(Some(painter));
    let file = svg("", HALVES);
    assert_eq!(
        logos.get(&page_logo(), async { Ok(Some(file)) }).await,
        None
    );

    let process = format!("/proc/{}", std::fs::read_to_string(&id)?.trim());
    for _ in 0..200 {
        if !std::path::Path::new(&process).exists() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("it still runs".into())
}

#[tokio::test(start_paused = true)]
async fn a_new_logo_is_carried_a_minute_later_and_one_that_was_not_read_sooner() -> TestResult {
    let logos = EmailLogos::default();
    let logo = |width: u32| saved(two_halves(width, 40), ImageFormat::Png);
    let (first, second) = (logo(80)?, logo(120)?);
    let read = async |file: Result<&[u8], DbError>| {
        let file = file.map(|file| Some(file.to_vec()));
        logos.get(&page_logo(), async { file }).await
    };
    let carried = |file: &[u8]| to_carried_logo(file, "status-page-logo");

    let away = DbError::Database("the database is away".to_string());
    assert_eq!(read(Err(away)).await, None);
    assert_eq!(read(Ok(&first)).await, None);
    tokio::time::advance(READ_AGAIN_AFTER).await;
    assert_eq!(read(Ok(&first)).await, carried(&first));
    assert_eq!(read(Ok(&second)).await, carried(&first));
    tokio::time::advance(KEPT_FOR).await;
    assert_eq!(read(Ok(&second)).await, carried(&second));
    Ok(())
}
