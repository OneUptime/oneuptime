//! Draws one logo, in the process that [`super::draw_logo`] runs in.

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    AnimationDecoder as _, DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, Rgba,
    RgbaImage,
};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
use ou_markdown::MAX_CARRIED_LOGO_BYTES;
use resvg::usvg::roxmltree;
use resvg::{tiny_skia, usvg};
use std::io::Cursor;
use thiserror::Error;

/// The most memory a picture may take once it is read: 8,000 by 8,000 pixels.
const MAX_PICTURE_BYTES: u64 = 256 * 1000 * 1000;

/// What the words of an SVG are made of. The server has no font to draw them in.
const WORDS: [&str; 4] = ["text", "tspan", "textPath", "foreignObject"];

const JPEG_QUALITY: u8 = 90;

/// Why no image was made of a logo.
#[derive(Debug, Error)]
pub(super) enum NotDrawn {
    #[error("it is not a PNG, JPEG, GIF, WebP or SVG")]
    NoImage,
    #[error("it is an SVG with words, and the server has no font to draw them in. Words that were turned into outlines are drawn")]
    HasWords,
    #[error("it has too many pixels")]
    TooLarge,
    #[error("there is nothing to see on it")]
    Empty,
    #[error(transparent)]
    Picture(#[from] image::ImageError),
    #[error(transparent)]
    Xml(#[from] roxmltree::Error),
    #[error(transparent)]
    Svg(#[from] usvg::Error),
}

/// The image that an email carries for the logo `file`, at most `width` by `height` pixels, or
/// nothing where the file can go as it is.
pub(super) fn draw(file: &[u8], width: u32, height: u32) -> Result<Option<Vec<u8>>, NotDrawn> {
    match image::guess_format(file) {
        Ok(
            format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP),
        ) => draw_picture(file, format, width, height),
        Ok(_) => Err(NotDrawn::NoImage),
        Err(_) => written(draw_svg(file, width, height)?, false).map(Some),
    }
}

fn draw_picture(
    file: &[u8],
    format: ImageFormat,
    width: u32,
    height: u32,
) -> Result<Option<Vec<u8>>, NotDrawn> {
    let mut decoder = ImageReader::with_format(Cursor::new(file), format).into_decoder()?;
    if decoder.total_bytes() > MAX_PICTURE_BYTES {
        return Err(NotDrawn::TooLarge);
    }
    let turned = decoder.orientation()?;
    // The sides that the header gives it, before it is turned.
    let (width, height) = match turned {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (height, width),
        _ => (width, height),
    };
    let (wide, high) = decoder.dimensions();
    // Every mail client draws the others as they are.
    let can_go = format != ImageFormat::WebP && file.len() <= MAX_CARRIED_LOGO_BYTES;
    let fits = wide <= width && high <= height;
    if can_go && (fits || (format == ImageFormat::Gif && moves(file))) {
        return Ok(None);
    }

    let profile = decoder.icc_profile().unwrap_or_default();
    let picture = DynamicImage::from_decoder(decoder)?;
    let (wide, high) = if fits {
        (wide, high)
    } else {
        sides_within(f64::from(wide), f64::from(high), width, height)
    };
    let mut small = resized(picture, wide, high);
    if let Some(shown) = profile.and_then(|profile| in_screen_colours(&small, &profile)) {
        small = shown;
    }
    let mut small = DynamicImage::from(small);
    small.apply_orientation(turned);
    let image = written(small.into_rgba8(), format == ImageFormat::Jpeg)?;
    // Every email to every reader carries it, so the smaller file goes.
    Ok((!can_go || image.len() < file.len()).then_some(image))
}

/// Whether a GIF has more than one picture.
fn moves(gif: &[u8]) -> bool {
    GifDecoder::new(Cursor::new(gif))
        .is_ok_and(|gif| gif.into_frames().take(2).filter(Result::is_ok).count() == 2)
}

/// The sides of something `wide` by `high` that fills `width` by `height` without being cut off.
fn sides_within(wide: f64, high: f64, width: u32, height: u32) -> (u32, u32) {
    let scale = (f64::from(width) / wide).min(f64::from(height) / high);
    let side = |length: f64| ((length * scale).round() as u32).max(1);
    (side(wide), side(high))
}

/// `picture` with `width` by `height` pixels.
fn resized(mut picture: DynamicImage, width: u32, height: u32) -> RgbaImage {
    let sees_through = picture.color().has_alpha();
    if sees_through {
        // The colour behind a clear part would show at its edge if it counted like the others.
        let mut pixels = picture.into_rgba8();
        change_colours(&mut pixels, |colour, seen| (colour * seen + 127) / 255);
        picture = DynamicImage::from(pixels);
    }
    let (wide, high) = (picture.width(), picture.height());
    if wide > 4 * width || high > 4 * height {
        // Averages, which are quick to make, and still many more than are needed.
        picture = picture.thumbnail_exact(wide.min(3 * width), high.min(3 * height));
    }
    let mut small = picture
        .resize_exact(width, height, FilterType::Lanczos3)
        .into_rgba8();
    if sees_through {
        change_colours(&mut small, |colour, seen| {
            (colour * 255 + seen / 2).checked_div(seen).unwrap_or(0)
        });
    }
    small
}

/// Has `change` make each colour anew from what it is and how much of its pixel is seen.
fn change_colours(picture: &mut RgbaImage, change: impl Fn(u32, u32) -> u32) {
    for Rgba([red, green, blue, seen]) in picture.pixels_mut() {
        for colour in [red, green, blue] {
            *colour = change(u32::from(*colour), u32::from(*seen)).min(255) as u8;
        }
    }
}

/// `picture`, whose colours are those of `profile`, in the colours of a screen.
fn in_screen_colours(picture: &RgbaImage, profile: &[u8]) -> Option<RgbaImage> {
    let profile = ColorProfile::new_from_slice(profile).ok()?;
    if profile.color_space != DataColorSpace::Rgb {
        return None;
    }
    let screen = ColorProfile::new_srgb();
    let options = TransformOptions::default();
    let transform = profile
        .create_transform_8bit(Layout::Rgba, &screen, Layout::Rgba, options)
        .ok()?;
    let mut shown = vec![0; picture.as_raw().len()];
    transform.transform(picture.as_raw(), &mut shown).ok()?;
    RgbaImage::from_raw(picture.width(), picture.height(), shown)
}

/// An SVG drawn to fill `width` by `height`.
fn draw_svg(file: &[u8], width: u32, height: u32) -> Result<RgbaImage, NotDrawn> {
    let text = std::str::from_utf8(file).map_err(|_| NotDrawn::NoImage)?;
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..roxmltree::ParsingOptions::default()
    };
    let xml = roxmltree::Document::parse_with_options(text, options)?;
    if xml
        .descendants()
        .any(|part| WORDS.contains(&part.tag_name().name()))
    {
        return Err(NotDrawn::HasWords);
    }
    // It may hold pictures itself. One that it names is not read, neither a file nor an address.
    let mut resolvers = usvg::Resolvers::default();
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    let svg = usvg::Tree::from_xmltree(&xml, &usvg::Options::default(), &resolvers)?;

    let size = svg.size();
    let (wide, high) = sides_within(size.width().into(), size.height().into(), width, height);
    let mut pixels = tiny_skia::Pixmap::new(wide, high).ok_or(NotDrawn::TooLarge)?;
    let scale =
        tiny_skia::Transform::from_scale(wide as f32 / size.width(), high as f32 / size.height());
    resvg::render(&svg, scale, &mut pixels.as_mut());
    RgbaImage::from_raw(wide, high, pixels.take_demultiplied()).ok_or(NotDrawn::TooLarge)
}

/// `picture` as a file: a JPEG again if it was one, else a PNG.
fn written(picture: RgbaImage, is_jpeg: bool) -> Result<Vec<u8>, NotDrawn> {
    if picture.pixels().all(|pixel| pixel.0[3] == 0) {
        return Err(NotDrawn::Empty);
    }
    let is_solid = picture.pixels().all(|pixel| pixel.0[3] == 255);
    let mut picture = DynamicImage::from(picture);
    if is_solid {
        picture = DynamicImage::from(picture.into_rgb8());
    }
    let mut file = Vec::new();
    if is_jpeg {
        picture.write_with_encoder(JpegEncoder::new_with_quality(&mut file, JPEG_QUALITY))?;
    } else {
        let (compression, filter) = (CompressionType::Best, PngFilter::Adaptive);
        picture.write_with_encoder(PngEncoder::new_with_quality(&mut file, compression, filter))?;
    }
    Ok(file)
}
