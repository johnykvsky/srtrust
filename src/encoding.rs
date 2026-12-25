//! Character encoding detection and conversion.

use encoding_rs::{ISO_8859_2, WINDOWS_1250, WINDOWS_1252};

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const POLISH: &str = "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Cp1250,
    Iso8859_2,
    Cp1252,
    Latin1,
}

impl Encoding {
    /// Single-byte encodings, which can only be guessed. Order breaks ties.
    pub const LEGACY: [Self; 4] = [Self::Cp1250, Self::Iso8859_2, Self::Cp1252, Self::Latin1];

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 with BOM",
            Self::Utf16Le | Self::Utf16Be => "UTF-16",
            Self::Cp1250 => "CP1250 (Windows-1250)",
            Self::Iso8859_2 => "ISO-8859-2 (Latin-2)",
            Self::Cp1252 => "CP1252 (Windows-1252)",
            Self::Latin1 => "ISO-8859-1 (Latin-1)",
        }
    }

    pub fn is_legacy(self) -> bool {
        Self::LEGACY.contains(&self)
    }

    /// Decode bytes, or `None` if they are not valid in this encoding. A BOM is dropped.
    pub fn decode(self, raw: &[u8]) -> Option<String> {
        let utf16 = |convert: fn([u8; 2]) -> u16| {
            let body = raw.get(2..)?;
            if body.len() % 2 != 0 {
                return None;
            }
            let units: Vec<u16> = body.as_chunks().0.iter().map(|&c| convert(c)).collect();
            String::from_utf16(&units).ok()
        };
        // encoding_rs maps bytes undefined in a Windows code page to control characters.
        let windows = |encoding: &'static encoding_rs::Encoding| {
            let text = encoding.decode_without_bom_handling(raw).0;
            let undefined = text.chars().any(|c| ('\u{80}'..='\u{9f}').contains(&c));
            (!undefined).then(|| text.into_owned())
        };
        match self {
            Self::Utf8 => String::from_utf8(raw.to_vec()).ok(),
            Self::Utf8Bom => String::from_utf8(raw.strip_prefix(UTF8_BOM)?.to_vec()).ok(),
            Self::Utf16Le => utf16(u16::from_le_bytes),
            Self::Utf16Be => utf16(u16::from_be_bytes),
            Self::Cp1250 => windows(WINDOWS_1250),
            Self::Cp1252 => windows(WINDOWS_1252),
            Self::Iso8859_2 => Some(ISO_8859_2.decode_without_bom_handling(raw).0.into_owned()),
            Self::Latin1 => Some(raw.iter().map(|&b| b as char).collect()),
        }
    }

    /// Encode text that was decoded from this same encoding.
    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf8Bom => [UTF8_BOM, text.as_bytes()].concat(),
            Self::Utf16Le => [0xfeff]
                .into_iter()
                .chain(text.encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect(),
            Self::Utf16Be => [0xfeff]
                .into_iter()
                .chain(text.encode_utf16())
                .flat_map(u16::to_be_bytes)
                .collect(),
            Self::Cp1250 => WINDOWS_1250.encode(text).0.into_owned(),
            Self::Iso8859_2 => ISO_8859_2.encode(text).0.into_owned(),
            Self::Cp1252 => WINDOWS_1252.encode(text).0.into_owned(),
            Self::Latin1 => text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect(),
        }
    }
}

/// Detect the encoding and decode. Legacy encodings are ranked by how many Polish
/// letters they produce.
pub fn detect(raw: &[u8]) -> Result<(Encoding, String), String> {
    for (bom, encoding) in [(b"\xff\xfe", Encoding::Utf16Le), (b"\xfe\xff", Encoding::Utf16Be)] {
        if raw.starts_with(bom) {
            let text = encoding.decode(raw).ok_or("File is damaged: invalid UTF-16 text.")?;
            return Ok((encoding, text));
        }
    }
    if raw.contains(&0) {
        return Err("This appears to be a binary file, not .srt text.".into());
    }
    for encoding in [Encoding::Utf8Bom, Encoding::Utf8] {
        if let Some(text) = encoding.decode(raw) {
            return Ok((encoding, text));
        }
    }
    let mut best: Option<(usize, Encoding, String)> = None;
    for encoding in Encoding::LEGACY {
        if let Some(text) = encoding.decode(raw) {
            let score = text.chars().filter(|&c| POLISH.contains(c)).count();
            if best.as_ref().is_none_or(|(s, ..)| score > *s) {
                best = Some((score, encoding, text));
            }
        }
    }
    best.map(|(_, encoding, text)| (encoding, text))
        .ok_or_else(|| "Unsupported encoding.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_round_trips() {
        let text = "Zażółć gęślą jaźń ĄŚŹ\r\n";
        for encoding in [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Cp1250,
            Encoding::Iso8859_2,
        ] {
            let raw = encoding.encode(text);
            assert_eq!(detect(&raw).unwrap(), (encoding, text.to_string()));
        }
        for encoding in [Encoding::Cp1252, Encoding::Latin1] {
            assert_eq!(encoding.decode(&encoding.encode("déjà vu")).unwrap(), "déjà vu");
        }
    }

    #[test]
    fn rejects_binary_and_truncated_utf16() {
        assert!(detect(b"a\0b").is_err());
        assert!(detect(b"\xff\xfea").is_err());
    }
}
