//! Catalog lookups for the statistics and the Daily Mixes.

use super::{Catalog, Envelope, Mapped, Track, ViewQuery};

impl Catalog {
    /// The library's songs: the saved copy, or loaded now.
    pub(crate) async fn own_songs(&self) -> Vec<Track> {
        let page = match self.cached_page(&ViewQuery::LibrarySongs).await {
            Some(page) => Some(page),
            None => self.library_songs().await.ok(),
        };
        page.iter().flat_map(|page| &page.groups).flat_map(|group| &group.tracks).cloned().collect()
    }

    async fn first(&self, term: &str, kind: &str) -> Option<super::Resource> {
        let mut page: Mapped<Envelope> = self
            .get(&["catalog", &self.store, "search"], &[("term", term), ("types", kind), ("limit", "5")])
            .await.ok()?;
        let found = page.results.remove(kind)?.data;
        found.into_iter().next()
    }

    /// The catalog's song of this name by this artist.
    pub(crate) async fn find_song(&self, artist: &str, title: &str) -> Option<Track> {
        let track = self.first(&format!("{artist} {title}"), "songs").await?.track(&self.store)?;
        let same = |a: &str, b: &str| {
            let (a, b) = (a.to_lowercase(), b.to_lowercase());
            !b.is_empty() && (a.contains(&b) || b.contains(&a))
        };
        (same(&track.title, title) && same(&track.artist, artist)).then_some(track)
    }

    pub(crate) async fn artist_art(&self, name: &str) -> Option<String> {
        let found = self.first(name, "artists").await?;
        let art = found.attributes.artwork.as_ref()?;
        found.attributes.name.eq_ignore_ascii_case(name).then(|| super::artwork_template(&art.url)).flatten()
    }
}
