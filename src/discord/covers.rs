//! A public cover for a song whose own one is private (an uploaded file) or missing: Discord
//! can only show a picture anyone may open. Only the artist and album names are sent out.

use reqwest::{Client, StatusCode};
use serde_json::Value;
use std::{collections::HashMap, sync::{LazyLock, Mutex}};
use tokio::sync::watch;

/// What is known of each album: nothing yet while it is looked for, then what was found.
static KNOWN: LazyLock<Mutex<HashMap<(String, String), Option<String>>>> = LazyLock::new(Mutex::default);
static FOUND: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// Changes each time a search ends.
pub(super) fn found() -> watch::Receiver<u64> {
    FOUND.subscribe()
}

/// The cover found for the album. The first call starts the search and gives nothing yet.
pub(super) fn cover(artist: &str, album: &str) -> Option<String> {
    let key = (artist.to_owned(), album.to_owned());
    if plain(artist).is_empty() || plain(album).is_empty() {
        return None;
    }
    let mut known = KNOWN.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(cover) = known.get(&key) {
        return cover.clone();
    }
    known.insert(key.clone(), None);
    tokio::spawn(async move {
        let answer = search(&key.0, &key.1).await;
        let mut known = KNOWN.lock().unwrap_or_else(|poison| poison.into_inner());
        match answer {
            Ok(cover) => {
                known.insert(key, cover);
            }
            // No answer is not "no cover": the album is asked about again later.
            Err(_) => {
                known.remove(&key);
                return;
            }
        }
        drop(known);
        FOUND.send_modify(|count| *count += 1);
    });
    None
}

/// Apple's public catalog first, in this country's store and then the American one; then the
/// Cover Art Archive, through MusicBrainz.
async fn search(artist: &str, album: &str) -> Result<Option<String>, reqwest::Error> {
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .user_agent(concat!("JuniperMusic/", env!("CARGO_PKG_VERSION"), " (https://github.com/vpzbftrht8-glitch/JuniperMusic)"))
        .build()?;
    let term = format!("{artist} {album}");
    for country in ["pl", "us"] {
        let found: Value = client.get("https://itunes.apple.com/search")
            .query(&[("term", term.as_str()), ("entity", "album"), ("limit", "10"), ("country", country)])
            .send().await?.error_for_status()?.json().await?;
        if let Some(cover) = from_itunes(&found, artist, album) {
            return Ok(Some(cover));
        }
    }
    let quoted = |text: &str| text.replace(['\\', '"'], " ");
    let query = format!("releasegroup:\"{}\" AND artist:\"{}\"", quoted(album), quoted(artist));
    let found: Value = client.get("https://musicbrainz.org/ws/2/release-group")
        .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "5")])
        .send().await?.error_for_status()?.json().await?;
    let Some(id) = from_musicbrainz(&found, album) else { return Ok(None) };
    let address = format!("https://coverartarchive.org/release-group/{id}/front-500");
    let status = client.head(&address).send().await?.status();
    Ok((status.is_success() || status.is_redirection() && status != StatusCode::NOT_MODIFIED).then_some(address))
}

/// Letters and digits alone, so that punctuation and spacing do not tell two names apart.
fn plain(name: &str) -> String {
    name.chars().filter(|letter| letter.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A name without what a store adds after it: "(Remastered)", "- EP".
fn bare(name: &str) -> String {
    let name = name.split([ '(', '[' ]).next().unwrap_or_default();
    let name = name.trim().trim_end_matches("- EP").trim_end_matches("- Single");
    plain(name)
}

fn from_itunes(found: &Value, artist: &str, album: &str) -> Option<String> {
    let wanted = plain(artist);
    found["results"].as_array()?.iter().find_map(|result| {
        let by = plain(result["artistName"].as_str()?);
        let same = bare(result["collectionName"].as_str()?) == bare(album)
            && !by.is_empty() && (wanted.contains(&by) || by.contains(&wanted));
        let art = result["artworkUrl100"].as_str().filter(|art| art.starts_with("https://"))?;
        same.then(|| art.replace("100x100", "512x512"))
    })
}

fn from_musicbrainz(found: &Value, album: &str) -> Option<String> {
    found["release-groups"].as_array()?.iter().find_map(|group| {
        let id = group["id"].as_str()?;
        (bare(group["title"].as_str()?) == bare(album)
            && !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-'))
            .then(|| id.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_same_album_of_the_same_artist_gives_its_cover() {
        let found = json!({"results": [
            {"artistName": "Someone", "collectionName": "Sleep", "artworkUrl100": "https://a/x/100x100bb.jpg"},
            {"artistName": "Godspeed You! Black Emperor", "collectionName": "Sleep (Remastered)",
                "artworkUrl100": "https://a/y/100x100bb.jpg"},
        ]});
        assert_eq!(from_itunes(&found, "Godspeed You Black Emperor", "Sleep").as_deref(), Some("https://a/y/512x512bb.jpg"));
        assert_eq!(from_itunes(&found, "Godspeed You Black Emperor", "Storm"), None);
        let groups = json!({"release-groups": [{"id": "3822abb6-ca53", "title": "Sleep"}]});
        assert_eq!(from_musicbrainz(&groups, "Sleep").as_deref(), Some("3822abb6-ca53"));
    }
}
