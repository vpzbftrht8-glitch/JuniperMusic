//! TTML files the listener brings: kept for a song, or read for one playback.

use super::*;
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf};

const MAX_FILE: u64 = 2 * 1024 * 1024;

/// What a kept file is called: the storefront and the song. Files kept before 0.2.9 are
/// called by the song alone.
pub fn key(store: &str, id: &str) -> String {
    if store.is_empty() { id.to_owned() } else { format!("{store}~{id}") }
}

/// The song id in a key.
pub fn id_of(key: &str) -> &str {
    key.split_once('~').map_or(key, |(_, id)| id)
}

fn file_of(folder: &Path, key: &str) -> Option<PathBuf> {
    // Storefronts and catalog and library ids; anything else must not become part of a path.
    let plain = |part: &str| !part.is_empty() && part.len() <= 64 && !part.starts_with('.')
        && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.');
    let whole = match key.split_once('~') {
        Some((store, id)) => plain(store) && plain(id),
        None => plain(key),
    };
    whole.then(|| folder.join(format!("{key}.ttml")))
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
fn read(path: &Path) -> Option<(String, Lyrics)> {
    if fs::metadata(path).ok()?.len() > MAX_FILE {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned();
    let lyrics = parse_text(&text)?;
    Some((text, lyrics))
}

/// A file the listener chose: unlike a download cut short, it has to be whole.
pub fn open(path: &Path) -> Option<(String, Lyrics)> {
    read(path).filter(|(text, _)| complete(text))
}

fn complete(text: &str) -> bool {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(text);
    let (mut depth, mut closed) = (0_usize, false);
    loop {
        match reader.read_event() {
            Ok(Event::Start(_)) => depth += 1,
            Ok(Event::End(_)) if depth > 0 => {
                depth -= 1;
                closed |= depth == 0;
            }
            Ok(Event::Eof) => return closed && depth == 0,
            Err(_) => return false,
            _ => {}
        }
    }
}

fn kept_path(folder: &Path, store: &str, id: &str) -> Option<PathBuf> {
    [key(store, id), id.to_owned()].iter()
        .filter_map(|key| file_of(folder, key))
        .find(|path| path.is_file())
}

/// The file kept for the song, if any.
pub fn kept(store: &str, id: &str) -> Option<Lyrics> {
    read(&kept_path(&folder(), store, id)?).map(|(_, lyrics)| lyrics)
}

pub fn is_kept(store: &str, id: &str) -> bool {
    kept_path(&folder(), store, id).is_some()
}

/// Keeps `text` for the song, remembering `name` to list it under.
pub fn keep(store: &str, id: &str, text: &str, name: &str) -> std::io::Result<()> {
    let folder = folder();
    let key = key(store, id);
    keep_in(&folder, &key, text)?;
    // The file of an earlier version would otherwise stay listed beside this one.
    if key != id && let Some(old) = file_of(&folder, id) {
        let _ = fs::remove_file(old);
    }
    set_names(&[(key, name.to_owned())])
}

/// Remembers what to list these files under.
pub fn set_names(found: &[(String, String)]) -> std::io::Result<()> {
    let folder = folder();
    let mut names = names_in(&folder);
    names.extend(found.iter().cloned());
    write_whole(&folder.join("names.json"), &serde_json::to_vec(&names)?)
}

/// Writes beside the file and renames over it, so that a write cut short leaves the old one.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let folder = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn names_in(folder: &Path) -> BTreeMap<String, String> {
    fs::read(folder.join("names.json")).ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Every kept file as its key and its song's name, in the order of the names. A file whose
/// name is not known has none.
pub fn list() -> Vec<(String, String)> {
    list_in(&folder())
}

fn list_in(folder: &Path) -> Vec<(String, String)> {
    let names = names_in(folder);
    let mut kept: Vec<(String, String)> = fs::read_dir(folder).into_iter().flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension()? != "ttml" {
                return None;
            }
            let key = path.file_stem()?.to_str()?.to_owned();
            // Before names were looked up, an unknown song was listed by its id.
            let name = names.get(&key).filter(|name| *name != id_of(&key)).cloned().unwrap_or_default();
            Some((key, name))
        })
        .collect();
    kept.sort_by_key(|(key, name)| (name.is_empty(), name.to_lowercase(), key.clone()));
    kept
}

fn keep_in(folder: &Path, key: &str, text: &str) -> std::io::Result<()> {
    let path = file_of(folder, key).ok_or(std::io::ErrorKind::InvalidInput)?;
    write_whole(&path, text.as_bytes())
}

/// Removes one listed file.
pub fn forget(key: &str) -> std::io::Result<()> {
    fs::remove_file(file_of(&folder(), key).ok_or(std::io::ErrorKind::InvalidInput)?)
}

/// Removes what is kept for the song, under either name.
pub fn forget_song(store: &str, id: &str) -> std::io::Result<()> {
    while let Some(path) = kept_path(&folder(), store, id) {
        fs::remove_file(path)?;
    }
    Ok(())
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
        assert_eq!(list_in(dir.path()), [("i.abc123".to_owned(), String::new())]);
        assert!(kept_path(dir.path(), "us", "i.abc123").is_some(), "a file of an earlier version");
        keep_in(dir.path(), &key("pl", "1"), TTML).unwrap();
        assert!(kept_path(dir.path(), "pl", "1").is_some());
        assert!(kept_path(dir.path(), "us", "1").is_none(), "another storefront");
        fs::remove_file(dir.path().join("pl~1.ttml")).unwrap();
        fs::write(dir.path().join("cut.ttml"), &TTML[..TTML.len() - 12]).unwrap();
        assert!(open(&dir.path().join("cut.ttml")).is_none(), "a file cut short");
        fs::remove_file(dir.path().join("cut.ttml")).unwrap();
        assert!(lyrics.credits.provider == Provider::File);
        assert!(matches!(lyrics.content, LyricsContent::Timed(ref lines) if lines[0].text == "Hello"));
        for id in ["", "../x", "a/b", "..", ".hidden", "a\\b", "~1", "us~..", "a~b~c"] {
            assert!(file_of(dir.path(), id).is_none(), "{id}");
        }
        std::fs::write(dir.path().join("bad.ttml"), "not ttml").unwrap();
        assert!(open(&dir.path().join("bad.ttml")).is_none());
    }
}
