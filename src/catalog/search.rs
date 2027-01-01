//! Search in the catalogue and the library.

use super::*;

impl Catalog {
    pub(super) async fn search(&self, term: &str, library: bool) -> Result<Vec<Group>, ApiError> {
        let catalog = ["catalog", self.store.as_str(), "search"];
        let kinds = search_kinds(library).iter().map(|(kind, _)| *kind).collect::<Vec<_>>().join(",");
        let query = [("term", term), ("types", kinds.as_str()), ("limit", "25"), ("with", "topResults")];
        let response: Mapped<Envelope> = if library {
            self.get(&["me", "library", "search"], &query[..3]).await?
        } else {
            self.get(&catalog, &query).await?
        };
        let groups = search_groups(response.results, library, &self.store);
        self.with_own(groups, term, !library).await
    }

    /// What the library and the history at hand already answer, to show before Apple Music does.
    pub(crate) async fn local_matches(&self, term: &str) -> Option<std::sync::Arc<Page>> {
        let groups = ["Песни", "Артисты", "Альбомы"]
            .map(|title| Group { title: title.into(), tracks: Vec::new(), collections: Vec::new() });
        let mut groups = self.with_own(groups.into(), term, true).await.ok()?;
        groups.retain(|group| !group.tracks.is_empty() || !group.collections.is_empty());
        (!groups.is_empty()).then(|| std::sync::Arc::new(Page { groups, collection: None }))
    }

    /// What the listener already plays or keeps comes first. Only what is at hand is looked
    /// at: a search must not wait for their history or library to load.
    async fn with_own(&self, mut groups: Vec<Group>, term: &str, with_top: bool) -> Result<Vec<Group>, ApiError> {
        let (recent, home, songs, artists, albums) = tokio::join!(
            self.cached_page(&ViewQuery::Recent),
            self.cached_page(&ViewQuery::ForYou),
            self.cached_page(&ViewQuery::LibrarySongs),
            self.cached_page(&ViewQuery::LibraryArtists),
            self.cached_page(&ViewQuery::LibraryAlbums),
        );
        // Folding every name of a large library takes a while; other requests must not wait.
        let term = term.to_owned();
        tokio::task::spawn_blocking(move || {
            let played: Vec<&Group> = recent.iter().chain(&home)
                .flat_map(|page| &page.groups)
                .filter(|group| group.title == RECENTLY_PLAYED)
                .collect();
            let own = Own {
                songs: played.iter().copied().chain(songs.iter().flat_map(|page| &page.groups))
                    .flat_map(|group| &group.tracks).collect(),
                collections: played.iter().copied()
                    .chain(artists.iter().chain(&albums).flat_map(|page| &page.groups))
                    .flat_map(|group| &group.collections).collect(),
            };
            personalize(&mut groups, &own, &term, with_top);
            groups
        })
        .await
        .map_err(|_| ApiError::Unavailable)
    }

    /// Loads the library once for the search to know the listener's songs by.
    pub(super) async fn warm_library(self: &Arc<Self>) {
        use std::sync::atomic::Ordering;
        if self.cached_page(&ViewQuery::LibrarySongs).await.is_none()
            && !self.library_warming.swap(true, Ordering::Relaxed)
        {
            let catalog = self.clone();
            tokio::spawn(async move {
                if catalog.library_songs().await.is_err() {
                    catalog.library_warming.store(false, Ordering::Relaxed);
                }
            });
        }
    }

    /// The names of the songs behind these keys of kept TTML files.
    pub(crate) async fn song_names(&self, keys: &[String]) -> Vec<(String, String)> {
        self.kept_songs(keys).await.into_iter()
            .map(|(key, song)| (key, format!("{} — {}", song.artist, song.title)))
            .collect()
    }

    /// The songs behind these keys of kept TTML files.
    pub(crate) async fn kept_songs(&self, keys: &[String]) -> Vec<(String, Track)> {
        let (own, catalog): (Vec<&String>, Vec<&String>) =
            keys.iter().partition(|key| crate::lyrics::custom::id_of(key).starts_with("i."));
        let mut found = Vec::new();
        let catalog_path = ["catalog", self.store.as_str(), "songs"];
        let library_path = ["me", "library", "songs"];
        for (path, keys) in [(&catalog_path[..], catalog), (&library_path[..], own)] {
            for chunk in keys.chunks(25) {
                let ids = chunk.iter().map(|key| crate::lyrics::custom::id_of(key)).collect::<Vec<_>>().join(",");
                let Ok(page) = self.get::<Envelope>(path, &[("ids", &ids)]).await else { continue };
                for song in Group::resources(String::new(), page.data, &self.store).tracks {
                    for key in chunk.iter().filter(|key| crate::lyrics::custom::id_of(key) == song.id) {
                        found.push(((*key).clone(), song.clone()));
                    }
                }
            }
        }
        found
    }
}

/// The songs the listener keeps or played lately, and their artists, albums and playlists.
struct Own<'a> {
    songs: Vec<&'a Track>,
    collections: Vec<&'a Collection>,
}

/// How many of the listener's own things a search may add to what Apple Music found.
const OWN_ADDED: usize = 5;

const EXACT: u8 = 4;
const PREFIX: u8 = 3;
const WORDS: u8 = 2;
const TYPO: u8 = 1;

/// The text as typed on any keyboard: small letters without their marks.
fn fold(text: &str) -> String {
    text.trim().chars().flat_map(char::to_lowercase).map(|letter| match letter {
        'ą' | 'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'ć' | 'ç' | 'č' => 'c',
        'ę' | 'è' | 'é' | 'ê' | 'ë' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ł' => 'l',
        'ń' | 'ñ' | 'ň' => 'n',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
        'ś' | 'š' => 's',
        'ù' | 'ú' | 'û' | 'ü' | 'ů' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'ř' => 'r',
        'ё' => 'е',
        other => other,
    }).collect()
}

/// Whether one word is the other with a slip or two: none are forgiven in a short word.
fn near(word: &str, other: &str) -> bool {
    let (word, other): (Vec<char>, Vec<char>) = (word.chars().collect(), other.chars().collect());
    let slips = match word.len() {
        0..=4 => return false,
        5..=8 => 1,
        _ => 2,
    };
    if word.len().abs_diff(other.len()) > slips {
        return false;
    }
    let mut row: Vec<usize> = (0..=other.len()).collect();
    for (at, letter) in word.iter().enumerate() {
        let mut left = at;
        row[0] = at + 1;
        for (index, next) in other.iter().enumerate() {
            let changed = left + usize::from(letter != next);
            left = row[index + 1];
            row[index + 1] = changed.min(row[index] + 1).min(left + 1);
        }
    }
    row[other.len()] <= slips
}

/// How well `name`, by `by`, answers the folded `term`.
fn strength(name: &str, by: &str, term: &str) -> u8 {
    if term.chars().count() < 2 {
        return 0;
    }
    let name = fold(name);
    if name == term {
        return EXACT;
    }
    if name.starts_with(term) {
        return PREFIX;
    }
    let text = format!("{name} {}", fold(by));
    if term.split_whitespace().all(|word| text.contains(word)) {
        WORDS
    } else if term.split_whitespace()
        .all(|word| text.contains(word) || text.split_whitespace().any(|other| near(word, other)))
    {
        TYPO
    } else {
        0
    }
}

/// Puts the listener's songs that answer `term` ahead of the rest, adding the ones Apple Music
/// did not list. A match only by forgiving a slip does not pass a good one of Apple's.
fn own_songs_first(found: &mut Vec<Track>, own: &[&Track], term: &str) {
    let key = |track: &Track| (fold(&track.title), fold(&track.artist));
    let known: std::collections::HashSet<_> = own.iter().map(|track| key(track)).collect();
    let good_found = found.iter().any(|track| strength(&track.title, &track.artist, term) >= WORDS);
    let mut listed: std::collections::HashSet<_> = found.iter().map(key).collect();
    let mut added: Vec<(u8, Track)> = own.iter()
        .map(|track| (strength(&track.title, &track.artist, term), *track))
        .filter(|(how, track)| *how > 0 && track.playable() && listed.insert(key(track)))
        .map(|(how, track)| (how, track.clone()))
        .collect();
    added.sort_by_key(|(how, _)| std::cmp::Reverse(*how));
    added.truncate(OWN_ADDED);
    let (mine, others): (Vec<Track>, Vec<Track>) = std::mem::take(found)
        .into_iter()
        .partition(|track| known.contains(&key(track)) && strength(&track.title, &track.artist, term) > 0);
    let mut first: Vec<(u8, Track)> = mine.into_iter()
        .map(|track| (strength(&track.title, &track.artist, term), track))
        .chain(added)
        .collect();
    first.sort_by_key(|(how, _)| std::cmp::Reverse(*how));
    let (ahead, behind): (Vec<_>, Vec<_>) = first.into_iter().partition(|(how, _)| *how > TYPO || !good_found);
    found.extend(ahead.into_iter().map(|(_, track)| track));
    found.extend(others);
    found.extend(behind.into_iter().map(|(_, track)| track));
}

/// Orders artists or albums: the exact name, then the listener's own that answer `term`, then
/// the rest as Apple Music had them. Their own that it did not list are added.
fn own_collections_first(found: &mut Vec<Collection>, own: &[&Collection], names: &std::collections::HashSet<String>,
    kind: &str, term: &str) {
    let mut listed: std::collections::HashSet<_> = found.iter().map(|item| (fold(&item.name), fold(&item.artist))).collect();
    let added: Vec<Collection> = own.iter()
        .filter(|item| item.kind.ends_with(kind) && strength(&item.name, &item.artist, term) >= TYPO
            && listed.insert((fold(&item.name), fold(&item.artist))))
        .take(OWN_ADDED)
        .map(|&item| item.clone())
        .collect();
    found.extend(added);
    found.sort_by_cached_key(|item| {
        let how = strength(&item.name, &item.artist, term);
        let mine = how > 0 && names.contains(&fold(&item.name));
        match (how == EXACT, mine) {
            (true, true) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (false, false) => 3,
        }
    });
}

fn personalize(groups: &mut Vec<Group>, own: &Own, term: &str, with_top: bool) {
    let term = fold(term);
    let artists: std::collections::HashSet<String> = own.songs.iter().map(|track| fold(&track.artist))
        .chain(own.collections.iter().filter(|item| item.kind.ends_with("artists")).map(|item| fold(&item.name)))
        .collect();
    let albums: std::collections::HashSet<String> = own.songs.iter().map(|track| fold(&track.album))
        .chain(own.collections.iter().filter(|item| item.kind.ends_with("albums")).map(|item| fold(&item.name)))
        .collect();
    let mut artist = None;
    let mut song = None;
    for group in groups.iter_mut() {
        match group.title.as_str() {
            "Песни" => {
                own_songs_first(&mut group.tracks, &own.songs, &term);
                song = group.tracks.first().cloned();
            }
            "Артисты" => {
                own_collections_first(&mut group.collections, &own.collections, &artists, "artists", &term);
                artist = group.collections.first()
                    .filter(|item| fold(&item.name) == term && artists.contains(&term))
                    .cloned();
            }
            "Альбомы" => own_collections_first(&mut group.collections, &own.collections, &albums, "albums", &term),
            _ => {}
        }
    }
    if !with_top {
        return;
    }
    let top = groups.iter().position(|group| group.title == TOP_RESULT);
    // How well Apple's own top result answers, and whether it is the listener's.
    let (how, mine) = top.map(|at| &groups[at]).map_or((0, false), |group| {
        if let Some(track) = group.tracks.first() {
            (strength(&track.title, &track.artist, &term),
                own.songs.iter().any(|known| fold(&known.title) == fold(&track.title) && fold(&known.artist) == fold(&track.artist)))
        } else if let Some(item) = group.collections.first() {
            (strength(&item.name, &item.artist, &term),
                artists.contains(&fold(&item.name)) || albums.contains(&fold(&item.name)))
        } else {
            (0, false)
        }
    });
    let song = song.filter(|track| {
        let known = own.songs.iter().any(|own| fold(&own.title) == fold(&track.title) && fold(&own.artist) == fold(&track.artist));
        let found = strength(&track.title, &track.artist, &term);
        known && (found == EXACT && !(how == EXACT && mine)
            || how < EXACT && (found == PREFIX && term.chars().count() >= 3
                || found == WORDS && term.split_whitespace().count() >= 2))
    });
    let better = match (artist, song) {
        (Some(artist), _) => Group { title: TOP_RESULT.into(), tracks: Vec::new(), collections: vec![artist] },
        (None, Some(song)) => Group { title: TOP_RESULT.into(), tracks: vec![song], collections: Vec::new() },
        (None, None) => return,
    };
    match top {
        Some(at) => groups[at] = better,
        None => groups.insert(0, better),
    }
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

    fn song(id: &str, title: &str, artist: &str) -> Track {
        Track { id: id.into(), title: title.into(), artist: artist.into(), ..Track::default() }
    }

    #[test]
    fn the_listeners_songs_come_first_when_they_match() {
        let mut found = vec![song("1", "Home", "A"), song("2", "Homesick", "A"), song("3", "Other", "A")];
        let own = [song("3", "Other", "A"), song("2", "Homesick", "A")];
        own_songs_first(&mut found, &own.iter().collect::<Vec<_>>(), "home");
        let ids: Vec<&str> = found.iter().map(|track| track.id.as_str()).collect();
        assert_eq!(ids, ["2", "1", "3"]);
    }

    #[test]
    fn marks_and_small_slips_do_not_matter() {
        assert_eq!(strength("Żółty liść", "A", &fold("zolty lisc")), EXACT);
        assert_eq!(strength("Concorde", "Black Country, New Road", &fold("concrde")), TYPO);
        assert_eq!(strength("Cat", "A", "car"), 0);
    }

    #[test]
    fn the_listeners_artist_or_song_becomes_the_top_result() {
        let artist = |name: &str| Collection { kind: "artists".into(), name: name.into(), ..Collection::default() };
        let groups = || vec![
            Group { title: TOP_RESULT.into(), tracks: vec![song("9", "Foxtails Fall", "B")], collections: Vec::new() },
            Group { title: "Песни".into(), tracks: vec![song("9", "Foxtails Fall", "B")], collections: Vec::new() },
            Group { title: "Артисты".into(), tracks: Vec::new(), collections: vec![artist("Foxtail"), artist("foxtails")] },
        ];
        let kept = song("1", "ego death", "foxtails");
        let own = Own { songs: vec![&kept], collections: Vec::new() };
        let mut found = groups();
        personalize(&mut found, &own, "foxtails", true);
        assert_eq!(found[0].collections[0].name, "foxtails");
        assert_eq!(found[2].collections[0].name, "foxtails");
        let mut found = groups();
        personalize(&mut found, &own, "ego death", true);
        assert_eq!(found[0].tracks[0].id, "1");
    }
}
