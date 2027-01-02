//! Gathers what the statistics page and the Daily Mixes show.

use super::*;
pub use super::lastfm::Refusal;
use crate::catalog::Catalog;

/// What the player knows when it asks.
#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub account: Option<Account>,
    pub log: Vec<Play>,
    pub offset: i32,
    pub now: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Week {
    pub start: i64,
    pub summary: Summary,
    pub plays: u32,
}

/// The week compared with the people the account follows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// The listener's place by minutes, from 1, among `size`.
    pub place: usize,
    pub size: usize,
    pub artists: Vec<Top>,
    pub songs: Vec<Top>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// The account the history came from; `None` when it is the app's own log.
    pub user: Option<String>,
    /// A linked account did not answer.
    pub unreachable: Option<Refusal>,
    pub offset: i32,
    pub week: Week,
    pub month: Summary,
    /// The four weeks before this one, the latest first.
    pub earlier: Vec<Week>,
    pub group: Option<Group>,
    pub library: Vec<Track>,
    /// What the smart lists go by: the history, with the app's own log for what was skipped.
    pub history: Vec<Play>,
}

const WEEK: i64 = 7 * DAY;

struct History {
    plays: Vec<Play>,
    user: Option<String>,
    unreachable: Option<Refusal>,
}

fn client() -> Option<reqwest::Client> {
    crate::catalog::http_client().ok()
}

/// The Last.fm history when there is one to read, otherwise the app's own.
async fn history(ask: &Ask, library: &[Track], from: i64) -> History {
    let mut unreachable = None;
    let mut found = None;
    if let Some(account) = &ask.account && let Some(client) = client() {
        let (history, lengths) = tokio::join!(
            lastfm::history(&client, account, &account.user, from, 15),
            lastfm::lengths(&client, account),
        );
        match history {
            Ok((mut plays, _)) => {
                let key = |artist: &str, title: &str| (artist.to_lowercase(), title.to_lowercase());
                let known: HashMap<_, _> = library.iter().map(|track| (key(&track.artist, &track.title), track)).collect();
                let logged: HashMap<_, _> = ask.log.iter().map(|play| (key(&play.artist, &play.title), play)).collect();
                for play in &mut plays {
                    let at = key(&play.artist, &play.title);
                    play.duration = lengths.get(&at).copied().unwrap_or(0);
                    if let Some(track) = known.get(&at) {
                        play.art = track.art.clone();
                        play.duration = track.duration;
                        play.id = track.id.clone();
                        play.store = track.store.clone();
                    } else if let Some(own) = logged.get(&at) {
                        play.art = own.art.clone();
                        play.duration = own.duration;
                        play.id = own.id.clone();
                        play.store = own.store.clone();
                    }
                }
                found = Some(plays);
            }
            Err(refusal) => unreachable = Some(refusal),
        }
    }
    match found {
        Some(plays) => History { plays, user: ask.account.as_ref().map(|account| account.user.clone()), unreachable },
        None => History { plays: ask.log.clone(), user: None, unreachable },
    }
}

/// Finds covers, and for songs something to play, for what is shown.
async fn illustrate(catalog: Option<&Catalog>, library: &[Track], tops: &mut [Top], songs: bool, artists: bool) {
    let Some(catalog) = catalog else { return };
    for top in tops {
        if songs {
            top.track = match library.iter().find(|track| track.title.eq_ignore_ascii_case(&top.name)
                && track.artist.eq_ignore_ascii_case(&top.artist))
            {
                Some(track) => Some(track.clone()),
                None => catalog.find_song(&top.artist, &top.name).await,
            };
            if let Some(track) = &top.track {
                top.art = track.art.clone();
            }
        } else if artists {
            top.art = catalog.artist_art(&top.name).await.or_else(|| top.art.take());
        } else if top.art.is_none() {
            top.art = catalog.find_song(&top.artist, &top.name).await.and_then(|track| track.art);
        }
    }
}

/// What the people followed played this week, beside the listener.
async fn group(account: &Account, mine: &[Play], from: i64, own_minutes: u64) -> Option<Group> {
    let client = client()?;
    let people = lastfm::followed(&client, account).await;
    if people.is_empty() {
        return None;
    }
    let mut theirs: Vec<(String, Vec<Play>, u64)> = Vec::new();
    // A few at a time: Last.fm limits how often it is asked.
    for some in people.chunks(4) {
        let one = async |at: usize| {
            let name = some.get(at)?;
            let (plays, total) = lastfm::history(&client, account, name, from, 1).await.ok()?;
            Some((name.clone(), plays, total))
        };
        let (a, b, c, d) = tokio::join!(one(0), one(1), one(2), one(3));
        theirs.extend([a, b, c, d].into_iter().flatten());
    }
    Some(compare(&account.user, mine, &theirs, from, own_minutes))
}

fn compare(user: &str, mine: &[Play], theirs: &[(String, Vec<Play>, u64)], from: i64, own_minutes: u64) -> Group {
    // Their lengths are unknown, so every play is taken as a usual one.
    let minutes = |total: u64| total * USUAL_LENGTH / 60_000;
    let place = 1 + theirs.iter().filter(|(_, _, total)| minutes(*total) > own_minutes).count();
    let everyone = || std::iter::once((user, mine)).chain(theirs.iter().map(|(name, plays, _)| (name.as_str(), plays.as_slice())));
    // Ranked by how many people listen, then by how often.
    let popular = |song: bool| {
        let mut counted: HashMap<(String, String), Top> = HashMap::new();
        for (name, plays) in everyone() {
            for play in plays.iter().filter(|play| !play.skipped && play.at >= from) {
                let (what, by) = if song { (&play.title, play.artist.as_str()) } else { (&play.artist, "") };
                let top = counted.entry((what.to_lowercase(), by.to_lowercase())).or_default();
                top.name = what.clone();
                top.artist = by.to_owned();
                top.plays += 1;
                if !top.people.iter().any(|person| person == name) {
                    top.people.push(name.to_owned());
                }
            }
        }
        let mut all: Vec<Top> = counted.into_values().filter(|top| !top.name.is_empty()).collect();
        all.sort_by(|a, b| (b.people.len(), b.plays).cmp(&(a.people.len(), a.plays)).then_with(|| a.name.cmp(&b.name)));
        all.truncate(LISTED);
        all
    };
    Group { place, size: theirs.len() + 1, artists: popular(false), songs: popular(true) }
}

pub async fn report(catalog: Option<&Catalog>, ask: Ask) -> Report {
    let library = match catalog {
        Some(catalog) => catalog.own_songs().await,
        None => Vec::new(),
    };
    let this_week = week_start(ask.now, ask.offset);
    let month = month_start(ask.now, ask.offset);
    let history = history(&ask, &library, (this_week - 4 * WEEK).min(month).min(ask.now - 60 * DAY)).await;
    let end = ask.now + DAY;
    let week_of = |start: i64, end: i64| Week {
        start,
        summary: summary(&history.plays, start, end),
        plays: u32::try_from(history.plays.iter().filter(|play| !play.skipped && play.at >= start && play.at < end).count())
            .unwrap_or(u32::MAX),
    };
    let mut week = week_of(this_week, end);
    let mut month = summary(&history.plays, month, end);
    let mut earlier: Vec<Week> = (1..=4).map(|back| week_of(this_week - back * WEEK, this_week - (back - 1) * WEEK))
        .filter(|week| week.plays > 0)
        .collect();
    let mut group = match ask.account.as_ref().filter(|_| history.user.is_some()) {
        Some(account) => group(account, &history.plays, this_week, week.summary.minutes).await,
        None => None,
    };
    illustrate(catalog, &library, week.summary.artists.get_mut(..1).unwrap_or_default(), false, true).await;
    illustrate(catalog, &library, week.summary.songs.get_mut(..1).unwrap_or_default(), true, false).await;
    illustrate(catalog, &library, month.artists.get_mut(..1).unwrap_or_default(), false, true).await;
    illustrate(catalog, &library, month.albums.get_mut(..1).unwrap_or_default(), false, false).await;
    for week in &mut earlier {
        illustrate(catalog, &library, week.summary.songs.get_mut(..1).unwrap_or_default(), true, false).await;
    }
    if let Some(group) = &mut group {
        let shown_artists = group.artists.len().min(3);
        illustrate(catalog, &library, &mut group.artists[..shown_artists], false, true).await;
        let shown_songs = group.songs.len().min(3);
        illustrate(catalog, &library, &mut group.songs[..shown_songs], true, false).await;
    }
    let mut plays = history.plays;
    if history.user.is_some() {
        plays.extend(ask.log);
    }
    Report { user: history.user, unreachable: history.unreachable, offset: ask.offset, week, month, earlier, group, library, history: plays }
}

/// Artists considered for the mixes, and songs in one of them.
const ARTISTS: usize = 30;
const SONGS: usize = 30;

/// Up to five mixes, each half songs already played and half new ones like them.
pub async fn mixes(catalog: &Catalog, ask: Ask) -> Vec<Mix> {
    use rand::seq::SliceRandom;
    let library = catalog.own_songs().await;
    let history = history(&ask, &library, ask.now - 45 * DAY).await;
    let mut plays: HashMap<String, (String, u32)> = HashMap::new();
    for play in history.plays.iter().filter(|play| !play.skipped && !play.artist.is_empty()) {
        let entry = plays.entry(play.artist.to_lowercase()).or_insert_with(|| (play.artist.clone(), 0));
        entry.1 += 1;
    }
    let mut top: Vec<(String, u32)> = plays.into_values().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(ARTISTS);
    let client = client();
    let mut artists = Vec::new();
    for (name, plays) in top {
        let mut tags = match (&ask.account, &client) {
            (Some(account), Some(client)) => lastfm::tags(client, account, &name).await,
            _ => Vec::new(),
        };
        // Without Last.fm, Apple Music's own word for the artist's songs.
        if tags.is_empty() {
            tags = library.iter()
                .find(|track| track.artist.eq_ignore_ascii_case(&name) && !track.genre.is_empty())
                .map(|track| vec![(track.genre.clone(), 100)])
                .unwrap_or_default();
        }
        artists.push(Tagged { name, plays, tags });
    }
    let mut mixes = Vec::new();
    for group in groups(&artists) {
        let mine = |artist: &str| group.iter().any(|&at| artists[at].name.eq_ignore_ascii_case(artist));
        let mut known: Vec<Track> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut unplaced = Vec::new();
        for play in history.plays.iter().filter(|play| !play.skipped && mine(&play.artist)) {
            if !seen.insert((play.artist.to_lowercase(), play.title.to_lowercase())) {
                continue;
            }
            match library.iter().find(|track| same_song(play, track)) {
                Some(track) => known.push(track.clone()),
                None => unplaced.push(play),
            }
        }
        for play in unplaced {
            if known.len() >= SONGS {
                break;
            }
            if let Some(track) = catalog.find_song(&play.artist, &play.title).await {
                known.push(track);
            }
        }
        known.extend(library.iter().filter(|track| mine(&track.artist)
            && seen.insert((track.artist.to_lowercase(), track.title.to_lowercase()))).cloned());
        known.retain(Track::playable);
        known.shuffle(&mut rand::rng());
        let seeds: Vec<Track> = known.iter().filter(|track| track.in_catalog()).take(3).cloned().collect();
        let mut fresh = catalog.similar_to_all(&seeds).await.unwrap_or_default();
        fresh.retain(|track| !seen.contains(&(track.artist.to_lowercase(), track.title.to_lowercase())));
        let tracks = interleave(known, fresh);
        if tracks.len() >= 5 {
            let names = group.iter().take(3).map(|&at| artists[at].name.clone()).collect();
            mixes.push(Mix { tracks, artists: names });
        }
    }
    mixes
}

/// Turn about, up to the length of a mix; what one side lacks the other fills.
fn interleave(known: Vec<Track>, fresh: Vec<Track>) -> Vec<Track> {
    let (mut known, mut fresh) = (known.into_iter(), fresh.into_iter());
    let mut seen = std::collections::HashSet::new();
    let mut mixed = Vec::new();
    loop {
        let pair = [known.next(), fresh.next()];
        if pair.iter().all(Option::is_none) {
            return mixed;
        }
        for track in pair.into_iter().flatten() {
            if mixed.len() < SONGS && seen.insert(track.id.clone()) {
                mixed.push(track);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listener_is_placed_among_the_people_followed() {
        let play = |artist: &str| Play { at: 10, artist: artist.into(), title: "t".into(), ..Play::default() };
        let theirs = [
            ("busy".to_owned(), vec![play("Shared"), play("Own")], 100),
            ("quiet".to_owned(), vec![play("Shared")], 1),
        ];
        let group = compare("me", &[play("Mine"), play("Mine"), play("Mine")], &theirs, 0, 20);
        assert_eq!((group.place, group.size), (2, 3));
        assert_eq!(group.artists[0].name, "Shared");
        assert_eq!(group.artists[0].people, ["busy", "quiet"]);
    }
}
