//! The colour an email writes a state, severity or status name in: Node's `EmailColorUtil`,
//! with the `ColorContrast` it reads (`Common/Utils/Email/EmailColorUtil.ts`,
//! `Common/Utils/ColorContrast.ts`).
//!
//! A detail card's row paints such a name in its own colour (`Partials/DetailBoxField.hbs`):
//! a dot in `{name}Color`, and the name in `{name}TextColor` - the colour itself when it reads
//! on the card, else the nearest shade of it that does. A yellow severity is written in a dark
//! amber; a white one in grey, never white on the card's near-white.
//!
//! Node's jobs set the pair with `EmailColorUtil.getTemplateVariables`. The Rust builders
//! wrote `#ffffff` for every text colour, which left those names white on the card, so the
//! worker's email channel (`ou_workers::user_notifications::ChannelDispatcher::send_email`)
//! works the pair out again, as Node's jobs did, for every `{name}Color` an email gives a
//! `{name}TextColor` beside ([`shade_paired_text_colors`]). `render_email` itself renders what
//! it is given, as Node's `MailService.render` does.

use crate::handlebars::is_js_space;
use serde_json::{Map, Value};

/// A colour's red, green and blue (`Types/Color`'s `RGB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    /// Red, 0 to 255.
    pub red: u8,
    /// Green, 0 to 255.
    pub green: u8,
    /// Blue, 0 to 255.
    pub blue: u8,
}

/// The detail card's background (`EMAIL_COLOR_SURFACE`).
pub const EMAIL_COLOR_SURFACE: Rgb = Rgb {
    red: 238,
    green: 242,
    blue: 247,
};

/// WCAG 2 AA for normal text, which the names are set in (`EMAIL_COLOR_TEXT_CONTRAST`).
pub const EMAIL_COLOR_TEXT_CONTRAST: f64 = 4.5;

/// How saturated a shaded name may be, at most (`MAX_TEXT_SATURATION`).
const MAX_TEXT_SATURATION: f64 = 0.8;

/// A colour and the shade of it a name is written in, both `#rrggbb` (`EmailColorPair`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailColorPair {
    /// The colour itself, for the dot.
    pub color: String,
    /// The colour, or the nearest shade of it that reads on the card.
    pub text_color: String,
}

/// The digits of a hex colour, `#` optional: 3, 6 or 8 of them (`HEX_PATTERN`).
fn hex_digits(value: &str) -> Option<&str> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    let is_hex = digits.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    (is_hex && matches!(digits.len(), 3 | 6 | 8)).then_some(digits)
}

/// A cursor over an `rgb()` colour, as the patterns read one.
struct Reading<'a> {
    rest: &'a str,
}

impl<'a> Reading<'a> {
    fn eat(&mut self, prefix: &str) -> bool {
        match self.rest.strip_prefix(prefix) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    /// `\s*`: how many it took.
    fn spaces(&mut self) -> usize {
        let trimmed = self.rest.trim_start_matches(is_js_space);
        let taken = self.rest.len() - trimmed.len();
        self.rest = trimmed;
        taken
    }

    /// `\d+`, at most `most` of them: the digits.
    fn digits(&mut self, most: usize) -> &'a str {
        let count = self
            .rest
            .bytes()
            .take(most)
            .take_while(u8::is_ascii_digit)
            .count();
        let (digits, rest) = self.rest.split_at(count);
        self.rest = rest;
        digits
    }

    /// `\d{1,3}`: a channel, when one is there.
    fn channel(&mut self) -> Option<&'a str> {
        let digits = self.digits(3);
        (!digits.is_empty()).then_some(digits)
    }

    /// `(?:\s*,\s*|\s+)`: what parts two channels.
    fn separator(&mut self) -> bool {
        let spaces = self.spaces();
        if self.eat(",") {
            self.spaces();
            true
        } else {
            spaces > 0
        }
    }

    /// `(?:\d{1,3}(?:\.\d+)?%|\d*\.?\d+)`: an alpha, as a percentage or a number.
    fn alpha(&mut self) -> bool {
        let start = self.rest;
        let whole = self.digits(3);
        if !whole.is_empty() {
            let after_whole = self.rest;
            if self.eat(".") && self.digits(usize::MAX).is_empty() {
                self.rest = after_whole;
            }
            if self.eat("%") {
                return true;
            }
        }
        self.rest = start;
        let leading = self.digits(usize::MAX);
        let before_point = self.rest;
        if self.eat(".") {
            if !self.digits(usize::MAX).is_empty() {
                return true;
            }
            self.rest = before_point;
        }
        // `\d*` gives a digit back to `\d+` when it took them all.
        !leading.is_empty()
    }
}

/// Whether `value` is an `rgb()` or `rgba()` colour (`SAFE_RGB_PATTERN`), its three channels
/// when it is.
fn safe_rgb_channels(value: &str) -> Option<[&str; 3]> {
    let mut reading = Reading { rest: value };
    if !reading.eat("rgb") {
        return None;
    }
    reading.eat("a");
    if !reading.eat("(") {
        return None;
    }
    reading.spaces();
    let red = reading.channel()?;
    if !reading.separator() {
        return None;
    }
    let green = reading.channel()?;
    if !reading.separator() {
        return None;
    }
    let blue = reading.channel()?;
    let after_blue = reading.rest;
    reading.spaces();
    if reading.eat(",") || reading.eat("/") {
        reading.spaces();
        if !reading.alpha() {
            return None;
        }
    } else {
        reading.rest = after_blue;
    }
    reading.spaces();
    (reading.eat(")") && reading.rest.is_empty()).then_some([red, green, blue])
}

/// `ColorContrast.parseColor`: a hex or `rgb()` colour's channels, or none for anything else.
pub fn parse_color(color: &str) -> Option<Rgb> {
    let value = color.trim_matches(is_js_space).to_lowercase();
    if let Some(digits) = hex_digits(&value) {
        let digits: String = if digits.len() == 3 {
            digits.chars().flat_map(|c| [c, c]).collect()
        } else {
            digits.to_string()
        };
        let channel = |at: usize| {
            digits
                .get(at..at + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        };
        return Some(Rgb {
            red: channel(0)?,
            green: channel(2)?,
            blue: channel(4)?,
        });
    }
    let [red, green, blue] = safe_rgb_channels(&value)?;
    Some(Rgb {
        red: red.parse().ok()?,
        green: green.parse().ok()?,
        blue: blue.parse().ok()?,
    })
}

/// `Color.rgbToColor`: `#rrggbb`.
fn to_hex(rgb: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb.red, rgb.green, rgb.blue)
}

/// `EmailColorUtil.sanitize`: a colour written any common way, as `#rrggbb`; none for what is
/// not a colour (a name, `url(...)`, a broken hex).
pub fn sanitize(color: &str) -> Option<String> {
    let value = color.trim_matches(is_js_space).to_lowercase();
    if hex_digits(&value).is_none() && safe_rgb_channels(&value).is_none() {
        return None;
    }
    parse_color(&value).map(to_hex)
}

/// `ColorContrast.getRelativeLuminance`.
pub fn relative_luminance(rgb: Rgb) -> f64 {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb.red) + 0.7152 * linear(rgb.green) + 0.0722 * linear(rgb.blue)
}

/// `ColorContrast.getContrastRatio`.
pub fn contrast_ratio(first: Rgb, second: Rgb) -> f64 {
    let a = relative_luminance(first);
    let b = relative_luminance(second);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[derive(Debug, Clone, Copy)]
struct Hsl {
    hue: f64,
    saturation: f64,
    lightness: f64,
}

fn rgb_to_hsl(rgb: Rgb) -> Hsl {
    let red = f64::from(rgb.red) / 255.0;
    let green = f64::from(rgb.green) / 255.0;
    let blue = f64::from(rgb.blue) / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = (max + min) / 2.0;
    #[allow(clippy::float_cmp)]
    if max == min {
        return Hsl {
            hue: 0.0,
            saturation: 0.0,
            lightness,
        };
    }
    let delta = max - min;
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    #[allow(clippy::float_cmp)]
    let hue = if max == red {
        (green - blue) / delta + if green < blue { 6.0 } else { 0.0 }
    } else if max == green {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    };
    Hsl {
        hue: hue / 6.0,
        saturation,
        lightness,
    }
}

/// A channel of 0 to 1 as 0 to 255, rounded as JavaScript's `Math.round` rounds.
fn to_channel(value: f64) -> u8 {
    let rounded = (value * 255.0 + 0.5).floor().clamp(0.0, 255.0);
    // In range and whole: the cast loses nothing.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let channel = rounded as u8;
    channel
}

fn hsl_to_rgb(hsl: Hsl) -> Rgb {
    let Hsl {
        hue,
        saturation,
        lightness,
    } = hsl;
    if saturation == 0.0 {
        let gray = to_channel(lightness);
        return Rgb {
            red: gray,
            green: gray,
            blue: gray,
        };
    }
    let q = if lightness < 0.5 {
        lightness * (1.0 + saturation)
    } else {
        lightness + saturation - lightness * saturation
    };
    let p = 2.0 * lightness - q;
    let channel = |offset: f64| {
        let mut t = hue + offset;
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        let value = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 1.0 / 2.0 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        to_channel(value)
    };
    Rgb {
        red: channel(1.0 / 3.0),
        green: channel(0.0),
        blue: channel(-1.0 / 3.0),
    }
}

/// `ColorContrast.getReadableShade`: `color` when it reads on `background` at
/// `minimum_contrast`, else the nearest shade of it that does - its hue kept, its saturation
/// capped at `maximum_saturation`, its lightness moved away from the background's.
pub fn readable_shade(
    color: Rgb,
    background: Rgb,
    minimum_contrast: f64,
    maximum_saturation: Option<f64>,
) -> Rgb {
    if contrast_ratio(color, background) >= minimum_contrast {
        return color;
    }
    let original = rgb_to_hsl(color);
    let hsl = Hsl {
        saturation: original.saturation.min(maximum_saturation.unwrap_or(1.0)),
        ..original
    };
    let passes = |lightness: f64| {
        contrast_ratio(hsl_to_rgb(Hsl { lightness, ..hsl }), background) >= minimum_contrast
    };
    if passes(hsl.lightness) {
        return hsl_to_rgb(hsl);
    }
    let mut low = hsl.lightness;
    let mut high = if relative_luminance(background) < 0.5 {
        1.0
    } else {
        0.0
    };
    for _ in 0..24 {
        let middle = (low + high) / 2.0;
        if passes(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    hsl_to_rgb(Hsl {
        lightness: high,
        ..hsl
    })
}

/// `EmailColorUtil.getColorPair`: the colour, and the shade a name is written in on the card;
/// none for what is not a colour.
pub fn color_pair(color: &str) -> Option<EmailColorPair> {
    let sanitized = sanitize(color)?;
    let rgb = parse_color(&sanitized)?;
    let text = readable_shade(
        rgb,
        EMAIL_COLOR_SURFACE,
        EMAIL_COLOR_TEXT_CONTRAST,
        Some(MAX_TEXT_SATURATION),
    );
    Some(EmailColorPair {
        color: sanitized,
        text_color: to_hex(text),
    })
}

/// `EmailColorUtil.getTemplateVariables`: `{name}Color` and `{name}TextColor` for `color`, or
/// neither when it is not a colour.
pub fn template_variables(name: &str, color: Option<&str>) -> Vec<(String, String)> {
    color
        .and_then(color_pair)
        .map(|pair| {
            vec![
                (format!("{name}Color"), pair.color),
                (format!("{name}TextColor"), pair.text_color),
            ]
        })
        .unwrap_or_default()
}

/// Works out again, as Node's `EmailColorUtil.getTemplateVariables` did, every
/// `{name}TextColor` an email's variables give beside a `{name}Color`: the colour, sanitized,
/// and the shade of it a name reads in on the card. A pair whose colour is not one is taken
/// out, as Node never set it. A colour without a text colour is left as it is.
pub fn shade_paired_text_colors(vars: &mut Map<String, Value>) {
    let names: Vec<String> = vars
        .keys()
        .filter_map(|key| key.strip_suffix("TextColor"))
        .filter(|name| !name.is_empty())
        .filter(|name| vars.contains_key(&format!("{name}Color")))
        .map(str::to_string)
        .collect();
    for name in names {
        let color_key = format!("{name}Color");
        let text_key = format!("{name}TextColor");
        let pair = vars
            .get(&color_key)
            .and_then(Value::as_str)
            .and_then(color_pair);
        match pair {
            Some(pair) => {
                vars.insert(color_key, Value::String(pair.color));
                vars.insert(text_key, Value::String(pair.text_color));
            }
            None => {
                vars.remove(&color_key);
                vars.remove(&text_key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_colour_written_any_common_way_is_read_as_node_reads_it() {
        for (input, expected) in [
            ("#ef4444", "#ef4444"),
            ("#EF4444", "#ef4444"),
            ("ef4444", "#ef4444"),
            ("  #ef4444  ", "#ef4444"),
            ("#f44", "#ff4444"),
            ("#F44", "#ff4444"),
            ("#ef4444cc", "#ef4444"),
            ("rgb(239, 68, 68)", "#ef4444"),
            ("rgb(239,68,68)", "#ef4444"),
            ("RGB(239, 68, 68)", "#ef4444"),
            ("rgb(239 68 68)", "#ef4444"),
            ("rgba(239, 68, 68, 0.5)", "#ef4444"),
            ("rgba(239, 68, 68, 1)", "#ef4444"),
            ("rgba(239, 68, 68, .25)", "#ef4444"),
            ("rgba(239, 68, 68, 50%)", "#ef4444"),
            ("rgb(239 68 68 / 50%)", "#ef4444"),
            ("rgb(0, 0, 0)", "#000000"),
            ("rgb(255, 255, 255)", "#ffffff"),
        ] {
            assert_eq!(sanitize(input).as_deref(), Some(expected), "{input}");
        }
        for refused in [
            "",
            "   ",
            "red",
            "transparent",
            "currentColor",
            "inherit",
            "#12345",
            "#1234",
            "#ggg",
            "rgb(256, 0, 0)",
            "rgb(1, 2)",
            "rgb(1, 2, 3",
            "rgba(1, 2, 3, 10.)",
            "url(javascript:alert(1))",
            "#fff; background-image: url(https://evil.example/track.gif)",
            "#fff;background:url(x)",
            "rgb(1, 2, 3); background: url(x)",
            "rgb(1, 2, 3) url(x)",
            "rgb(1,2,3))",
            "#fff\" onmouseover=\"alert(1)",
            "#fff' onmouseover='alert(1)",
            "#fff><script>alert(1)</script>",
            "</style><script>alert(1)</script>",
            "expression(alert(1))",
            "#fff\nposition: fixed",
            "#fff/**/;x:y",
            "#ef4444 !important",
            "{{color}}",
            "aéaaa",
            "#é12a1",
            "#ффф",
            "#éééééé",
            "цвет",
        ] {
            assert_eq!(sanitize(refused), None, "{refused}");
        }
        assert_eq!(sanitize(&format!("#{}", "f".repeat(10_000))), None);
    }

    #[test]
    fn a_name_reads_on_the_card_in_its_colour_or_the_nearest_shade_that_does() {
        // Dark enough already: kept exactly.
        for kept in ["#1e3a8a", "#000000"] {
            assert_eq!(
                color_pair(kept),
                Some(EmailColorPair {
                    color: kept.to_string(),
                    text_color: kept.to_string(),
                })
            );
        }
        // Too light to read: a darker shade of it, that reads.
        for light in ["#facc15", "#ffffff", "#22c55e", "#ef4444", "#3b82f6"] {
            let pair = color_pair(light);
            assert!(pair.is_some(), "{light} is a colour");
            let Some(pair) = pair else { continue };
            assert_eq!(pair.color, light);
            assert_ne!(pair.text_color, light);
            let shade = parse_color(&pair.text_color);
            assert!(
                shade.is_some_and(|shade| {
                    contrast_ratio(shade, EMAIL_COLOR_SURFACE) >= EMAIL_COLOR_TEXT_CONTRAST
                }),
                "{light}: {pair:?}"
            );
        }
        assert_eq!(
            template_variables("incidentSeverity", Some("not a colour")),
            Vec::new()
        );
        assert_eq!(template_variables("incidentSeverity", None), Vec::new());
    }

    #[test]
    fn an_emails_text_colours_are_worked_out_from_the_colours_beside_them() {
        let mut vars = json!({
            "currentStateColor": "#FACC15",
            "currentStateTextColor": "#ffffff",
            "incidentSeverityColor": "javascript:alert(1)",
            "incidentSeverityTextColor": "#ffffff",
            "brandColor": "#123456",
            "TextColor": "#ffffff",
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        shade_paired_text_colors(&mut vars);
        let expected = color_pair("#facc15").map(|pair| pair.text_color);
        assert_eq!(vars["currentStateColor"], "#facc15");
        assert_eq!(
            vars.get("currentStateTextColor").and_then(Value::as_str),
            expected.as_deref()
        );
        assert!(!vars.contains_key("incidentSeverityColor"));
        assert!(!vars.contains_key("incidentSeverityTextColor"));
        assert_eq!(vars["brandColor"], "#123456");
        assert_eq!(vars["TextColor"], "#ffffff");
    }
}
