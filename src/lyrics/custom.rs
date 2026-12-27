//! TTML files the listener brings: kept for a song, or read for one playback.

use super::*;
use std::{fs, path::Path, path::PathBuf};

const MAX_FILE: u64 = 2 * 1024 * 1024;

fn file_of(folder: &Path, id: &str) -> Option<PathBuf> {
    // Catalog and library ids; anything else must not become part of a path.
    let plain = !id.is_empty() && id.len() <= 64
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.')
        && !id.starts_with('.');
    plain.then(|| folder.join(format!("{id}.ttml")))
}

fn folder() -> PathBuf {
    crate::model::app_data().join("ttml")
}

fn parse_text(text: &str) -> Option<Lyrics> {
    let mut lyrics = ttml::parse(Some(text), None)?;
    lyrics.credits.provider = Provider::File;
    Some(lyrics)
}

/// The lyrics in a TTML file, with its text for keeping. `None` when it holds none.
pub fn open(path: &Path) -> Option<(String, Lyrics)> {
    if fs::metadata(path).ok()?.len() > MAX_FILE {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned();
    let lyrics = parse_text(&text)?;
    Some((text, lyrics))
}

/// The file kept for the song, if any.
pub fn kept(id: &str) -> Option<Lyrics> {
    open(&file_of(&folder(), id)?).map(|(_, lyrics)| lyrics)
}

pub fn is_kept(id: &str) -> bool {
    file_of(&folder(), id).is_some_and(|path| path.is_file())
}

pub fn keep(id: &str, text: &str) -> std::io::Result<()> {
    keep_in(&folder(), id, text)
}

fn keep_in(folder: &Path, id: &str, text: &str) -> std::io::Result<()> {
    let path = file_of(folder, id).ok_or(std::io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    fs::write(path, text)
}

pub fn forget(id: &str) -> std::io::Result<()> {
    fs::remove_file(file_of(&folder(), id).ok_or(std::io::ErrorKind::InvalidInput)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TTML: &str = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="1.0" end="2.0">Hello</p></div></body></tt>"#;

    #[test]
    fn a_kept_file_is_read_back_and_bad_names_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        keep_in(dir.path(), "i.abc123", &format!("\u{feff}{TTML}")).unwrap();
        let (text, lyrics) = open(&file_of(dir.path(), "i.abc123").unwrap()).unwrap();
        assert_eq!(text, TTML);
        assert!(lyrics.credits.provider == Provider::File);
        assert!(matches!(lyrics.content, LyricsContent::Timed(ref lines) if lines[0].text == "Hello"));
        for id in ["", "../x", "a/b", "..", ".hidden", "a\\b"] {
            assert!(file_of(dir.path(), id).is_none(), "{id}");
        }
        std::fs::write(dir.path().join("bad.ttml"), "not ttml").unwrap();
        assert!(open(&dir.path().join("bad.ttml")).is_none());
    }
}
