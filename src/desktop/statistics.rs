//! The player's side of the statistics and the Daily Mixes: what is logged, asked for and kept.

use super::player::{Player, View};
use crate::{
    engine::Command,
    listening::{self, Log, Mix, Play, report::{Ask, Report}},
};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc, time::{Duration, Instant}};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Mixes {
    /// The local day and account they were made for.
    day: i64,
    user: String,
    mixes: Vec<Mix>,
}

#[derive(Default)]
pub(super) struct Statistics {
    pub log: Log,
    pub report: Option<Arc<Report>>,
    pub loading: bool,
    request: u64,
    asked: Option<Instant>,
    mixes: Mixes,
    mixes_asked: Option<(u64, i64, String)>,
    mixes_tried: Option<Instant>,
    /// The song being heard, not yet counted, and how far into it the listener got.
    hearing: Option<(Play, u64)>,
    folder: Option<PathBuf>,
}

/// Mixes that came out empty are asked for again after this long.
const RETRY: Duration = Duration::from_secs(600);

/// A report is shown again for this long before it is gathered anew.
const FRESH: Duration = Duration::from_secs(300);

impl Statistics {
    /// Keeps its files beside the settings; tests, which have none, keep nothing.
    pub fn new(settings: &std::path::Path) -> Self {
        let folder = (!settings.as_os_str().is_empty()).then(|| settings.parent().map(PathBuf::from)).flatten();
        let mixes = folder.as_ref()
            .and_then(|folder| std::fs::read(folder.join("mixes.json")).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        Self { log: Log::load(folder.as_ref().map(|folder| folder.join("listening.json"))), mixes, folder, ..Self::default() }
    }

    #[cfg(test)]
    pub fn set_mixes(&mut self, mixes: Vec<Mix>) {
        self.mixes.mixes = mixes;
    }

    pub fn mixes(&self) -> &[Mix] {
        &self.mixes.mixes
    }
}

impl Player {
    /// A song starts to be heard. It counts only once it has been heard through.
    pub(super) fn log_play(&mut self) {
        self.settings.queue.log_playback();
        self.statistics.hearing = self.settings.queue.current.as_ref()
            .filter(|track| track.playable())
            .map(|track| (Play::of(track, listening::now()), 0));
    }

    /// Follows the song being heard and counts it near its very end.
    pub(super) fn log_position(&mut self, position: u64) {
        let Some((play, reached)) = &mut self.statistics.hearing else { return };
        if self.settings.queue.current.as_ref().is_none_or(|track| track.id != play.id) {
            return;
        }
        *reached = (*reached).max(position);
        if play.duration > 0 && *reached >= play.duration / 10 * 9 {
            self.log_heard();
        }
    }

    /// The song being heard is over, or as good as: it counts.
    pub(super) fn log_heard(&mut self) {
        let Some((play, _)) = self.statistics.hearing.take() else { return };
        self.statistics.log.add(play);
        // The statistics page gathers anew.
        self.statistics.asked = None;
        if self.view == View::Stats {
            self.refresh_statistics(false);
        }
    }

    /// The song was skipped: before its half that is remembered for the often skipped.
    pub(super) fn log_left(&mut self) {
        let position = self.position();
        self.log_position(position);
        if let Some((mut play, reached)) = self.statistics.hearing.take()
            && reached < play.duration / 2
        {
            play.skipped = true;
            self.statistics.log.add(play);
        }
    }

    fn ask(&self) -> Ask {
        let mut log = self.statistics.log.plays().to_vec();
        // Lists and mixes go further back than a report; the network part does its own cutting.
        log.retain(|play| play.at > listening::now() - 400 * 86_400);
        Ask {
            account: self.plugins.lastfm_account(&self.settings.extensions.plugins),
            log,
            offset: listening::local_offset(),
            now: listening::now(),
        }
    }

    /// Gathers the statistics page, unless what is there is recent enough.
    pub(super) fn refresh_statistics(&mut self, again: bool) {
        let statistics = &self.statistics;
        if statistics.loading || !again && statistics.report.is_some()
            && statistics.asked.is_some_and(|asked| asked.elapsed() < FRESH)
        {
            return;
        }
        let ask = self.ask();
        self.statistics.request += 1;
        self.statistics.loading = true;
        self.statistics.asked = Some(Instant::now());
        self.send(Command::Listening(self.statistics.request, Box::new(ask)));
        self.changed();
    }

    /// Makes the day's mixes once a day, or when another account is linked.
    pub(super) fn refresh_mixes(&mut self) {
        if !self.has_catalog() {
            return;
        }
        let ask = self.ask();
        if ask.account.is_none() && ask.log.is_empty() {
            return;
        }
        let day = (ask.now + i64::from(ask.offset)).div_euclid(86_400);
        let user = ask.account.as_ref().map(|account| account.user.clone()).unwrap_or_default();
        let made = self.statistics.mixes.day == day && self.statistics.mixes.user == user;
        let asked = self.statistics.mixes_asked.as_ref().is_some_and(|(_, of, by)| *of == day && *by == user)
            && self.statistics.mixes_tried.is_some_and(|tried| tried.elapsed() < RETRY);
        if made || asked {
            return;
        }
        self.statistics.request += 1;
        self.statistics.mixes_asked = Some((self.statistics.request, day, user));
        self.statistics.mixes_tried = Some(Instant::now());
        self.send(Command::Mixes(self.statistics.request, Box::new(ask)));
    }

    pub(super) fn receive_statistics(&mut self, request: u64, report: Report) {
        if request != self.statistics.request {
            return;
        }
        self.statistics.loading = false;
        self.statistics.report = Some(Arc::new(report));
        self.changed();
    }

    pub(super) fn receive_mixes(&mut self, request: u64, mixes: Vec<Mix>) {
        let Some((_, day, user)) = self.statistics.mixes_asked.clone().filter(|(asked, ..)| *asked == request) else { return };
        // Nothing came: yesterday's stay, and the next start tries again.
        if mixes.is_empty() {
            return;
        }
        self.statistics.mixes = Mixes { day, user, mixes };
        if let Some(folder) = &self.statistics.folder
            && let Ok(json) = serde_json::to_vec(&self.statistics.mixes)
        {
            let file = folder.join("mixes.json");
            std::thread::spawn(move || listening::write(&file, &json));
        }
        self.changed();
    }

    /// Another Apple Music account: what was gathered through the last one goes.
    pub(super) fn forget_statistics(&mut self) {
        self.statistics.request += 1;
        self.statistics.loading = false;
        self.statistics.report = None;
        self.statistics.mixes_asked = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Track, model::Settings};

    fn heard() -> Player {
        let mut player = Player::from_settings(Settings::default(), PathBuf::new(), None);
        player.settings.queue.current = Some(Track { id: "1".into(), store: "us".into(), duration: 200_000, ..Track::default() });
        player.log_play();
        player
    }

    #[test]
    fn a_song_left_early_is_marked_as_skipped() {
        let mut player = heard();
        player.log_left();
        assert!(player.statistics.log.plays()[0].skipped);
    }

    #[test]
    fn a_song_counts_only_once_heard_through() {
        let mut player = heard();
        player.log_position(150_000);
        assert!(player.statistics.log.plays().is_empty());
        player.log_position(181_000);
        player.log_position(199_000);
        player.log_left();
        assert_eq!(player.statistics.log.plays().len(), 1);
        assert!(!player.statistics.log.plays()[0].skipped);
    }
}
