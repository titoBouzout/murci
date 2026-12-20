//! The encodings a file can be read and written in besides UTF-8, which needs
//! none of this: a document with no encoding is UTF-8.

use encoding_rs::Encoding;

pub type Enc = &'static Encoding;

/// What the picker offers, in the order it lists them: the Unicode forms, then
/// the single-byte families, then the East Asian ones.
pub const OFFERED: &[Enc] = &[
    encoding_rs::UTF_8,
    encoding_rs::UTF_16LE,
    encoding_rs::UTF_16BE,
    encoding_rs::WINDOWS_1252,
    encoding_rs::ISO_8859_15,
    encoding_rs::WINDOWS_1250,
    encoding_rs::ISO_8859_2,
    encoding_rs::WINDOWS_1251,
    encoding_rs::KOI8_R,
    encoding_rs::KOI8_U,
    encoding_rs::IBM866,
    encoding_rs::WINDOWS_1253,
    encoding_rs::WINDOWS_1254,
    encoding_rs::WINDOWS_1255,
    encoding_rs::WINDOWS_1256,
    encoding_rs::WINDOWS_1257,
    encoding_rs::WINDOWS_1258,
    encoding_rs::WINDOWS_874,
    encoding_rs::MACINTOSH,
    encoding_rs::SHIFT_JIS,
    encoding_rs::EUC_JP,
    encoding_rs::ISO_2022_JP,
    encoding_rs::GBK,
    encoding_rs::GB18030,
    encoding_rs::BIG5,
    encoding_rs::EUC_KR,
];

/// The encoding a name or label means, as the WHATWG spells them.
pub fn named(name: &str) -> Option<Enc> {
    Encoding::for_label(name.trim().as_bytes())
}

/// What a document stores: nothing for UTF-8, which is every file by default.
pub fn stored(enc: Enc) -> Option<Enc> {
    (enc != encoding_rs::UTF_8).then_some(enc)
}

/// Bytes read as `enc`. A byte order mark of that encoding is not text.
pub fn decode(bytes: &[u8], enc: Enc) -> String {
    enc.decode_with_bom_removal(bytes).0.into_owned()
}

fn utf16(text: &str, little: bool) -> Vec<u8> {
    // With a byte order mark, which is how UTF-16 says which of the two it is.
    let mark: [u8; 2] = if little { [0xFF, 0xFE] } else { [0xFE, 0xFF] };
    let mut out = mark.to_vec();
    for unit in text.encode_utf16() {
        out.extend(if little { unit.to_le_bytes() } else { unit.to_be_bytes() });
    }
    out
}

/// Text written as `enc`, or the first character it has no way to write.
pub fn encode(text: &str, enc: Enc) -> Result<Vec<u8>, char> {
    if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
        return Ok(utf16(text, enc == encoding_rs::UTF_16LE));
    }
    let (bytes, _, unmappable) = enc.encode(text);
    if !unmappable {
        return Ok(bytes.into_owned());
    }
    let mut buf = [0u8; 4];
    let missing = text.chars().find(|c| enc.encode(c.encode_utf8(&mut buf)).2);
    Err(missing.unwrap_or(char::REPLACEMENT_CHARACTER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_file_comes_back_as_it_went() {
        let bytes = [b'c', b'a', b'f', 0xE9, b'\n'];
        let text = decode(&bytes, encoding_rs::WINDOWS_1252);
        assert_eq!(text, "café\n");
        assert_eq!(encode(&text, encoding_rs::WINDOWS_1252), Ok(bytes.to_vec()));
    }

    #[test]
    fn a_character_the_encoding_lacks_is_named_not_written() {
        assert_eq!(encode("a€b→", encoding_rs::ISO_8859_15).unwrap_err(), '→');
    }

    #[test]
    fn utf16_round_trips_with_its_mark() {
        for enc in [encoding_rs::UTF_16LE, encoding_rs::UTF_16BE] {
            let bytes = encode("é\n", enc).unwrap();
            assert_eq!(bytes.len(), 6);
            assert_eq!(decode(&bytes, enc), "é\n");
        }
    }

    #[test]
    fn every_offered_encoding_is_found_by_its_name() {
        for enc in OFFERED {
            assert_eq!(named(enc.name()), Some(*enc));
        }
        assert_eq!(stored(encoding_rs::UTF_8), None);
    }
}
