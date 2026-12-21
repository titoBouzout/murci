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

/// Text out of bytes nobody named an encoding for, and the encoding it was
/// read in when that is not UTF-8. Always one that writes the same bytes back,
/// so opening a file and saving it untouched never changes it.
pub fn detect(bytes: Vec<u8>) -> (String, Option<Enc>) {
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return (text, None),
        Err(err) => err.into_bytes(),
    };
    let marked = Encoding::for_bom(&bytes).map(|(enc, _)| enc).filter(|enc| *enc != encoding_rs::UTF_8);
    let guessed = marked.unwrap_or_else(|| {
        let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
        // Enough to tell, and a bound on what a huge file costs.
        let looked_at = &bytes[..bytes.len().min(1 << 20)];
        detector.feed(looked_at, looked_at.len() == bytes.len());
        detector.guess(None, chardetng::Utf8Detection::Deny)
    });
    // Every byte is a character in windows-1252, so it can carry anything.
    [guessed, encoding_rs::WINDOWS_1252]
        .into_iter()
        .map(|enc| (decode(&bytes, enc), enc))
        .find(|(text, enc)| encode(text, enc).is_ok_and(|back| back == bytes))
        .map_or_else(
            || (String::from_utf8_lossy(&bytes).into_owned(), None),
            |(text, enc)| (text, Some(enc)),
        )
}

/// Whether bytes start with the mark of UTF-16, which is full of NULs and is
/// text all the same.
pub fn is_marked_utf16(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF])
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

    /// Whatever a file holds, what is read of it writes the same file back.
    #[test]
    fn what_is_detected_writes_the_same_bytes_back() {
        let every: Vec<u8> = (0..=255).collect();
        let utf16 = encode("é\n", encoding_rs::UTF_16LE).unwrap();
        let shift_jis = encode("日本語のテキスト、カタカナ。", encoding_rs::SHIFT_JIS).unwrap();
        let odd_utf16 = [&utf16[..], b"x"].concat();
        for bytes in [b"caf\xe9 na\xefve\n".to_vec(), every, utf16, shift_jis.clone(), odd_utf16] {
            let (text, enc) = detect(bytes.clone());
            assert_eq!(encode(&text, enc.expect("not UTF-8")), Ok(bytes));
        }
        assert_eq!(detect(b"caf\xe9 na\xefve\n".to_vec()).0, "café naïve\n");
        assert_eq!(detect(shift_jis).1, Some(encoding_rs::SHIFT_JIS));
        assert_eq!(detect("é".into()), ("é".into(), None));
    }

    /// Bytes of any kind, cut anywhere: what is read of them is written back
    /// as they were, unless it is said that they were not text.
    #[test]
    fn any_bytes_are_written_back_as_they_were_read() {
        let mut roll = crate::testing::dice(37);
        let texts = ["plain, \r\n", "café à la crème ", "日本語のテキスト。", "Привет, мир ", "\u{1f600}", "한국어 "];
        let encodings = [encoding_rs::UTF_8, encoding_rs::WINDOWS_1252, encoding_rs::SHIFT_JIS, encoding_rs::WINDOWS_1251,
            encoding_rs::EUC_KR, encoding_rs::UTF_16LE, encoding_rs::UTF_16BE, encoding_rs::GB18030];
        for _ in 0..1500 {
            let mut bytes = Vec::new();
            let enc = encodings[roll(encodings.len())];
            for _ in 0..roll(6) {
                match roll(8) {
                    0 => bytes.extend((0..roll(5)).map(|_| roll(256) as u8)),
                    _ => bytes.extend(encode(texts[roll(texts.len())], enc).unwrap_or_default()),
                }
            }
            bytes.truncate(bytes.len().saturating_sub(roll(3)));
            let (text, found) = detect(bytes.clone());
            match found {
                Some(enc) => assert_eq!(encode(&text, enc), Ok(bytes), "{}", enc.name()),
                None => assert_eq!(text.as_bytes(), bytes),
            }
        }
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
