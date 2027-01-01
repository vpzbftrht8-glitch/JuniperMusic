//! A public cover for a song whose own one is private (an uploaded file) or missing: Discord
//! can only show a picture anyone may open. Only the artist, album and song names are sent out.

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
pub(super) fn cover(artist: &str, album: &str, title: &str) -> Option<String> {
    let key = (artist.to_owned(), album.to_owned());
    if plain(artist).is_empty() || plain(album).is_empty() && plain(title).is_empty() {
        return None;
    }
    let mut known = KNOWN.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(cover) = known.get(&key) {
        return cover.clone();
    }
    known.insert(key.clone(), None);
    let title = title.to_owned();
    tokio::spawn(async move {
        let answer = search(&key.0, &key.1, &title).await;
        let mut known = KNOWN.lock().unwrap_or_else(|poison| poison.into_inner());
        match answer {
            Ok(cover) => {
                crate::journal::info("discord", format!("{} for artist \"{}\", album \"{}\"",
                    if cover.is_some() { "a public cover was found" } else { "no public cover was found" }, key.0, key.1));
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

/// The album in Apple's public catalog (this country's store, then the American one), on
/// Deezer and in the Cover Art Archive through MusicBrainz; then the song itself. A failure of
/// one does not keep the others from being asked, but then "nothing" is not believed.
async fn search(artist: &str, album: &str, title: &str) -> Result<Option<String>, reqwest::Error> {
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .user_agent(concat!("JuniperMusic/", env!("CARGO_PKG_VERSION"), " (https://github.com/vpzbftrht8-glitch/JuniperMusic)"))
        .build()?;
    let (album, title) = (spelled(album), spelled(title));
    let mut failed = None;
    if !plain(&album).is_empty() {
        let term = format!("{artist} {}", bare_words(&album));
        for country in ["pl", "us"] {
            let asked = client.get("https://itunes.apple.com/search")
                .query(&[("term", term.as_str()), ("entity", "album"), ("limit", "25"), ("country", country)]);
            match json(asked).await {
                Ok(found) => {
                    if let Some(cover) = from_itunes(&found, artist, "collectionName", &album) {
                        return Ok(Some(cover));
                    }
                    unmatched(&format!("Apple ({country}) albums"), &found["results"]);
                }
                Err(error) => failed = Some(error),
            }
        }
        let asked = client.get("https://api.deezer.com/search/album").query(&[("q", term.as_str()), ("limit", "25")]);
        match json(asked).await {
            Ok(found) => {
                if let Some(cover) = from_deezer(&found, artist, &album, false) {
                    return Ok(Some(cover));
                }
                unmatched("Deezer albums", &found["data"]);
            }
            Err(error) => failed = Some(error),
        }
        // By the album alone first: the file may name the artist by initials, which no search
        // knows. Then by the artist and the words, for a title the archive spells its own way
        // ("Yr." for "Your"), which the exact phrase misses.
        for query in musicbrainz_queries(artist, &album) {
            let asked = client.get("https://musicbrainz.org/ws/2/release-group")
                .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "50")]);
            match json(asked).await {
                Ok(found) => {
                    let Some(id) = from_musicbrainz(&found, artist, &album) else {
                        unmatched("MusicBrainz releases", &found["release-groups"]);
                        continue;
                    };
                    match direct(&client, format!("https://coverartarchive.org/release-group/{id}/front-500")).await? {
                        Some(cover) => return Ok(Some(cover)),
                        None => crate::journal::info("discord", format!("Cover Art Archive has no picture for {id}")),
                    }
                    break;
                }
                Err(error) => failed = Some(error),
            }
        }
    }
    // The album may be tagged in a way no catalogue knows: the song's own release will do.
    if !plain(&title).is_empty() {
        let term = format!("{artist} {}", bare_words(&title));
        let asked = client.get("https://itunes.apple.com/search")
            .query(&[("term", term.as_str()), ("entity", "song"), ("limit", "25"), ("country", "us")]);
        match json(asked).await {
            Ok(found) => {
                if let Some(cover) = from_itunes(&found, artist, "trackName", &title) {
                    return Ok(Some(cover));
                }
            }
            Err(error) => failed = Some(error),
        }
        let asked = client.get("https://api.deezer.com/search").query(&[("q", term.as_str()), ("limit", "25")]);
        match json(asked).await {
            Ok(found) => {
                if let Some(cover) = from_deezer(&found, artist, &title, true) {
                    return Ok(Some(cover));
                }
            }
            Err(error) => failed = Some(error),
        }
    }
    failed.map_or(Ok(None), Err)
}

/// Notes what a service offered when none of it was the release, to tell from a report why
/// a cover was missed.
fn unmatched(service: &str, results: &Value) {
    let count = results.as_array().map_or(0, Vec::len);
    crate::journal::info("discord", format!("{service}: {count} results, none matched"));
}

fn musicbrainz_queries(artist: &str, album: &str) -> Vec<String> {
    let words = |name: &str| name.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty()).map(str::to_lowercase).collect::<Vec<_>>().join(" ");
    let mut queries = vec![format!("releasegroup:\"{}\"", bare_words(album))];
    let (artist, album) = (words(artist), words(&bare_words(album)));
    if !artist.is_empty() && !album.is_empty() {
        queries.push(format!("artist:({artist}) AND releasegroup:({album})"));
    }
    queries
}

/// Asks again after a moment when a service says it is busy, as MusicBrainz often does.
async fn json(asked: reqwest::RequestBuilder) -> Result<Value, reqwest::Error> {
    for pause in [2, 5] {
        let Some(again) = asked.try_clone() else { break };
        let answer = again.send().await?;
        if !matches!(answer.status(), StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS) {
            return answer.error_for_status()?.json().await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(pause)).await;
    }
    asked.send().await?.error_for_status()?.json().await
}

fn from_deezer(found: &Value, artist: &str, name: &str, song: bool) -> Option<String> {
    found["data"].as_array()?.iter().find_map(|result| {
        let same = same_release(result["title"].as_str()?, name)
            && same_artist(artist, result["artist"]["name"].as_str()?);
        let art = if song { &result["album"]["cover_big"] } else { &result["cover_big"] };
        let art = art.as_str().filter(|art| art.starts_with("https://") && art.len() <= 256)?;
        same.then(|| art.to_owned())
    })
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
    // A file may list guests that the catalogue keeps out of the artist's name.
    let lead = mine.split([',', ';', '/']).next().unwrap_or(mine);
    let lead = lead.split(" feat").next().unwrap_or(lead);
    one_artist(mine, theirs) || lead != mine && one_artist(lead, theirs)
}

fn one_artist(mine: &str, theirs: &str) -> bool {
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

/// Whether two names are of one release or song: the same, or one long name cut short.
fn same_release(a: &str, b: &str) -> bool {
    let (a, b) = (bare(a), bare(b));
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    !short.is_empty() && (short == long || short.chars().count() >= 20 && long.starts_with(&short))
}

fn from_itunes(found: &Value, artist: &str, field: &str, name: &str) -> Option<String> {
    found["results"].as_array()?.iter().find_map(|result| {
        let same = same_release(result[field].as_str()?, name)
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
        (by && same_release(group["title"].as_str()?, album)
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
        assert_eq!(from_itunes(&found, "Godspeed You Black Emperor", "collectionName", "Sleep").as_deref(), Some("https://a/y/512x512bb.jpg"));
        assert_eq!(from_itunes(&found, "Godspeed You Black Emperor", "collectionName", "Storm"), None);
        let groups = json!({"release-groups": [{"id": "3822abb6-ca53",
            "title": "Lift Your Skinny Fists Like Antennas to Heaven",
            "artist-credit": [{"name": "Godspeed You! Black Emperor"}]}]});
        let tagged = "lift yr. skinny fists like antennas to heaven!";
        assert_eq!(from_musicbrainz(&groups, "GY!BE", tagged).as_deref(), Some("3822abb6-ca53"));
        assert_eq!(from_musicbrainz(&groups, "Mogwai", tagged), None);
    }

    #[test]
    fn the_second_question_to_musicbrainz_is_by_artist_and_words() {
        assert_eq!(musicbrainz_queries("Godspeed You! Black Emperor", "Lift Your Skinny Fists (Remastered)"), [
            "releasegroup:\"Lift Your Skinny Fists\"",
            "artist:(godspeed you black emperor) AND releasegroup:(lift your skinny fists)",
        ]);
    }

    #[test]
    fn guests_and_cut_names_still_find_the_release() {
        let found = json!({"data": [{"title": "Lift Your Skinny Fists Like Antennas To Heaven",
            "artist": {"name": "Godspeed You! Black Emperor"}, "cover_big": "https://d/c.jpg"}]});
        let cut = "Lift Your Skinny Fists Like Antennas";
        assert_eq!(from_deezer(&found, "Godspeed You! Black Emperor, Guest", cut, false).as_deref(), Some("https://d/c.jpg"));
        assert!(!same_release("Lift", "Lift Your Skinny Fists"));
    }
}
