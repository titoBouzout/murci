//! The encodings a file can be read and written in besides UTF-8, which needs
//! none of this: a document with no encoding is UTF-8.

use encoding_rs::Encoding;

/// How a file is written: which bytes a character is, and whether the file
/// says so at its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enc {
    kind: Kind,
    /// Whether it starts with a byte order mark. In UTF-8 the mark is in the
    /// text itself, where every other tool puts it too.
    is_marked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Web(&'static Encoding),
    Dos(&'static DosPage),
}

/// What a file about to be read was read in before.
#[derive(Clone, Copy, Debug)]
pub struct Wanted {
    pub encoding: Enc,
    /// By somebody, rather than guessed from what it held then.
    pub is_chosen: bool,
}

/// A code page of DOS, which no browser reads: ASCII, and these above it. A
/// byte that is nothing in it is a private character, so it is kept.
#[derive(Debug, PartialEq, Eq)]
struct DosPage {
    name: &'static str,
    about: &'static str,
    upper: &'static str,
}

const DOS: &[DosPage] = &[
    DosPage { name: "CP437", about: "DOS, United States", upper: "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}" },
    DosPage { name: "CP737", about: "DOS, Greek", upper: "ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩαβγδεζηθικλμνξοπρσςτυφχψ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀ωάέήϊίόύϋώΆΈΉΊΌΎΏ±≥≤ΪΫ÷≈°∙·√ⁿ²■\u{a0}" },
    DosPage { name: "CP775", about: "DOS, Baltic", upper: "ĆüéāäģåćłēŖŗīŹÄÅÉæÆōöĢ¢ŚśÖÜø£Ø×¤ĀĪóŻżź”¦©®¬½¼Ł«»░▒▓│┤ĄČĘĖ╣║╗╝ĮŠ┐└┴┬├─┼ŲŪ╚╔╩╦╠═╬Žąčęėįšųūž┘┌█▄▌▐▀ÓßŌŃõÕµńĶķĻļņĒŅ’\u{ad}±“¾¶§÷„°∙·¹³²■\u{a0}" },
    DosPage { name: "CP850", about: "DOS, Western Europe", upper: "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}" },
    DosPage { name: "CP852", about: "DOS, Central Europe", upper: "ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×čáíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐└┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀ÓßÔŃńňŠšŔÚŕŰýÝţ´\u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}" },
    DosPage { name: "CP855", about: "DOS, Cyrillic", upper: "ђЂѓЃёЁєЄѕЅіІїЇјЈљЉњЊћЋќЌўЎџЏюЮъЪаАбБцЦдДеЕфФгГ«»░▒▓│┤хХиИ╣║╗╝йЙ┐└┴┬├─┼кК╚╔╩╦╠═╬¤лЛмМнНоОп┘┌█▄Пя▀ЯрРсСтТуУжЖвВьЬ№\u{ad}ыЫзЗшШэЭщЩчЧ§■\u{a0}" },
    DosPage { name: "CP857", about: "DOS, Turkish", upper: "ÇüéâäàåçêëèïîıÄÅÉæÆôöòûùİÖÜø£ØŞşáíóúñÑĞğ¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ºªÊËÈ\u{f7d5}ÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµ\u{f7e7}×ÚÛÙìÿ¯´\u{ad}±\u{f7f2}¾¶§÷¸°¨·¹³²■\u{a0}" },
    DosPage { name: "CP858", about: "DOS, Western Europe with the euro sign", upper: "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈ€ÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}" },
    DosPage { name: "CP860", about: "DOS, Portuguese", upper: "ÇüéâãàÁçêÊèÍÔìÃÂÉÀÈôõòÚùÌÕÜ¢£Ù₧ÓáíóúñÑªº¿Ò¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}" },
    DosPage { name: "CP861", about: "DOS, Icelandic", upper: "ÇüéâäàåçêëèÐðÞÄÅÉæÆôöþûÝýÖÜø£Ø₧ƒáíóúÁÍÓÚ¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}" },
    DosPage { name: "CP862", about: "DOS, Hebrew", upper: "\u{5d0}\u{5d1}\u{5d2}\u{5d3}\u{5d4}\u{5d5}\u{5d6}\u{5d7}\u{5d8}\u{5d9}\u{5da}\u{5db}\u{5dc}\u{5dd}\u{5de}\u{5df}\u{5e0}\u{5e1}\u{5e2}\u{5e3}\u{5e4}\u{5e5}\u{5e6}\u{5e7}\u{5e8}\u{5e9}\u{5ea}¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}" },
    DosPage { name: "CP863", about: "DOS, French Canada", upper: "ÇüéâÂà¶çêëèïî‗À§ÉÈÊôËÏûù¤ÔÜ¢£ÙÛƒ¦´óú¨¸³¯Î⌐¬½¼¾«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}" },
    DosPage { name: "CP865", about: "DOS, Nordic", upper: "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø₧ƒáíóúñÑªº¿⌐¬½¼¡«¤░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}" },
    DosPage { name: "CP869", about: "DOS, Greek, the later one", upper: "\u{f780}\u{f781}\u{f782}\u{f783}\u{f784}\u{f785}Ά\u{f787}·¬¦‘’Έ―ΉΊΪΌ\u{f793}\u{f794}ΎΫ©Ώ²³ά£έήίϊΐόύΑΒΓΔΕΖΗ½ΘΙ«»░▒▓│┤ΚΛΜΝ╣║╗╝ΞΟ┐└┴┬├─┼ΠΡ╚╔╩╦╠═╬ΣΤΥΦΧΨΩαβγ┘┌█▄δε▀ζηθικλμνξοπρσςτ΄\u{ad}±υφχ§ψ΅°¨ωϋΰώ■\u{a0}" },
];

const fn web(encoding: &'static Encoding) -> Enc {
    Enc { kind: Kind::Web(encoding), is_marked: false }
}

const fn marked(encoding: &'static Encoding) -> Enc {
    Enc { kind: Kind::Web(encoding), is_marked: true }
}

impl From<&'static Encoding> for Enc {
    /// UTF-16 with its mark, which is how it says which of the two it is.
    fn from(encoding: &'static Encoding) -> Enc {
        Enc { kind: Kind::Web(encoding), is_marked: encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE }
    }
}

/// What the picker offers besides the DOS pages, in the order it lists them:
/// the Unicode forms, then the single-byte families, then the East Asian ones.
const OFFERED: &[Enc] = &[
    Enc::UTF_8,
    Enc::UTF_8_MARKED,
    marked(encoding_rs::UTF_16LE),
    web(encoding_rs::UTF_16LE),
    marked(encoding_rs::UTF_16BE),
    web(encoding_rs::UTF_16BE),
    web(encoding_rs::WINDOWS_1252),
    web(encoding_rs::ISO_8859_15),
    web(encoding_rs::WINDOWS_1250),
    web(encoding_rs::ISO_8859_2),
    web(encoding_rs::ISO_8859_16),
    web(encoding_rs::ISO_8859_3),
    web(encoding_rs::ISO_8859_4),
    web(encoding_rs::ISO_8859_10),
    web(encoding_rs::ISO_8859_13),
    web(encoding_rs::ISO_8859_14),
    web(encoding_rs::WINDOWS_1251),
    web(encoding_rs::ISO_8859_5),
    web(encoding_rs::KOI8_R),
    web(encoding_rs::KOI8_U),
    web(encoding_rs::IBM866),
    web(encoding_rs::X_MAC_CYRILLIC),
    web(encoding_rs::WINDOWS_1253),
    web(encoding_rs::ISO_8859_7),
    web(encoding_rs::WINDOWS_1254),
    web(encoding_rs::WINDOWS_1255),
    web(encoding_rs::ISO_8859_8),
    web(encoding_rs::WINDOWS_1256),
    web(encoding_rs::ISO_8859_6),
    web(encoding_rs::WINDOWS_1257),
    web(encoding_rs::WINDOWS_1258),
    web(encoding_rs::WINDOWS_874),
    web(encoding_rs::MACINTOSH),
    web(encoding_rs::SHIFT_JIS),
    web(encoding_rs::EUC_JP),
    web(encoding_rs::ISO_2022_JP),
    web(encoding_rs::GBK),
    web(encoding_rs::GB18030),
    web(encoding_rs::BIG5),
    web(encoding_rs::EUC_KR),
];

/// What the picker offers. To read, the file itself says whether it is marked.
pub fn offered(to_read: bool) -> impl Iterator<Item = Enc> {
    let dos = DOS.iter().map(|page| Enc { kind: Kind::Dos(page), is_marked: false });
    OFFERED.iter().copied().filter(move |enc| !to_read || enc.has_usual_mark()).chain(dos)
}

impl Enc {
    pub const UTF_8: Enc = web(encoding_rs::UTF_8);
    pub const UTF_8_MARKED: Enc = marked(encoding_rs::UTF_8);

    pub fn name(self) -> &'static str {
        match self.kind {
            Kind::Dos(page) => page.name,
            Kind::Web(encoding) => match self.has_usual_mark() {
                true => encoding.name(),
                false if encoding == encoding_rs::UTF_8 => "UTF-8 with BOM",
                false if encoding == encoding_rs::UTF_16LE => "UTF-16LE without BOM",
                false => "UTF-16BE without BOM",
            },
        }
    }

    /// Whose it was, where its name does not say.
    pub fn about(self) -> Option<&'static str> {
        match self.kind {
            Kind::Dos(page) => Some(page.about),
            Kind::Web(_) => None,
        }
    }

    fn has_usual_mark(self) -> bool {
        match self.kind {
            Kind::Dos(_) => true,
            Kind::Web(encoding) => self == Enc::from(encoding),
        }
    }

    pub fn is_utf16(self) -> bool {
        [encoding_rs::UTF_16LE, encoding_rs::UTF_16BE].iter().any(|wide| self.kind == Kind::Web(wide))
    }

    /// The same, marked as these bytes are.
    pub fn as_in(self, bytes: &[u8]) -> Enc {
        match self.is_utf16() {
            true => Enc { is_marked: is_marked_utf16(bytes), ..self },
            false => self,
        }
    }
}

/// The encoding a name or label means: the picker's own names, those the
/// WHATWG has, and what the DOS pages go by.
pub fn named(name: &str) -> Option<Enc> {
    let name = name.trim();
    let is_name = |enc: &Enc| enc.name().eq_ignore_ascii_case(name);
    let page = || {
        let lower = name.to_ascii_lowercase();
        let number = ["cp", "ibm", "dos", ""].iter().find_map(|prefix| lower.strip_prefix(prefix))?;
        let number = number.trim_start_matches(['-', ' ']);
        DOS.iter().find(|page| page.name.strip_prefix("CP") == Some(number)).map(|page| Enc { kind: Kind::Dos(page), is_marked: false })
    };
    offered(false)
        .find(|enc| is_name(enc))
        .or_else(|| name.eq_ignore_ascii_case("utf-8-bom").then_some(Enc::UTF_8_MARKED))
        .or_else(|| Encoding::for_label(name.as_bytes()).map(Enc::from))
        .or_else(page)
}

/// What a document stores: nothing for UTF-8, which is every file by default.
pub fn stored(enc: Enc) -> Option<Enc> {
    (enc.kind != Kind::Web(encoding_rs::UTF_8)).then_some(enc)
}

/// Bytes read as `enc`. A byte order mark of that encoding is not text.
pub fn decode(bytes: &[u8], enc: Enc) -> String {
    match enc.kind {
        Kind::Web(encoding) => encoding.decode_with_bom_removal(bytes).0.into_owned(),
        Kind::Dos(page) => {
            let upper: Vec<char> = page.upper.chars().collect();
            bytes.iter().map(|&byte| if byte.is_ascii() { char::from(byte) } else { upper[usize::from(byte - 0x80)] }).collect()
        }
    }
}

/// Text out of bytes nobody named an encoding for, and the encoding it was
/// read in when that is not UTF-8. Always one that writes the same bytes back,
/// so opening a file and saving it untouched never changes it.
pub fn detect(bytes: Vec<u8>) -> (String, Option<Enc>) {
    // Before UTF-8, which a NUL between every two letters is as well.
    let wide = utf16_of(&bytes);
    let bytes = match String::from_utf8(bytes) {
        Ok(text) if wide.is_none_or(|wide| encode(&decode(text.as_bytes(), wide), wide).as_deref() != Ok(text.as_bytes())) => return (text, None),
        Ok(text) => text.into_bytes(),
        Err(err) => err.into_bytes(),
    };
    let guessed = wide.unwrap_or_else(|| {
        let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
        // Enough to tell, and a bound on what a huge file costs.
        let looked_at = &bytes[..bytes.len().min(1 << 20)];
        detector.feed(looked_at, looked_at.len() == bytes.len());
        web(detector.guess(None, chardetng::Utf8Detection::Deny))
    });
    // Every byte is a character in windows-1252, so it can carry anything.
    [guessed, web(encoding_rs::WINDOWS_1252)]
        .into_iter()
        .map(|enc| (decode(&bytes, enc), enc))
        .find(|(text, enc)| encode(text, *enc).is_ok_and(|back| back == bytes))
        .map_or_else(
            || (String::from_utf8_lossy(&bytes).into_owned(), None),
            |(text, enc)| (text, Some(enc)),
        )
}

/// The UTF-16 these bytes are, which is full of NULs and is text all the same:
/// by its mark, or, with none, by being mostly Latin letters and nothing odd.
pub fn utf16_of(bytes: &[u8]) -> Option<Enc> {
    /// Enough to tell, as a file is told from a binary by.
    const LOOKED_AT: usize = 8192;
    if is_marked_utf16(bytes) {
        return Some(marked(if bytes[0] == 0xFF { encoding_rs::UTF_16LE } else { encoding_rs::UTF_16BE }));
    }
    let head = &bytes[..bytes.len().min(LOOKED_AT)];
    let nuls = |odd: usize| head.iter().skip(odd).step_by(2).filter(|byte| **byte == 0).count();
    let (even, odd) = (nuls(0), nuls(1));
    // Text with a NUL here and there may have them all on one side. What is UTF-8
    // too is Latin letters, with one beside nearly each.
    let is_utf8 = std::str::from_utf8(head).map_or_else(|err| err.error_len().is_none(), |_| true);
    let least = if is_utf8 { (head.len() * 3).div_ceil(8) } else { head.len() / 8 };
    if head.len() < 2 || even == odd || even.max(odd) < least.max(1) {
        return None;
    }
    let encoding = if odd > even { encoding_rs::UTF_16LE } else { encoding_rs::UTF_16BE };
    let (pairs, _) = head.as_chunks::<2>();
    let mut units: Vec<u16> = pairs.iter().map(|pair| if odd > even { u16::from_le_bytes(*pair) } else { u16::from_be_bytes(*pair) }).collect();
    // Cut between the two halves of a character is no fault of the file's.
    units.pop_if(|last| bytes.len() > head.len() && (0xD800..0xDC00).contains(last));
    let is_text = char::decode_utf16(units).all(|c| c.is_ok_and(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r' | '\u{c}' | '\u{1b}')));
    is_text.then_some(web(encoding))
}

fn is_marked_utf16(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF])
}

fn utf16(text: &str, little: bool, is_marked: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity((text.len() + 1) * 2);
    let mark = is_marked.then_some(0xFEFF);
    for unit in mark.into_iter().chain(text.encode_utf16()) {
        out.extend(if little { unit.to_le_bytes() } else { unit.to_be_bytes() });
    }
    out
}

/// Text written as `enc`, or the first character it has no way to write.
pub fn encode(text: &str, enc: Enc) -> Result<Vec<u8>, char> {
    let enc = match enc.kind {
        Kind::Web(encoding) if enc.is_utf16() => return Ok(utf16(text, encoding == encoding_rs::UTF_16LE, enc.is_marked)),
        Kind::Web(encoding) => encoding,
        Kind::Dos(page) => {
            let bytes: std::collections::HashMap<char, u8> = page.upper.chars().zip(0x80..=0xFF).collect();
            return text.chars().map(|c| if c.is_ascii() { Ok(c as u8) } else { bytes.get(&c).copied().ok_or(c) }).collect();
        }
    };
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
    use encoding_rs::{EUC_KR, ISO_8859_15, SHIFT_JIS, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1251, WINDOWS_1252};

    #[test]
    fn a_legacy_file_comes_back_as_it_went() {
        let bytes = [b'c', b'a', b'f', 0xE9, b'\n'];
        let text = decode(&bytes, WINDOWS_1252.into());
        assert_eq!(text, "café\n");
        assert_eq!(encode(&text, WINDOWS_1252.into()), Ok(bytes.to_vec()));
    }

    /// Whatever a file holds, what is read of it writes the same file back.
    #[test]
    fn what_is_detected_writes_the_same_bytes_back() {
        let every: Vec<u8> = (0..=255).collect();
        let utf16 = encode("é\n", UTF_16LE.into()).unwrap();
        let shift_jis = encode("日本語のテキスト、カタカナ。", SHIFT_JIS.into()).unwrap();
        let odd_utf16 = [&utf16[..], b"x"].concat();
        for bytes in [b"caf\xe9 na\xefve\n".to_vec(), every, utf16, shift_jis.clone(), odd_utf16] {
            let (text, enc) = detect(bytes.clone());
            assert_eq!(encode(&text, enc.expect("not UTF-8")), Ok(bytes));
        }
        assert_eq!(detect(b"caf\xe9 na\xefve\n".to_vec()).0, "café naïve\n");
        assert_eq!(detect(shift_jis).1, Some(SHIFT_JIS.into()));
        assert_eq!(detect("é".into()), ("é".into(), None));
    }

    /// Bytes of any kind, cut anywhere: what is read of them is written back
    /// as they were, unless it is said that they were not text.
    #[test]
    fn any_bytes_are_written_back_as_they_were_read() {
        let mut roll = crate::testing::dice(37);
        let texts = ["plain, \r\n", "café à la crème ", "日本語のテキスト。", "Привет, мир ", "\u{1f600}", "한국어 "];
        let encodings: [Enc; 8] = [UTF_8.into(), WINDOWS_1252.into(), SHIFT_JIS.into(), WINDOWS_1251.into(),
            EUC_KR.into(), UTF_16LE.into(), UTF_16BE.into(), encoding_rs::GB18030.into()];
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
        assert_eq!(encode("a€b→", ISO_8859_15.into()).unwrap_err(), '→');
    }

    #[test]
    fn utf16_round_trips_with_its_mark() {
        for enc in [UTF_16LE.into(), UTF_16BE.into()] {
            let bytes = encode("é\n", enc).unwrap();
            assert_eq!(bytes.len(), 6);
            assert_eq!(decode(&bytes, enc), "é\n");
        }
    }

    #[test]
    fn every_offered_encoding_is_found_by_its_name() {
        for enc in offered(false) {
            assert_eq!(named(enc.name()), Some(enc));
        }
        assert_eq!(stored(UTF_8.into()), None);
    }

    /// Every byte of a page is a character of its own, and comes back.
    #[test]
    fn a_dos_page_carries_every_byte() {
        let every: Vec<u8> = (0..=255).collect();
        for page in DOS {
            let enc = named(page.name).unwrap();
            let text = decode(&every, enc);
            assert_eq!(text.chars().collect::<std::collections::HashSet<_>>().len(), 256, "{}", page.name);
            assert_eq!(encode(&text, enc), Ok(every.clone()), "{}", page.name);
        }
        for label in ["cp437", "IBM437", "437", "dos-437", " DOS 437 "] {
            assert_eq!(decode(b"\xc9\xcd\xbb \x82", named(label).unwrap()), "\u{2554}\u{2550}\u{2557} é");
        }
        assert_eq!(decode(b"\xd5", named("CP858").unwrap()), "€");
        assert_eq!(encode("a€", named("CP850").unwrap()), Err('€'));
        assert_eq!(named("cp1234"), None);
        assert_eq!(named(""), None);
    }

    /// UTF-16 without its mark is text and stays without it; a binary with as
    /// many NULs is not.
    #[test]
    fn utf16_with_no_mark_is_told_from_a_binary() {
        for encoding in [UTF_16LE, UTF_16BE] {
            for text in ["plain\r\nlines\n", "café naïve \u{1f600} and more of it\n", "x"] {
                let bytes = encode(text, web(encoding)).unwrap();
                assert_eq!(utf16_of(&bytes), Some(web(encoding)));
                assert_eq!(decode(&bytes, web(encoding)), text);
                assert_eq!(marked(encoding).as_in(&bytes), web(encoding));
                assert_eq!(web(encoding).as_in(&encode(text, marked(encoding)).unwrap()), marked(encoding));
            }
            // A pair of halves cut in two by how much is looked at.
            let long = format!("a{}", "ab\u{1f600}".repeat(4000));
            assert_eq!(utf16_of(&encode(&long, web(encoding)).unwrap()), Some(web(encoding)));
        }
        let numbers: Vec<u8> = (0..500u16).flat_map(|n| (n % 90).to_le_bytes()).collect();
        for binary in [&numbers[..], b"", b"\0", b"\0\0\0\0", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0", b"a\0\0b", b"a\0b\n", b"abc\0def\0ghi\0"] {
            assert_eq!(utf16_of(binary), None, "{binary:?}");
        }
    }
}
