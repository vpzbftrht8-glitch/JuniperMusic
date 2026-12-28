//! What the artists of the listener's library put out lately.

use super::*;

/// How long a release counts as new.
const RECENT_DAYS: i64 = 90;
/// Artists asked about in one request, and in all. A bigger library is sampled.
const PER_REQUEST: usize = 25;
const MAX_ARTISTS: usize = 150;
const SHOWN: usize = 20;

impl Catalog {
    pub(super) async fn new_releases(&self) -> Vec<Collection> {
        use rand::seq::SliceRandom;
        let path = ["me", "library", "artists"];
        let Ok(artists) = self.paged(&path, &[("limit", "100"), ("include", "catalog")]).await else {
            return Vec::new();
        };
        let mut ids: Vec<&str> = artists.iter()
            .filter_map(|artist| Some(artist.relationships.get("catalog")?.data.first()?.id.as_str()))
            .collect();
        ids.shuffle(&mut rand::rng());
        ids.truncate(MAX_ARTISTS);
        let mut found = Vec::new();
        let mut chunks = ids.chunks(PER_REQUEST);
        loop {
            let (first, second, third) = (chunks.next(), chunks.next(), chunks.next());
            if first.is_none() {
                break;
            }
            let (first, second, third) = tokio::join!(
                self.latest_of(first), self.latest_of(second), self.latest_of(third),
            );
            found.extend(first.into_iter().chain(second).chain(third));
        }
        let today = time::OffsetDateTime::now_utc().date();
        let oldest = today.saturating_sub(time::Duration::days(RECENT_DAYS));
        newest(found, &oldest.to_string(), &today.to_string())
    }

    /// The latest release of each of these artists.
    async fn latest_of(&self, ids: Option<&[&str]>) -> Vec<Collection> {
        let Some(ids) = ids else { return Vec::new() };
        let ids = ids.join(",");
        let path = ["catalog", self.store.as_str(), "artists"];
        let Ok(mut page) = self.get::<Envelope>(&path, &[("ids", &ids), ("views", "latest-release")]).await else {
            return Vec::new();
        };
        page.data.iter_mut()
            .filter_map(|artist| artist.views.remove("latest-release"))
            .flat_map(|view| view.data)
            .filter_map(|release| release.collection(&self.store))
            .collect()
    }
}

/// The releases dated from `oldest` to `today` (`YYYY-MM-DD`), newest first, each once.
fn newest(mut releases: Vec<Collection>, oldest: &str, today: &str) -> Vec<Collection> {
    releases.retain(|release| release.release_date.as_str() >= oldest && release.release_date.as_str() <= today);
    releases.sort_by(|a, b| b.release_date.cmp(&a.release_date));
    let mut seen = std::collections::HashSet::new();
    releases.retain(|release| seen.insert(release.id.clone()));
    releases.truncate(SHOWN);
    releases
}
