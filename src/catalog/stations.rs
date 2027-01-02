//! Radio: live, personal and song stations, and Smart Wave.

use super::*;

impl Catalog {
    /// Live broadcasts, the listener's personal station and recently played stations.
    pub(super) async fn radio(&self) -> Result<Vec<Group>, ApiError> {
        let path = ["catalog", self.store.as_str(), "stations"];
        let (live, personal, recent) = tokio::join!(
            self.get::<Envelope>(&path, &[("filter[featured]", "apple-music-live-radio")]),
            self.get::<Envelope>(&path, &[("filter[identity]", "personal")]),
            self.get::<Envelope>(&["me", "recent", "radio-stations"], &[("limit", "20")]),
        );
        if let (Err(error), Err(_), Err(_)) = (&live, &personal, &recent) {
            return Err(*error);
        }
        let data = |result: Result<Envelope, ApiError>| result.map_or_else(|_| Vec::new(), |page| page.data);
        Ok(station_groups(data(live), data(personal), data(recent), &self.store))
    }

    pub async fn wave_tracks(
        &self, mode: crate::model::WaveMode, seeds: &[Track], recent: &[String], blocked: &[crate::model::BlockedArtist],
    ) -> Result<Vec<Track>, ApiError> {
        use crate::model::WaveMode;
        use rand::seq::SliceRandom;
        let Some(seed) = seeds.first() else { return Ok(Vec::new()) };
        // Apple's own station of the song picks far closer to it than charts do.
        if mode != WaveMode::Library
            && let Some(mut similar) = self.similar_to_all(seeds).await
        {
            if mode == WaveMode::Discovery
                && let Some(page) = self.cached_page(&ViewQuery::LibrarySongs).await
            {
                similar.retain(|track| !page.groups.iter().flat_map(|group| &group.tracks).any(|owned| owned.id == track.id));
            }
            similar.retain(|track| !seeds.iter().any(|seed| seed.id == track.id) && !recent.contains(&track.id)
                && !crate::model::track_blocked(blocked, track));
            if !similar.is_empty() {
                return Ok(similar);
            }
        }
        let library = async {
            if let Some(page) = self.cached_page(&ViewQuery::LibrarySongs).await {
                Ok(page)
            } else {
                self.library_songs().await
            }
        };
        let mut tracks = if mode == WaveMode::Library {
            library.await?.groups.iter().flat_map(|group| &group.tracks).cloned().collect::<Vec<_>>()
        } else {
            let query = ["catalog", self.store.as_str(), "charts"];
            let charts = self.get::<Mapped<Vec<Chart>>>(&query, &[("types", "songs"), ("limit", "40")]);
            let recommendations = self.recommendations();
            let (charts, recommendations) = tokio::join!(charts, recommendations);
            let mut candidates = recommendations.unwrap_or_default();
            let picks: Vec<_> = candidates.iter().flat_map(|group| &group.collections)
                .filter(|item| matches!(item.kind.as_str(), "playlists" | "albums"))
                .take(2).cloned().collect();
            let load = |pick: Option<Collection>| {
                async move {
                    if let Some(item) = pick
                        && let Ok(page) = self.get::<Envelope>(
                            &["catalog", &item.store, &item.kind, &item.id, "tracks"], &[("limit", "25")],
                        ).await
                    {
                        return Some(Group::resources(String::new(), page.data, &self.store));
                    }
                    None
                }
            };
            let (first, second) = tokio::join!(load(picks.first().cloned()), load(picks.get(1).cloned()));
            candidates.extend(first);
            candidates.extend(second);
            if let Ok(mut charts) = charts {
                for chart in charts.results.remove("songs").unwrap_or_default() {
                    candidates.push(Group::resources(chart.name, chart.data, &self.store));
                }
            }
            let library = if mode == WaveMode::Discovery {
                Some(library.await?)
            } else { None };
            let owned: std::collections::HashSet<_> = library.iter().flat_map(|page| &page.groups)
                .flat_map(|group| &group.tracks).map(|track| track.id.as_str()).collect();
            candidates.into_iter().flat_map(|group| group.tracks).filter(|track| !owned.contains(track.id.as_str())).collect()
        };
        let mut seen = std::collections::HashSet::new();
        tracks.retain(|track| track.in_catalog() && track.id != seed.id && !crate::model::track_blocked(blocked, track)
            && seen.insert(track.id.clone()));
        if tracks.iter().any(|track| !recent.contains(&track.id)) {
            tracks.retain(|track| !recent.contains(&track.id));
        }
        tracks.shuffle(&mut rand::rng());
        if !seed.genre.is_empty() {
            tracks.sort_by_key(|track| track.genre != seed.genre && track.artist != seed.artist);
        }
        tracks.truncate(20);
        Ok(tracks)
    }

    /// The stations of all the seeds, mixed. One that fails or is slow is left out.
    pub(crate) async fn similar_to_all(&self, seeds: &[Track]) -> Option<Vec<Track>> {
        let one = async |at: usize| match seeds.get(at) {
            Some(seed) => tokio::time::timeout(Duration::from_secs(5), self.similar_tracks(seed))
                .await.ok().and_then(Result::ok).unwrap_or_default(),
            None => Vec::new(),
        };
        let (first, second, third) = tokio::join!(one(0), one(1), one(2));
        let mixed = mix(vec![first, second, third]);
        (!mixed.is_empty()).then_some(mixed)
    }

    /// Songs of the station Apple Music builds from `seed`.
    async fn similar_tracks(&self, seed: &Track) -> Result<Vec<Track>, ApiError> {
        if !seed.in_catalog() {
            return Err(ApiError::Region);
        }
        let store = if valid_store(&seed.store) { seed.store.as_str() } else { self.store.as_str() };
        let found: Envelope = self.get(&["catalog", store, "songs", &seed.id, "station"], &[]).await?;
        let station = found.data.first().map(|item| item.id.clone())
            .filter(|id| crate::radio::Station::valid_id(id))
            .ok_or(ApiError::Invalid)?;
        let url = endpoint(&["me", "stations", "next-tracks", &station])?;
        let page: Envelope = decode(self.request(Method::POST, url, &[("limit", "10")]).await?).await?;
        Ok(station_songs(page, store))
    }

    /// The next songs of a song-sequence station (a personal, artist or genre station), as the
    /// Apple Music web player asks for them: `POST me/stations/next-tracks/{id}`. Every call
    /// continues the station where the previous one stopped.
    pub async fn station_tracks(&self, station: &crate::radio::Station) -> Result<Vec<Track>, ApiError> {
        if !station.playable() {
            return Err(ApiError::Invalid);
        }
        let store = if valid_store(&station.store) { station.store.as_str() } else { self.store.as_str() };
        let url = endpoint(&["me", "stations", "next-tracks", &station.id])?;
        let page: Envelope = decode(self.request(Method::POST, url, &[("limit", "10")]).await?).await?;
        Ok(station_songs(page, store))
    }
}

/// What more than one list names comes first, then the lists take turns.
fn mix(lists: Vec<Vec<Track>>) -> Vec<Track> {
    let mut named: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for track in lists.iter().flatten() {
        *named.entry(track.id.as_str()).or_default() += 1;
    }
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut seen = std::collections::HashSet::new();
    let mut mixed: Vec<Track> = (0..longest)
        .flat_map(|at| lists.iter().filter_map(move |list| list.get(at)))
        .filter(|track| seen.insert(track.id.as_str()))
        .cloned()
        .collect();
    mixed.sort_by_key(|track| std::cmp::Reverse(named.get(track.id.as_str()).copied().unwrap_or(0)));
    mixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn songs_named_by_several_stations_lead_and_the_rest_take_turns() {
        let list = |ids: &[&str]| ids.iter().map(|id| Track { id: (*id).into(), ..Track::default() }).collect();
        let mixed = mix(vec![list(&["1", "2", "3"]), list(&["4", "3"]), list(&["5"])]);
        assert_eq!(mixed.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(), ["3", "1", "4", "5", "2"]);
    }
}

/// Radio page groups; a station appears once, in the first group that lists it.
pub(super) fn station_groups(live: Vec<Resource>, personal: Vec<Resource>, recent: Vec<Resource>, store: &str) -> Vec<Group> {
    let mut seen = std::collections::HashSet::new();
    [
        (crate::radio::LIVE_GROUP, live),
        (crate::radio::PERSONAL_GROUP, personal),
        (crate::radio::RECENT_GROUP, recent),
    ]
    .into_iter()
    .map(|(title, data)| Group {
        title: title.into(),
        tracks: Vec::new(),
        collections: data
            .iter()
            .filter_map(|item| item.station(store))
            .filter(|station| seen.insert(station.id.clone()))
            .map(|station| station.collection())
            .collect(),
    })
    .filter(|group| !group.collections.is_empty())
    .collect()
}

/// The playable songs of a station response, in its order and without repeats.
pub(super) fn station_songs(page: Envelope, store: &str) -> Vec<Track> {
    let mut seen = std::collections::HashSet::new();
    page.data
        .iter()
        .filter_map(|item| item.track(store))
        .filter(|track| track.in_catalog() && seen.insert(track.id.clone()))
        .collect()
}
