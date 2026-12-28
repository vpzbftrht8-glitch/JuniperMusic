//! Search in the catalogue and the library.

use super::*;

impl Catalog {
    pub(super) async fn search(&self, term: &str, library: bool) -> Result<Vec<Group>, ApiError> {
        let catalog = ["catalog", self.store.as_str(), "search"];
        let kinds = search_kinds(library).iter().map(|(kind, _)| *kind).collect::<Vec<_>>().join(",");
        let query = [("term", term), ("types", kinds.as_str()), ("limit", "25"), ("with", "topResults")];
        if library {
            let response: Mapped<Envelope> = self.get(&["me", "library", "search"], &query[..3]).await?;
            return Ok(search_groups(response.results, library, &self.store));
        }
        let recent_path = ["me", "recent", "played", "tracks"];
        let (response, recent, songs) = tokio::join!(
            self.get::<Mapped<Envelope>>(&catalog, &query),
            self.get::<Envelope>(&recent_path, &[("limit", "30")]),
            self.cached_page(&ViewQuery::LibrarySongs),
        );
        let mut groups = search_groups(response?.results, library, &self.store);
        // What the listener already plays or keeps comes first.
        let recent = recent.map(|page| Group::resources(String::new(), page.data, &self.store)).ok();
        let own: Vec<&Track> = recent.iter().flat_map(|group| &group.tracks)
            .chain(songs.iter().flat_map(|page| &page.groups).flat_map(|group| &group.tracks))
            .collect();
        if let Some(group) = groups.iter_mut().find(|group| group.title == "Песни") {
            own_first(&mut group.tracks, &own, term);
        }
        Ok(groups)
    }
}

/// How many of the listener's own songs a search may add to what Apple Music found.
const OWN_ADDED: usize = 5;

/// How well a song answers `term`: by its title, or by every word of it in title and artist.
fn title_match(track: &Track, term: &str) -> u8 {
    let term = term.trim().to_lowercase();
    let title = track.title.to_lowercase();
    if term.chars().count() < 2 {
        0
    } else if title == term {
        3
    } else if title.starts_with(&term) {
        2
    } else {
        let text = format!("{title} {}", track.artist.to_lowercase());
        u8::from(term.split_whitespace().all(|word| text.contains(word)))
    }
}

/// Puts the listener's songs that match well enough ahead of the rest, adding the ones whose
/// title matches and Apple Music did not list.
fn own_first(found: &mut Vec<Track>, own: &[&Track], term: &str) {
    let key = |track: &Track| (track.title.to_lowercase(), track.artist.to_lowercase());
    let known: std::collections::HashSet<_> = own.iter().map(|track| key(track)).collect();
    let mut listed: std::collections::HashSet<_> = found.iter().map(key).collect();
    let mut first: Vec<Track> = own.iter()
        .filter(|track| title_match(track, term) >= 2 && track.playable() && listed.insert(key(track)))
        .take(OWN_ADDED)
        .map(|&track| track.clone())
        .collect();
    let (mine, others): (Vec<Track>, Vec<Track>) = std::mem::take(found)
        .into_iter()
        .partition(|track| title_match(track, term) > 0 && known.contains(&key(track)));
    first.splice(0..0, mine);
    first.extend(others);
    *found = first;
}

pub(super) fn search_kinds(library: bool) -> &'static [(&'static str, &'static str)] {
    const LIBRARY: &[(&str, &str)] = &[
        ("library-songs", n_("Песни")),
        ("library-artists", n_("Артисты")),
        ("library-albums", n_("Альбомы")),
        ("library-playlists", n_("Плейлисты")),
    ];
    const CATALOG: &[(&str, &str)] = &[
        ("songs", n_("Песни")),
        ("artists", n_("Артисты")),
        ("albums", n_("Альбомы")),
        ("playlists", n_("Плейлисты")),
        (crate::radio::KIND, crate::radio::SEARCH_GROUP),
    ];
    if library { LIBRARY } else { CATALOG }
}

pub(super) fn search_groups(mut results: HashMap<String, Envelope>, library: bool, store: &str) -> Vec<Group> {
    let top = results
        .remove("topResults")
        .into_iter()
        .flat_map(|top| top.data)
        .map(|item| Group::resources(TOP_RESULT.into(), vec![item], store))
        .find(|group| !group.tracks.is_empty() || !group.collections.is_empty());
    let kinds = search_kinds(library).iter().filter_map(|(kind, title)| {
        results.remove(*kind).map(|group| Group::resources((*title).into(), group.data, store))
    });
    top.into_iter().chain(kinds).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listeners_songs_come_first_when_they_match() {
        let song = |id: &str, title: &str| Track { id: id.into(), title: title.into(), artist: "A".into(), ..Track::default() };
        let mut found = vec![song("1", "Home"), song("2", "Homesick"), song("3", "Other")];
        let own = [song("3", "Other"), song("2", "Homesick")];
        own_first(&mut found, &own.iter().collect::<Vec<_>>(), "home");
        let ids: Vec<&str> = found.iter().map(|track| track.id.as_str()).collect();
        assert_eq!(ids, ["2", "1", "3"]);
    }
}
