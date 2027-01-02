//! What was listened to: the app's own log, or the Last.fm history when an account is linked,
//! and everything counted from it: weeks, months, smart lists and the Daily Mixes.

mod lastfm;
pub(crate) mod report;

use crate::model::Track;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};

/// Plays the app keeps itself.
const KEPT: usize = 6000;
const DAY: i64 = 86_400;
/// For a song whose length nobody told.
const USUAL_LENGTH: u64 = 210_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Play {
    /// Unix seconds.
    pub at: i64,
    pub artist: String,
    pub title: String,
    pub album: String,
    /// Milliseconds, 0 when unknown.
    pub duration: u64,
    pub art: Option<String>,
    /// Catalog ID and storefront, when the app played it itself.
    pub id: String,
    pub store: String,
    pub skipped: bool,
}

impl Play {
    pub fn of(track: &Track, at: i64) -> Self {
        Self {
            at, artist: track.artist.clone(), title: track.title.clone(), album: track.album.clone(),
            duration: track.duration, art: track.art.clone(), id: track.id.clone(), store: track.store.clone(), skipped: false,
        }
    }
}

/// A linked Last.fm account, as the scrobbling extension keeps it. Only public reads are made.
#[derive(Clone, PartialEq)]
pub struct Account {
    pub user: String,
    pub key: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Account").field("user", &self.user).finish_non_exhaustive()
    }
}

#[derive(Default)]
pub struct Log {
    plays: Vec<Play>,
    file: Option<std::path::PathBuf>,
}

impl Log {
    pub fn load(file: Option<std::path::PathBuf>) -> Self {
        let plays = file.as_deref()
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        Self { plays, file }
    }

    pub fn plays(&self) -> &[Play] {
        &self.plays
    }

    pub fn add(&mut self, play: Play) {
        self.plays.push(play);
        if self.plays.len() > KEPT {
            self.plays.drain(..self.plays.len() - KEPT);
        }
        self.save();
    }

    /// The song that plays was left early.
    pub fn skip(&mut self, id: &str) {
        if let Some(last) = self.plays.last_mut().filter(|play| play.id == id && !play.skipped) {
            last.skipped = true;
            self.save();
        }
    }

    fn save(&self) {
        let Some(file) = self.file.clone() else { return };
        let Ok(json) = serde_json::to_vec(&self.plays) else { return };
        std::thread::spawn(move || write(&file, &json));
    }
}

/// Replaces a file whole, so that closing the app midway cannot leave half of it.
pub(crate) fn write(file: &Path, bytes: &[u8]) {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|poison| poison.into_inner());
    let partial = file.with_extension("tmp");
    if std::fs::write(&partial, bytes).and_then(|()| std::fs::rename(&partial, file)).is_err() {
        crate::journal::warn("listening", "could not save the listening history".to_owned());
    }
}

/// Something counted: an artist, a song or an album.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Top {
    pub name: String,
    pub artist: String,
    pub plays: u32,
    pub minutes: u64,
    pub art: Option<String>,
    /// To play it, when it is a song the app can find.
    pub track: Option<Track>,
    /// For what a group listens to: who does.
    pub people: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub minutes: u64,
    pub artists: Vec<Top>,
    pub songs: Vec<Top>,
    pub albums: Vec<Top>,
}

const LISTED: usize = 5;

#[derive(Default)]
struct Count {
    top: Top,
    milliseconds: u64,
}

fn ranked(counts: HashMap<String, Count>) -> Vec<Top> {
    let mut all: Vec<Top> = counts.into_values()
        .map(|count| Top { minutes: count.milliseconds / 60_000, ..count.top })
        .collect();
    all.sort_by(|a, b| (b.plays, b.minutes).cmp(&(a.plays, a.minutes)).then_with(|| a.name.cmp(&b.name)));
    all.truncate(LISTED);
    all
}

/// What was played from `from` up to `to`. A skipped song counts for nothing.
pub fn summary(plays: &[Play], from: i64, to: i64) -> Summary {
    let mut milliseconds = 0;
    let [mut artists, mut songs, mut albums] = [const { None::<HashMap<String, Count>> }; 3].map(Option::unwrap_or_default);
    for play in plays.iter().filter(|play| !play.skipped && play.at >= from && play.at < to) {
        let length = if play.duration == 0 { USUAL_LENGTH } else { play.duration };
        milliseconds += length;
        let add = |counts: &mut HashMap<String, Count>, name: &str, artist: &str| {
            if name.is_empty() {
                return;
            }
            let count = counts.entry(format!("{}\n{}", name.to_lowercase(), artist.to_lowercase())).or_default();
            count.top.name = name.to_owned();
            count.top.artist = artist.to_owned();
            count.top.plays += 1;
            count.top.art = count.top.art.take().or_else(|| play.art.clone());
            count.milliseconds += length;
        };
        add(&mut artists, &play.artist, "");
        add(&mut songs, &play.title, &play.artist);
        add(&mut albums, &play.album, &play.artist);
    }
    Summary { minutes: milliseconds / 60_000, artists: ranked(artists), songs: ranked(songs), albums: ranked(albums) }
}

/// Monday 00:00 of the week of `at`, for a clock `offset` seconds ahead of UTC.
pub fn week_start(at: i64, offset: i32) -> i64 {
    let day = (at + i64::from(offset)).div_euclid(DAY);
    // 1 January 1970 was a Thursday.
    (day - (day + 3).rem_euclid(7)) * DAY - i64::from(offset)
}

pub fn month_start(at: i64, offset: i32) -> i64 {
    let local = time::OffsetDateTime::from_unix_timestamp(at + i64::from(offset)).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    at - (i64::from(local.day()) - 1) * DAY - i64::from(local.hour()) * 3600 - i64::from(local.minute()) * 60
        - i64::from(local.second())
}

/// Day and month, as both languages write them.
pub fn short_date(at: i64, offset: i32) -> String {
    let local = time::OffsetDateTime::from_unix_timestamp(at + i64::from(offset)).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!("{}.{:02}", local.day(), u8::from(local.month()))
}

pub fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

pub fn local_offset() -> i32 {
    time::UtcOffset::current_local_offset().map_or(0, time::UtcOffset::whole_seconds)
}

/// The numbers a listener may set for the smart lists.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub days: u16,
    pub skips: u16,
    pub limit: u16,
}

impl Default for Rules {
    fn default() -> Self {
        Self { days: 30, skips: 2, limit: 50 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Smart {
    Forgotten,
    Added,
    Skipped,
}

fn same_song(play: &Play, track: &Track) -> bool {
    play.title.eq_ignore_ascii_case(&track.title) && play.artist.eq_ignore_ascii_case(&track.artist)
}

/// A smart list made of the library, by what the history says of each song.
pub fn smart(list: Smart, rules: Rules, library: &[Track], history: &[Play], now: i64) -> Vec<Track> {
    let cutoff = now - i64::from(rules.days) * DAY;
    let added = |track: &Track| track.date_added.unwrap_or_default();
    let mut heard: HashMap<(String, String), (i64, u16)> = HashMap::new();
    for play in history {
        let entry = heard.entry((play.title.to_lowercase(), play.artist.to_lowercase())).or_default();
        if play.skipped {
            entry.1 = entry.1.saturating_add(1);
        } else {
            entry.0 = entry.0.max(play.at);
        }
    }
    let of = |track: &Track| heard.get(&(track.title.to_lowercase(), track.artist.to_lowercase())).copied().unwrap_or_default();
    let mut songs: Vec<&Track> = library.iter().filter(|track| track.playable() && match list {
        Smart::Forgotten => of(track).0 < cutoff && i64::from(added(track)) < cutoff,
        Smart::Added => i64::from(added(track)) >= cutoff,
        Smart::Skipped => of(track).1 >= rules.skips,
    }).collect();
    match list {
        Smart::Forgotten => songs.sort_by_key(|track| (of(track).0, added(track))),
        Smart::Added => songs.sort_by_key(|track| std::cmp::Reverse(added(track))),
        Smart::Skipped => songs.sort_by_key(|track| std::cmp::Reverse(of(track).1)),
    }
    songs.into_iter().take(usize::from(rules.limit)).cloned().collect()
}

/// An artist with how much they are played and the tags listeners gave them.
#[derive(Clone, Debug, Default)]
pub struct Tagged {
    pub name: String,
    pub plays: u32,
    pub tags: Vec<(String, u32)>,
}

pub const MIXES: usize = 5;

fn alike(a: &[(String, u32)], b: &[(String, u32)]) -> f64 {
    let length = |tags: &[(String, u32)]| tags.iter().map(|(_, weight)| f64::from(*weight).powi(2)).sum::<f64>().sqrt();
    let shared: f64 = a.iter()
        .filter_map(|(tag, weight)| b.iter().find(|(other, _)| other.eq_ignore_ascii_case(tag))
            .map(|(_, other)| f64::from(*weight) * f64::from(*other)))
        .sum();
    let both = length(a) * length(b);
    if both == 0.0 { 0.0 } else { shared / both }
}

/// Splits the artists into up to [`MIXES`] groups that sound unlike each other, each led by the
/// most played artist not yet covered. Fewer groups when the listening is not that varied.
pub fn groups(artists: &[Tagged]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..artists.len()).filter(|&at| !artists[at].tags.is_empty()).collect();
    order.sort_by_key(|&at| std::cmp::Reverse(artists[at].plays));
    let mut leads: Vec<usize> = Vec::new();
    for &at in &order {
        if leads.len() < MIXES && leads.iter().all(|&lead| alike(&artists[lead].tags, &artists[at].tags) < 0.35) {
            leads.push(at);
        }
    }
    let mut groups: Vec<Vec<usize>> = leads.iter().map(|&lead| vec![lead]).collect();
    for &at in order.iter().filter(|at| !leads.contains(at)) {
        let best = leads.iter().enumerate()
            .map(|(group, &lead)| (group, alike(&artists[lead].tags, &artists[at].tags)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((group, how)) = best && how >= 0.15 {
            groups[group].push(at);
        }
    }
    groups
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mix {
    pub tracks: Vec<Track>,
    pub artists: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(at: i64, artist: &str, title: &str) -> Play {
        Play { at, artist: artist.into(), title: title.into(), album: "Album".into(), duration: 120_000, id: title.into(), ..Play::default() }
    }

    #[test]
    fn a_week_starts_on_monday_by_the_local_clock() {
        // Friday 1 January 2027, 00:30 in a clock an hour ahead.
        let at = 1_798_759_800;
        assert_eq!(short_date(week_start(at, 3600), 3600), "28.12");
        assert_eq!(week_start(week_start(at, 3600), 3600), week_start(at, 3600));
        assert_eq!(short_date(month_start(at, 3600), 3600), "1.01");
    }

    #[test]
    fn skipped_songs_count_for_nothing() {
        let mut plays = vec![play(10, "A", "one"), play(20, "A", "one"), play(30, "B", "two"), play(40, "B", "three")];
        plays[3].skipped = true;
        let week = summary(&plays, 0, 100);
        assert_eq!(week.minutes, 6);
        assert_eq!((week.artists[0].name.as_str(), week.artists[0].plays), ("A", 2));
        assert_eq!(week.songs[0].name, "one");
        assert_eq!(week.songs.len(), 2);
    }

    #[test]
    fn smart_lists_follow_the_history() {
        let song = |title: &str, added: i64| Track {
            id: added.to_string(), title: title.into(), artist: "A".into(), date_added: Some(added.try_into().unwrap()), ..Track::default()
        };
        let library = [song("old", DAY), song("new", 99 * DAY), song("heard", 2 * DAY)];
        let mut history = vec![play(99 * DAY, "A", "heard"), play(1, "A", "old"), play(2, "A", "old")];
        history[1].skipped = true;
        history[2].skipped = true;
        let titles = |list| smart(list, Rules::default(), &library, &history, 100 * DAY)
            .into_iter().map(|track| track.title).collect::<Vec<_>>();
        assert_eq!(titles(Smart::Forgotten), ["old"]);
        assert_eq!(titles(Smart::Added), ["new"]);
        assert_eq!(titles(Smart::Skipped), ["old"]);
    }

    #[test]
    fn mixes_group_artists_that_share_tags_and_are_never_near_twins() {
        let artist = |name: &str, plays, tag: &str| Tagged { name: name.into(), plays, tags: vec![(tag.into(), 100)] };
        let artists = [artist("a", 9, "x"), artist("b", 8, "x"), artist("c", 7, "y"), artist("d", 1, "z")];
        assert_eq!(groups(&artists), [vec![0, 1], vec![2], vec![3]]);
        assert!(groups(&[]).is_empty());
    }
}
