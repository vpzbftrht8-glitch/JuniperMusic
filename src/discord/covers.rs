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
                crate::journal::info("discord", if cover.is_some() { "a public cover was found" }
                    else { "no public cover was found" }.to_owned());
                known.insert(key, cover);
            }
            // No answer is not "no cover": the album is asked about again later.
            Err(error) => {
                crate::journal::warn("discord", format!("could not look for a cover: {}", error.without_url()));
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
/// Cover Art Archive, through MusicBrainz. A failure of one does not keep the other from being
/// asked, but then "nothing" is not believed.
async fn search(artist: &str, album: &str) -> Result<Option<String>, reqwest::Error> {
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .user_agent(concat!("JuniperMusic/", env!("CARGO_PKG_VERSION"), " (https://github.com/vpzbftrht8-glitch/JuniperMusic)"))
        .build()?;
    let album = spelled(album);
    let term = format!("{artist} {album}");
    let mut failed = None;
    for country in ["pl", "us"] {
        let asked = client.get("https://itunes.apple.com/search")
            .query(&[("term", term.as_str()), ("entity", "album"), ("limit", "10"), ("country", country)]);
        match json(asked).await {
            Ok(found) => {
                if let Some(cover) = from_itunes(&found, artist, &album) {
                    return Ok(Some(cover));
                }
            }
            Err(error) => failed = Some(error),
        }
    }
    // By the album alone: the file may name the artist by initials, which no search knows.
    let query = format!("releasegroup:\"{}\"", bare_words(&album));
    let asked = client.get("https://musicbrainz.org/ws/2/release-group")
        .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "25")]);
    let found = json(asked).await?;
    let Some(id) = from_musicbrainz(&found, artist, &album) else {
        return failed.map_or(Ok(None), Err);
    };
    direct(&client, format!("https://coverartarchive.org/release-group/{id}/front-500")).await
}

async fn json(asked: reqwest::RequestBuilder) -> Result<Value, reqwest::Error> {
    asked.send().await?.error_for_status()?.json().await
}

/// The address of the picture itself: the archive answers with redirects, which Discord may
/// not follow. `None` when there is no picture.
async fn direct(client: &Client, mut address: String) -> Result<Option<String>, reqwest::Error> {
    for _ in 0..5 {
        let answer = client.head(&address).send().await?;
        if answer.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if answer.status().is_success() {
            return Ok(Some(address));
        }
        let next = answer.headers().get(reqwest::header::LOCATION).and_then(|value| value.to_str().ok());
        match next.and_then(|next| answer.url().join(next).ok()) {
            // Discord takes no longer address than this.
            Some(mut next) if next.as_str().len() <= 256 && matches!(next.scheme(), "http" | "https") => {
                let _ = next.set_scheme("https");
                address = next.into();
            }
            _ => break,
        }
    }
    Ok(Some(address))
}

/// Short spellings files often carry, written out.
fn spelled(name: &str) -> String {
    name.split_whitespace().map(|word| {
        match word.trim_end_matches('.').to_lowercase().as_str() {
            "yr" | "ur" => "your",
            "pt" => "part",
            "vol" => "volume",
            "&" => "and",
            _ => word,
        }
    }).collect::<Vec<_>>().join(" ")
}

/// The first letters of the words: "gybe" for "Godspeed You! Black Emperor".
fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().find(|letter| letter.is_alphanumeric()))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether two ways of naming an artist are one artist.
fn same_artist(mine: &str, theirs: &str) -> bool {
    let (a, b) = (plain(mine), plain(theirs));
    !a.is_empty() && !b.is_empty()
        && (a.contains(&b) || b.contains(&a)
            || a.len() >= 3 && a == initials(theirs)
            || b.len() >= 3 && b == initials(mine))
}

/// Letters and digits alone, so that punctuation and spacing do not tell two names apart.
fn plain(name: &str) -> String {
    name.chars().filter(|letter| letter.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A name without what a store adds after it: "(Remastered)", "- EP".
fn bare_words(name: &str) -> String {
    let name = name.split([ '(', '[' ]).next().unwrap_or_default();
    name.trim().trim_end_matches("- EP").trim_end_matches("- Single").replace(['\\', '"'], " ")
}

fn bare(name: &str) -> String {
    plain(&spelled(&bare_words(name)))
}

fn from_itunes(found: &Value, artist: &str, album: &str) -> Option<String> {
    found["results"].as_array()?.iter().find_map(|result| {
        let same = bare(result["collectionName"].as_str()?) == bare(album)
            && same_artist(artist, result["artistName"].as_str()?);
        let art = result["artworkUrl100"].as_str().filter(|art| art.starts_with("https://"))?;
        same.then(|| art.replace("100x100", "512x512"))
    })
}

fn from_musicbrainz(found: &Value, artist: &str, album: &str) -> Option<String> {
    found["release-groups"].as_array()?.iter().find_map(|group| {
        let id = group["id"].as_str()?;
        let by = group["artist-credit"].as_array()?.iter()
            .any(|credit| credit["name"].as_str().is_some_and(|name| same_artist(artist, name)));
        (by && bare(group["title"].as_str()?) == bare(album)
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
        let groups = json!({"release-groups": [{"id": "3822abb6-ca53",
            "title": "Lift Your Skinny Fists Like Antennas to Heaven",
            "artist-credit": [{"name": "Godspeed You! Black Emperor"}]}]});
        let tagged = "lift yr. skinny fists like antennas to heaven!";
        assert_eq!(from_musicbrainz(&groups, "GY!BE", tagged).as_deref(), Some("3822abb6-ca53"));
        assert_eq!(from_musicbrainz(&groups, "Mogwai", tagged), None);
    }
}
