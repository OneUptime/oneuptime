//! BSON, as Node's mongodb driver wrote a command and read a reply: a JavaScript value written
//! by js-bson's rules (a whole number that fits 32 bits as an int32, any other number as a
//! double), and a reply read the way the agent's `command` handed it to the diagnostics -
//! relaxed Extended JSON (`BSON.EJSON.serialize(reply, { relaxed: true })`): numbers as numbers,
//! a date as `{"$date": "<ISO 8601>"}`, an ObjectId as `{"$oid": ...}`, a timestamp as
//! `{"$timestamp": {"t", "i"}}`, and so on.

use super::value::{iso_from_millis, Obj, Val};
use base64::Engine as _;

/// A value to write.
#[derive(Debug, Clone, PartialEq)]
pub enum Bson {
    Double(f64),
    Str(String),
    Doc(Vec<(String, Bson)>),
    Arr(Vec<Bson>),
    /// Subtype and bytes.
    Binary(u8, Vec<u8>),
    Bool(bool),
    Null,
    Int32(i32),
    Int64(i64),
}

/// A document to write, from pairs.
pub fn doc(pairs: Vec<(&str, Bson)>) -> Bson {
    Bson::Doc(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

/// A JavaScript value as js-bson writes it.
pub fn bson_of(value: &Val) -> Bson {
    match value {
        Val::Null => Bson::Null,
        Val::Bool(flag) => Bson::Bool(*flag),
        Val::Num(number) => {
            if number.fract() == 0.0
                && number.is_finite()
                && *number >= f64::from(i32::MIN)
                && *number <= f64::from(i32::MAX)
            {
                Bson::Int32(*number as i32)
            } else {
                Bson::Double(*number)
            }
        }
        Val::Str(text) => Bson::Str(text.clone()),
        Val::Arr(items) => Bson::Arr(items.iter().map(bson_of).collect()),
        Val::Obj(object) => Bson::Doc(
            object
                .entries()
                .iter()
                .map(|(key, value)| (key.clone(), bson_of(value)))
                .collect(),
        ),
    }
}

fn write_cstring(out: &mut Vec<u8>, text: &str) {
    // A key holding NUL would end early: js-bson refuses it, and no command here has one.
    out.extend(text.bytes().filter(|b| *b != 0));
    out.push(0);
}

fn write_element(out: &mut Vec<u8>, key: &str, value: &Bson) {
    let kind: u8 = match value {
        Bson::Double(_) => 0x01,
        Bson::Str(_) => 0x02,
        Bson::Doc(_) => 0x03,
        Bson::Arr(_) => 0x04,
        Bson::Binary(..) => 0x05,
        Bson::Bool(_) => 0x08,
        Bson::Null => 0x0A,
        Bson::Int32(_) => 0x10,
        Bson::Int64(_) => 0x12,
    };
    out.push(kind);
    write_cstring(out, key);
    match value {
        Bson::Double(number) => out.extend_from_slice(&number.to_le_bytes()),
        Bson::Str(text) => {
            let length = i32::try_from(text.len() + 1).unwrap_or(i32::MAX);
            out.extend_from_slice(&length.to_le_bytes());
            out.extend_from_slice(text.as_bytes());
            out.push(0);
        }
        Bson::Doc(pairs) => out.extend(encode_pairs(pairs)),
        Bson::Arr(items) => {
            let pairs: Vec<(String, Bson)> = items
                .iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item.clone()))
                .collect();
            out.extend(encode_pairs(&pairs));
        }
        Bson::Binary(subtype, bytes) => {
            let length = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
            out.extend_from_slice(&length.to_le_bytes());
            out.push(*subtype);
            out.extend_from_slice(bytes);
        }
        Bson::Bool(flag) => out.push(u8::from(*flag)),
        Bson::Null => {}
        Bson::Int32(number) => out.extend_from_slice(&number.to_le_bytes()),
        Bson::Int64(number) => out.extend_from_slice(&number.to_le_bytes()),
    }
}

fn encode_pairs(pairs: &[(String, Bson)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (key, value) in pairs {
        write_element(&mut body, key, value);
    }
    let length = i32::try_from(body.len() + 5).unwrap_or(i32::MAX);
    let mut out = Vec::with_capacity(body.len() + 5);
    out.extend_from_slice(&length.to_le_bytes());
    out.extend(body);
    out.push(0);
    out
}

/// A document's bytes.
pub fn encode_document(document: &Bson) -> Vec<u8> {
    match document {
        Bson::Doc(pairs) => encode_pairs(pairs),
        other => encode_pairs(&[("value".to_string(), other.clone())]),
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or("a BSON document ends early")?;
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn i32(&mut self) -> Result<i32, String> {
        let bytes: [u8; 4] = self.take(4)?.try_into().map_err(|_| "a short int32")?;
        Ok(i32::from_le_bytes(bytes))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes: [u8; 4] = self.take(4)?.try_into().map_err(|_| "a short uint32")?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn i64(&mut self) -> Result<i64, String> {
        let bytes: [u8; 8] = self.take(8)?.try_into().map_err(|_| "a short int64")?;
        Ok(i64::from_le_bytes(bytes))
    }

    fn f64(&mut self) -> Result<f64, String> {
        let bytes: [u8; 8] = self.take(8)?.try_into().map_err(|_| "a short double")?;
        Ok(f64::from_le_bytes(bytes))
    }

    fn cstring(&mut self) -> Result<String, String> {
        let rest = self
            .bytes
            .get(self.at..)
            .ok_or("a BSON document ends early")?;
        let end = rest
            .iter()
            .position(|b| *b == 0)
            .ok_or("a BSON name is not terminated")?;
        let text = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.at += end + 1;
        Ok(text)
    }

    fn string(&mut self) -> Result<String, String> {
        let length = usize::try_from(self.i32()?).map_err(|_| "a negative string length")?;
        if length == 0 {
            return Err("a BSON string without its terminator".to_string());
        }
        let bytes = self.take(length)?;
        Ok(String::from_utf8_lossy(&bytes[..length - 1]).into_owned())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn wrapper(key: &str, value: Val) -> Val {
    Val::Obj(Obj::new().with(key, value))
}

/// `getISOString`: a date's ISO text, without `.000` when it has no milliseconds.
fn ejson_date(ms: i64) -> Val {
    // js-bson writes a date of 1970 to 9999 as text, any other as its milliseconds.
    if (0..253_402_318_800_000).contains(&ms) {
        if let Some(text) = iso_from_millis(ms as f64) {
            let text = if ms % 1000 == 0 {
                text.replace(".000Z", "Z")
            } else {
                text
            };
            return wrapper("$date", Val::Str(text));
        }
    }
    wrapper(
        "$date",
        Val::Obj(Obj::new().with("$numberLong", Val::Str(ms.to_string()))),
    )
}

/// A Decimal128 as its text (the BSON specification's algorithm).
pub fn decimal128_text(bytes: &[u8; 16]) -> String {
    let low = u64::from_le_bytes(bytes[0..8].try_into().unwrap_or([0; 8]));
    let high = u64::from_le_bytes(bytes[8..16].try_into().unwrap_or([0; 8]));
    let negative = high >> 63 == 1;
    let combination = (high >> 58) & 0x1f;
    let sign = if negative { "-" } else { "" };
    let (biased_exponent, significand) = if combination >> 3 == 3 {
        if combination == 30 {
            return format!("{sign}Infinity");
        }
        if combination == 31 {
            return "NaN".to_string();
        }
        // A significand of more than 113 bits: not canonical, read as zero.
        (((high >> 47) & 0x3fff) as i64, 0u128)
    } else {
        let msb = u128::from((high >> 46) & 0x7);
        let significand =
            (msb << 110) | (u128::from(high & 0x3fff_ffff_ffff) << 64) | u128::from(low);
        (((high >> 49) & 0x3fff) as i64, significand)
    };
    let significand = if significand > 9_999_999_999_999_999_999_999_999_999_999 {
        0
    } else {
        significand
    };
    let exponent = biased_exponent - 6176;
    let digits = significand.to_string();
    let count = i64::try_from(digits.len()).unwrap_or(0);
    let scientific_exponent = count - 1 + exponent;
    if exponent > 0 || scientific_exponent < -6 {
        let (first, rest) = digits.split_at(1);
        let mantissa = if rest.is_empty() {
            first.to_string()
        } else {
            format!("{first}.{rest}")
        };
        let exponent_sign = if scientific_exponent < 0 { "-" } else { "+" };
        return format!(
            "{sign}{mantissa}E{exponent_sign}{}",
            scientific_exponent.abs()
        );
    }
    if exponent == 0 {
        return format!("{sign}{digits}");
    }
    let radix = count + exponent;
    if radix > 0 {
        let at = usize::try_from(radix).unwrap_or(0);
        format!("{sign}{}.{}", &digits[..at], &digits[at..])
    } else {
        format!(
            "{sign}0.{}{digits}",
            "0".repeat(usize::try_from(-radix).unwrap_or(0))
        )
    }
}

fn read_value(reader: &mut Reader<'_>, kind: u8, depth: usize) -> Result<Val, String> {
    Ok(match kind {
        0x01 => Val::Num(reader.f64()?),
        0x02 | 0x0E => Val::Str(reader.string()?),
        0x03 => Val::Obj(read_document(reader, depth + 1)?),
        0x04 => Val::Arr(
            read_document(reader, depth + 1)?
                .entries()
                .iter()
                .map(|(_, value)| value.clone())
                .collect(),
        ),
        0x05 => {
            let length = usize::try_from(reader.i32()?).map_err(|_| "a negative binary length")?;
            let subtype = reader.byte()?;
            let mut bytes = reader.take(length)?;
            // The old binary subtype repeats the length inside.
            if subtype == 0x02 && bytes.len() >= 4 {
                bytes = &bytes[4..];
            }
            wrapper(
                "$binary",
                Val::Obj(
                    Obj::new()
                        .with(
                            "base64",
                            Val::Str(base64::engine::general_purpose::STANDARD.encode(bytes)),
                        )
                        .with("subType", Val::Str(format!("{subtype:02x}"))),
                ),
            )
        }
        0x06 | 0x0A => Val::Null,
        0x07 => wrapper("$oid", Val::Str(hex(reader.take(12)?))),
        0x08 => Val::Bool(reader.byte()? != 0),
        0x09 => ejson_date(reader.i64()?),
        0x0B => {
            let pattern = reader.cstring()?;
            let mut options: Vec<char> = reader.cstring()?.chars().collect();
            options.sort_unstable();
            wrapper(
                "$regularExpression",
                Val::Obj(
                    Obj::new()
                        .with("pattern", Val::Str(pattern))
                        .with("options", Val::Str(options.into_iter().collect())),
                ),
            )
        }
        0x0C => {
            let namespace = reader.string()?;
            let id = hex(reader.take(12)?);
            wrapper(
                "$dbPointer",
                Val::Obj(
                    Obj::new()
                        .with("$ref", Val::Str(namespace))
                        .with("$id", wrapper("$oid", Val::Str(id))),
                ),
            )
        }
        0x0D => wrapper("$code", Val::Str(reader.string()?)),
        0x0F => {
            let _total = reader.i32()?;
            let code = reader.string()?;
            let scope = read_document(reader, depth + 1)?;
            Val::Obj(
                Obj::new()
                    .with("$code", Val::Str(code))
                    .with("$scope", Val::Obj(scope)),
            )
        }
        0x10 => Val::Num(f64::from(reader.i32()?)),
        0x11 => {
            let increment = reader.u32()?;
            let time = reader.u32()?;
            wrapper(
                "$timestamp",
                Val::Obj(
                    Obj::new()
                        .with("t", Val::Num(f64::from(time)))
                        .with("i", Val::Num(f64::from(increment))),
                ),
            )
        }
        0x12 => Val::Num(reader.i64()? as f64),
        0x13 => {
            let bytes: [u8; 16] = reader.take(16)?.try_into().map_err(|_| "a short decimal")?;
            wrapper("$numberDecimal", Val::Str(decimal128_text(&bytes)))
        }
        0xFF => wrapper("$minKey", Val::Num(1.0)),
        0x7F => wrapper("$maxKey", Val::Num(1.0)),
        other => {
            return Err(format!(
                "a BSON value of a type this agent does not read ({other:#04x})"
            ))
        }
    })
}

fn read_document(reader: &mut Reader<'_>, depth: usize) -> Result<Obj, String> {
    if depth > 100 {
        return Err("a BSON document nested too deeply".to_string());
    }
    let start = reader.at;
    let length = usize::try_from(reader.i32()?).map_err(|_| "a negative document length")?;
    let end = start
        .checked_add(length)
        .filter(|end| *end <= reader.bytes.len() && length >= 5)
        .ok_or("a BSON document's length does not fit")?;
    let mut document = Obj::new();
    loop {
        let kind = reader.byte()?;
        if kind == 0 {
            break;
        }
        let key = reader.cstring()?;
        let value = read_value(reader, kind, depth)?;
        document.insert(key, value);
        if reader.at >= end {
            return Err("a BSON document runs past its length".to_string());
        }
    }
    if reader.at != end {
        return Err("a BSON document's length does not match its contents".to_string());
    }
    Ok(document)
}

/// A document read as relaxed Extended JSON, and the bytes it took.
pub fn decode_document(bytes: &[u8]) -> Result<(Obj, usize), String> {
    let mut reader = Reader { bytes, at: 0 };
    let document = read_document(&mut reader, 0)?;
    Ok((document, reader.at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_written_as_js_bson_writes_it_and_a_reply_read_as_relaxed_ejson(
    ) -> Result<(), String> {
        let command = Val::Obj(
            Obj::new()
                .with("killOp", Val::Num(1.0))
                .with("op", Val::Num(4_294_967_296.0))
                .with("note", Val::Str("x".into()))
                .with("list", Val::Arr(vec![Val::Bool(true), Val::Null])),
        );
        let bytes = encode_document(&bson_of(&command));
        let (read, used) = decode_document(&bytes)?;
        assert_eq!(used, bytes.len());
        // killOp: 1 is an int32; a number past 32 bits a double: both read back as numbers.
        assert_eq!(bytes[4], 0x10);
        assert_eq!(read, command.as_object().cloned().unwrap_or_default());

        // Dates, ids, timestamps and decimals as the driver's EJSON wrote them.
        let mut reply = Vec::new();
        reply.push(0x09);
        write_cstring(&mut reply, "at");
        reply.extend_from_slice(&1_700_000_000_000i64.to_le_bytes());
        reply.push(0x09);
        write_cstring(&mut reply, "ms");
        reply.extend_from_slice(&1_700_000_000_123i64.to_le_bytes());
        reply.push(0x07);
        write_cstring(&mut reply, "id");
        reply.extend_from_slice(&[0xab; 12]);
        reply.push(0x11);
        write_cstring(&mut reply, "ts");
        reply.extend_from_slice(&7u32.to_le_bytes());
        reply.extend_from_slice(&1_700_000_000u32.to_le_bytes());
        reply.push(0x12);
        write_cstring(&mut reply, "long");
        reply.extend_from_slice(&9_000_000_000i64.to_le_bytes());
        let mut document = ((reply.len() + 5) as i32).to_le_bytes().to_vec();
        document.extend(reply);
        document.push(0);
        let (read, _) = decode_document(&document)?;
        assert_eq!(
            super::super::value::js_json(&Val::Obj(read), None),
            r#"{"at":{"$date":"2023-11-14T22:13:20Z"},"ms":{"$date":"2023-11-14T22:13:20.123Z"},"id":{"$oid":"abababababababababababab"},"ts":{"$timestamp":{"t":1700000000,"i":7}},"long":9000000000}"#
        );
        assert!(decode_document(&document[..document.len() - 1]).is_err());
        Ok(())
    }

    #[test]
    fn decimals_read_as_the_specification_writes_them() {
        let decimal = |high: u64, low: u64| {
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&low.to_le_bytes());
            bytes[8..].copy_from_slice(&high.to_le_bytes());
            decimal128_text(&bytes)
        };
        assert_eq!(decimal(0x3040_0000_0000_0000, 1), "1");
        assert_eq!(decimal(0x303c_0000_0000_0000, 1234), "12.34");
        assert_eq!(decimal(0xb040_0000_0000_0000, 0), "-0");
        assert_eq!(decimal(0x7800_0000_0000_0000, 0), "Infinity");
        assert_eq!(decimal(0x7c00_0000_0000_0000, 0), "NaN");
        assert_eq!(decimal(0x3042_0000_0000_0000, 1), "1E+1");
    }
}
