//! Text loading with encoding detection (BOM, UTF-8, UTF-16, Shift_JIS).

use std::io::Read;
use std::path::Path;

pub const TEXT_LIMIT: u64 = 256 * 1024;

pub fn load_text(path: &Path) -> std::io::Result<Option<(String, bool, &'static str)>> {
    let f = std::fs::File::open(crate::fsutil::exact(path))?;
    let len = f.metadata()?.len();
    let mut buf = Vec::new();
    f.take(TEXT_LIMIT).read_to_end(&mut buf)?;
    let truncated = len > buf.len() as u64;
    Ok(decode(&buf).map(|(t, enc)| (t.replace('\r', ""), truncated, enc)))
}

/// Decodes text, detecting BOMs, UTF-8 and falling back to Shift_JIS.
/// Returns `None` for data that looks binary.
fn decode(buf: &[u8]) -> Option<(String, &'static str)> {
    if let Some(rest) = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Some((String::from_utf8_lossy(rest).into_owned(), "UTF-8 BOM"));
    }
    if buf.starts_with(&[0xFF, 0xFE]) {
        let (s, _, _) = encoding_rs::UTF_16LE.decode(buf);
        return Some((s.into_owned(), "UTF-16LE"));
    }
    if buf.starts_with(&[0xFE, 0xFF]) {
        let (s, _, _) = encoding_rs::UTF_16BE.decode(buf);
        return Some((s.into_owned(), "UTF-16BE"));
    }
    if buf.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    match std::str::from_utf8(buf) {
        Ok(s) => Some((s.to_string(), "UTF-8")),
        Err(err) if err.error_len().is_none() => Some((
            String::from_utf8_lossy(&buf[..err.valid_up_to()]).into_owned(),
            "UTF-8",
        )),
        Err(_) => {
            let (s, _, _) = encoding_rs::SHIFT_JIS.decode(buf);
            Some((s.into_owned(), "Shift_JIS"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn detects_encodings() {
        assert_eq!(decode("日本語".as_bytes()).unwrap(), ("日本語".to_string(), "UTF-8"));
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("日本語テキスト");
        assert_eq!(
            decode(&sjis).unwrap(),
            ("日本語テキスト".to_string(), "Shift_JIS")
        );
        assert!(decode(&[0x4d, 0x5a, 0x00, 0x01]).is_none());
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("あ".encode_utf16().flat_map(|c| c.to_le_bytes()));
        assert_eq!(decode(&utf16).unwrap().0, "あ");
    }
}
