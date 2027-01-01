//! Finds the new ID of a song the catalog withdrew and released again, in the same storefront.

use super::{ApiError, Catalog, Envelope, Mapped, Resource, Track};

fn normalized(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().replace(" /", "/").replace("/ ", "/")
}

/// The one song among `entries` that is the same recording as `old`. The album may have been
/// renamed only when the length matches to the millisecond. Two equal candidates give nothing:
/// a wrong song is worse than none.
fn replacement(old: &Track, store: &str, entries: &[Resource]) -> Option<String> {
    let mut found = Vec::new();
    for entry in entries {
        if entry.kind != "songs" || entry.attributes.play_params.is_none() {
            continue;
        }
        let Some(song) = entry.track(store) else { continue };
        if !song.in_catalog()
            || song.id == old.id
            || song.explicit != old.explicit
            || normalized(&song.title) != normalized(&old.title)
            || normalized(&song.artist) != normalized(&old.artist)
            || song.duration.abs_diff(old.duration) > 500
        {
            continue;
        }
        let same_album = !old.album.trim().is_empty() && normalized(&old.album) == normalized(&song.album);
        if same_album || song.duration == old.duration {
            found.push((same_album, song.id));
        }
    }
    found.sort_unstable();
    found.dedup();
    let (best, id) = found.pop()?;
    (!found.iter().any(|(same, _)| *same == best)).then_some(id)
}

/// Songs the listener may put in the place of `old`: the same title by the same artist, on any
/// album, the closest first. Unlike `replacement`, a person decides, so the length may differ.
fn editions(old: &Track, store: &str, entries: &[Resource]) -> Vec<Track> {
    let mut found: Vec<Track> = entries.iter()
        .filter(|entry| entry.kind == "songs" && entry.attributes.play_params.is_some())
        .filter_map(|entry| entry.track(store))
        .filter(|song| song.in_catalog() && song.id != old.id
            && normalized(&song.title) == normalized(&old.title)
            && normalized(&song.artist) == normalized(&old.artist))
        .collect();
    found.sort_by_key(|song| (normalized(&song.album) != normalized(&old.album), song.explicit != old.explicit,
        song.duration.abs_diff(old.duration)));
    found.truncate(EDITIONS);
    found
}

const EDITIONS: usize = 3;
/// Songs of one queue looked at in one check, and asked about in one request.
pub(crate) const CHECKED: usize = 300;
const ASKED: usize = 25;

impl Catalog {
    /// The songs of `tracks` the catalog no longer plays, each with what could stand in, and
    /// how many songs were looked at. Uploaded files and other storefronts are left out.
    pub(crate) async fn unavailable(&self, tracks: &[Track]) -> Result<(Vec<(Track, Vec<Track>)>, usize), ApiError> {
        let mut seen = std::collections::HashSet::new();
        let mine: Vec<&Track> = tracks.iter()
            .filter(|track| track.in_catalog() && track.store == self.store && seen.insert(track.id.as_str()))
            .take(CHECKED)
            .collect();
        let mut missing = Vec::new();
        for chunk in mine.chunks(ASKED) {
            let ids = chunk.iter().map(|track| track.id.as_str()).collect::<Vec<_>>().join(",");
            let url = super::api::endpoint(&["catalog", &self.store, "songs"])?;
            let answer = self.authorized(reqwest::Method::GET, url).query(&[("ids", ids.as_str())])
                .send().await.map_err(super::api::network_error)?;
            // "Not found" is the answer when none of them is there.
            let page: Envelope = if answer.status() == reqwest::StatusCode::NOT_FOUND {
                Envelope::default()
            } else {
                super::api::decode(super::api::checked_response(answer)?).await?
            };
            let there: std::collections::HashSet<&str> = page.data.iter()
                .filter(|song| song.attributes.play_params.is_some())
                .map(|song| song.id.as_str())
                .collect();
            missing.extend(chunk.iter().filter(|track| !there.contains(track.id.as_str())).map(|&track| track.clone()));
        }
        let mut answered = Vec::new();
        for (at, old) in missing.into_iter().enumerate() {
            // A queue full of gone songs must not turn into hundreds of searches.
            let found = if at < ASKED {
                let term = format!("{} {}", old.artist, old.title);
                let page: Result<Mapped<Envelope>, _> = self
                    .get(&["catalog", &self.store, "search"], &[("term", term.as_str()), ("types", "songs"), ("limit", "25")])
                    .await;
                page.ok().and_then(|page| page.results.get("songs").map(|songs| editions(&old, &self.store, &songs.data)))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            answered.push((old, found));
        }
        Ok((answered, mine.len()))
    }


    /// Asked only after the core reports the song itself gone, never after a network error.
    pub(crate) async fn relink(&self, old: &Track) -> Result<Option<String>, ApiError> {
        if !old.in_catalog() || old.store != self.store || old.duration == 0
            || old.title.trim().is_empty() || old.artist.trim().is_empty()
        {
            return Ok(None);
        }
        let equivalents: Result<Envelope, _> =
            self.get(&["catalog", &self.store, "songs"], &[("filter[equivalents]", old.id.as_str())]).await;
        match equivalents {
            Ok(page) => {
                if let Some(id) = replacement(old, &self.store, &page.data) {
                    return Ok(Some(id));
                }
            }
            // A removed ID may be unknown here as well.
            Err(ApiError::Unavailable) => {}
            Err(error) => return Err(error),
        }
        let term = format!("{} {}", old.artist, old.title);
        let page: Mapped<Envelope> = self
            .get(&["catalog", &self.store, "search"], &[("term", term.as_str()), ("types", "songs"), ("limit", "25")])
            .await?;
        Ok(page.results.get("songs").and_then(|songs| replacement(old, &self.store, &songs.data)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn song(id: &str, album: &str, duration: u64) -> Resource {
        serde_json::from_value(json!({"type": "songs", "id": id, "attributes": {
            "name": "Sleep", "artistName": "Band", "albumName": album,
            "durationInMillis": duration, "playParams": {}
        }})).unwrap()
    }

    #[test]
    fn only_one_clear_reissue_replaces_a_missing_song() {
        let old = song("10", "Album", 120_000).track("us").unwrap();
        let find = |songs: &[Resource]| replacement(&old, "us", songs);
        assert_eq!(find(&[song("10", "Album", 120_000)]), None);
        assert_eq!(find(&[song("11", "Album", 120_020)]).as_deref(), Some("11"));
        assert_eq!(find(&[song("11", "Album", 125_000)]), None);
        assert_eq!(find(&[song("11", "Other", 120_020)]), None);
        assert_eq!(find(&[song("11", "Other", 120_000), song("12", "Album", 120_000)]).as_deref(), Some("12"));
        assert_eq!(find(&[song("11", "Album", 120_000), song("12", "Album", 120_000)]), None);
    }
}
