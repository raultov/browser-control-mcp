//! The text of a response body in the charset its server gave it (#435).
//!
//! Firefox 162 answers a body as UTF-8 when it is, and else with a character
//! for each byte, whatever the charset: every other one (Shift_JIS,
//! windows-1251, UTF-16) read as mojibake. Of a type that is not text it
//! answers the base64 of that text: of other bytes when the text has a
//! character past ASCII, or the text itself, called base64, when one does not
//! fit in a byte. Chrome 158 reads a body in its charset, and as windows-1252
//! when nothing gives one, though the page reads it as UTF-8 (a `text/plain`
//! asked with `fetch`).

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

/// How much of a document is looked through for the charset it gives itself.
const PRESCAN: usize = 4096;

/// The text of a body Firefox answered as `read`, whose response has this
/// `content_type`; `size` is the body's, in bytes, when it is known.
pub(crate) fn firefox_text(read: String, content_type: &str, size: Option<u64>) -> String {
    let Some(bytes) = a_byte_each(&read, size) else {
        return read;
    };
    match declared(&bytes, content_type) {
        Some(charset) if charset == UTF_8 => read,
        charset => {
            let charset = charset.unwrap_or(WINDOWS_1252);
            charset.decode(&bytes).0.into_owned()
        }
    }
}

/// The base64 of a body's bytes, of which Firefox answered `read`. One whose
/// `size` is not known is taken for text when it has no control character: its
/// bytes are its UTF-8 then.
pub(crate) fn firefox_base64(read: String, size: Option<u64>) -> String {
    if !read.is_ascii() {
        return BASE64.encode(read);
    }
    let Ok(bytes) = BASE64.decode(&read) else {
        return read;
    };
    let text: String = bytes.iter().copied().map(char::from).collect();
    let control = |c: char| c.is_control() && !c.is_ascii_whitespace();
    let is_text = size.is_none() && !text.contains(control);
    match a_byte_each(&text, size) {
        Some(_) if !is_text => read,
        _ => BASE64.encode(text),
    }
}

/// The text of a body of `size` bytes Chrome answered as `read`: read again
/// as UTF-8 when nothing gives its charset.
pub(crate) fn chrome_text(read: String, content_type: &str, size: u64) -> String {
    let (bytes, _, lossy) = WINDOWS_1252.encode(&read);
    let a_byte_each = !lossy && !read.is_ascii() && bytes.len() as u64 == size;
    if !a_byte_each || declared(&bytes, content_type).is_some() {
        return read;
    }
    String::from_utf8(bytes.into_owned()).unwrap_or(read)
}

/// The bytes of a body `read` with a character for each of them. `None` when
/// it was read as UTF-8: one of its characters is no byte, or the body has the
/// `size` of its UTF-8.
fn a_byte_each(read: &str, size: Option<u64>) -> Option<Vec<u8>> {
    let bytes = read
        .chars()
        .map(u8::try_from)
        .collect::<Result<Vec<_>, _>>();
    let bytes = bytes.ok()?;
    let utf_8 = bytes.len() != read.len() && size == Some(read.len() as u64);
    (!utf_8).then_some(bytes)
}

/// The charset of a body: of its byte order mark, of its `content_type`, or
/// the one a document gives itself (`<?xml encoding>`, `<meta charset>`).
fn declared(body: &[u8], content_type: &str) -> Option<&'static Encoding> {
    let mark = Encoding::for_bom(body).map(|(charset, _)| charset);
    let header = || named("charset", content_type);
    mark.or_else(header).or_else(|| {
        let content_type = content_type.to_ascii_lowercase();
        let marked_up = ["html", "xml"]
            .iter()
            .any(|kind| content_type.contains(kind));
        marked_up.then(|| in_markup(body)).flatten()
    })
}

/// The charset a document gives itself. It is read a byte at a time to find
/// it, so one that says UTF-16 is not: browsers take it for UTF-8.
fn in_markup(document: &[u8]) -> Option<&'static Encoding> {
    let head = document.iter().take(PRESCAN).copied();
    let head: String = head.map(char::from).collect();
    let head = head.to_ascii_lowercase();
    let xml = head.strip_prefix("<?xml").and_then(|rest| {
        let declaration = rest.split("?>").next()?;
        named("encoding", declaration)
    });
    let mut metas = head.split("<meta").skip(1);
    let found = xml.or_else(|| metas.find_map(|rest| named("charset", rest.split('>').next()?)));
    found.map(Encoding::output_encoding)
}

/// The charset `text` gives as `key`: `charset=utf-8`, `encoding="utf-8"`.
fn named(key: &str, text: &str) -> Option<&'static Encoding> {
    let text = text.to_ascii_lowercase();
    let (_, rest) = text.split_once(key)?;
    let value = rest.trim_start().strip_prefix('=')?;
    let quotes = |c: char| c.is_ascii_whitespace() || matches!(c, '"' | '\'');
    let value = value.trim_start_matches(quotes);
    let end = |c: char| quotes(c) || matches!(c, ';' | '/' | ',');
    let label = value.split(end).next()?;
    Encoding::for_label_no_replacement(label.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` in the charset called `label`.
    fn encoded(label: &str, text: &str) -> Vec<u8> {
        let charset = Encoding::for_label(label.as_bytes()).unwrap();
        let (bytes, _, lossy) = charset.encode(text);
        assert!(!lossy, "{label}");
        bytes.into_owned()
    }

    /// `text` in UTF-16, which `encoding_rs` only reads.
    fn utf_16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    /// What Firefox answers for a body: its text when it is UTF-8, else a
    /// character for each byte.
    fn read_by_firefox(body: &[u8]) -> String {
        let each = || body.iter().copied().map(char::from).collect();
        std::str::from_utf8(body).map_or_else(|_| each(), str::to_string)
    }

    /// Asserts that the text of `body` is given as `text`, its size known or
    /// not (it came compressed).
    #[track_caller]
    fn assert_text(content_type: &str, body: &[u8], text: &str) {
        for size in [Some(body.len() as u64), None] {
            let given = firefox_text(read_by_firefox(body), content_type, size);
            assert_eq!(given, text, "{content_type}, {size:?}");
        }
    }

    /// #435 (Firefox): a body is read in the charset its header gives.
    #[test]
    fn a_body_is_read_in_the_charset_of_its_header() {
        let japanese = "\u{65e5}\u{672c}\u{8a9e}";
        let cyrillic = "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}";
        // Given a header that gives a charset, however it writes it
        for (content_type, label, text) in [
            ("text/plain; charset=Shift_JIS", "shift_jis", japanese),
            ("text/plain; charset=\"EUC-JP\"", "euc-jp", japanese),
            ("text/plain;charset=iso-2022-jp", "iso-2022-jp", japanese),
            ("text/css; Charset=koi8-r; v=1", "koi8-r", cyrillic),
        ] {
            // When the text of a body in it is asked for, Then it is the
            // server's
            assert_text(content_type, &encoded(label, text), text);
        }
        // And as browsers read them: Latin-1 as windows-1252, UTF-16
        let latin_1 = [0xe9, 0x20, 0x80];
        assert_text(
            "text/plain; charset=iso-8859-1",
            &latin_1,
            "\u{e9} \u{20ac}",
        );
        assert_text("text/plain; charset=utf-16le", &utf_16(japanese), japanese);
        // And one that is not what its header says stays as it was read
        assert_text(
            "text/plain; charset=utf-8",
            &[0xe9, 0x20, 0xf1],
            "\u{e9} \u{f1}",
        );
        let utf_8 = firefox_text("\u{e9}".into(), "text/plain; charset=koi8-r", Some(2));
        assert_eq!(utf_8, "\u{e9}");
    }

    /// #435 (Firefox): a body whose header gives no charset is read in that of
    /// its byte order mark or of the document itself, else as UTF-8 when it
    /// is, else as windows-1252.
    #[test]
    fn a_body_is_read_in_the_charset_it_gives_itself() {
        let cyrillic = "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}";
        let old = "<META http-equiv=Content-Type content=\"text/html; charset=windows-1251\">";
        // Given a document that gives its charset
        for (content_type, head) in [
            ("text/html", "<!doctype html><meta charset=windows-1251>"),
            ("text/html", old),
            (
                "text/xml",
                "<?xml version=\"1.0\" encoding='windows-1251'?>",
            ),
            (
                "application/rss+xml",
                "<?xml version='1.0' encoding=\"windows-1251\"?>",
            ),
        ] {
            // When its text is asked for, Then it is the server's
            let document = format!("{head}<p>{cyrillic}</p>");
            assert_text(content_type, &encoded("windows-1251", &document), &document);
        }
        // And one with a mark, and those that nothing gives
        let marked = [vec![0xff, 0xfe], utf_16(cyrillic)].concat();
        assert_text("text/plain", &marked, cyrillic);
        assert_text("text/plain", cyrillic.as_bytes(), cyrillic);
        assert_text("text/plain", "\u{e9} \u{f1}".as_bytes(), "\u{e9} \u{f1}");
        assert_text("text/plain", &[0x93, 0x78, 0x94], "\u{201c}x\u{201d}");
        assert_text("text/plain; charset=nonsense", &[0xe9], "\u{e9}");
    }

    /// #435 (Firefox): the base64 of a body whose type is not text is that of
    /// its bytes, though it is UTF-8: Firefox gives that of its characters, or
    /// its text when one does not fit in a byte.
    #[test]
    fn a_bodys_base64_is_of_its_bytes() {
        let bodies: [(&[u8], bool); 6] = [
            ("a: \u{e9}".as_bytes(), true),
            ("\u{e9} \u{65e5}".as_bytes(), true),
            (b"plain", true),
            (b"", true),
            (&[0, 1, 255, 254], true),
            // Text in another charset: told from UTF-8 by its size only.
            (&[0xc3, 0xa9, 0xff], false),
        ];
        for (body, told_anyway) in bodies {
            // Given what Firefox answers for the body, its size known or not
            // (it came compressed)
            let text = read_by_firefox(body);
            let each = text
                .chars()
                .map(u8::try_from)
                .collect::<Result<Vec<_>, _>>();
            let read = each.map_or(text, |bytes| BASE64.encode(bytes));
            let sizes = [Some(body.len() as u64), None];
            for size in sizes.into_iter().take(1 + usize::from(told_anyway)) {
                // When its base64 is asked for, Then it is the body's
                let given = firefox_base64(read.clone(), size);
                assert_eq!(BASE64.decode(given).unwrap(), body, "{size:?}");
            }
        }
    }

    /// #435 (Chrome): a UTF-8 body whose charset nothing gives reads as UTF-8,
    /// not as windows-1252, also one that went through both (`\u{c3}\u{a9}`);
    /// one Chrome read in its charset is left as it is.
    #[test]
    fn a_body_without_a_charset_is_utf_8_when_it_is() {
        let windows_1252 = |body: &str| WINDOWS_1252.decode(body.as_bytes()).0.into_owned();
        let (text, twice) = ("\u{e9} \u{65e5}\u{672c} \u{20ac}", "\u{c3}\u{a9}");
        let size = |text: &str| text.len() as u64;
        for (content_type, read, size, wanted) in [
            // Given a body Chrome took for windows-1252
            ("text/plain", windows_1252(text), size(text), text),
            ("text/csv", windows_1252(twice), size(twice), twice),
            // Or read in its charset: UTF-8 (JSON is), or the one it gives
            ("application/json", twice.into(), size(twice), twice),
            ("text/plain; charset=windows-1252", twice.into(), 2, twice),
            (
                "text/html",
                "<meta charset=iso-8859-1>\u{c3}\u{a9}".into(),
                27,
                "<meta charset=iso-8859-1>\u{c3}\u{a9}",
            ),
            // Or one that is no UTF-8, or whose size Chrome did not tell
            ("text/plain", "\u{e9} \u{f1}".into(), 3, "\u{e9} \u{f1}"),
            ("text/plain", windows_1252(text), 0, &windows_1252(text)),
        ] {
            // When its text is asked for, Then it is the server's
            assert_eq!(
                chrome_text(read, content_type, size),
                wanted,
                "{content_type}"
            );
        }
    }
}
