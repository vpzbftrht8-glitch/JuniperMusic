use crate::{
    i18n::{n_, t, tf},
    artist_data::{ArtistInfo, Lookup, Provider},
    catalog::{
        ApiError, ArtistSection, Collection, FavoriteKey, FavoriteTarget, Page, Storefront,
        ViewQuery,
    },
    core::{AuthStage, CoreError},
    discord,
    engine::{Command, Connection, Engine, Event},
    lyrics::{Lyrics, LyricsError},
    model::{EndGate, LoopMarkers, Playback, Repeat, Settings, StartPage, State, Track, Transition, WaveMode},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Login {
    pub visible: bool,
    pub stage: Option<AuthStage>,
    pub error: Option<&'static str>,
}

impl Login {
    pub fn start(&mut self) {
        *self = Self {
            visible: true,
            ..Self::default()
        };
    }
    fn stage(&mut self, stage: AuthStage) {
        self.stage = Some(stage);
    }
    fn finish(&mut self, result: Result<(), &'static str>) {
        if self.visible {
            match result {
                Ok(()) => *self = Self::default(),
                Err(error) => self.error = Some(error),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueueTab {
    /// What is up next, the listener's own queue included.
    Next,
    History,
}

#[derive(Clone)]
pub(super) enum Confirmation {
    ClearQueue,
    ClearOwnQueue,
    RemovePlaylist(Box<Collection>),
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    Browse,
    ForYou,
    Library,
    Favorites,
    Queue,
    Recent,
    Stats,
    /// Every item of one shelf of the home page, by its place there.
    HomeSection(u8),
    Settings,
    Connections,
    Collection,
    ArtistSection(ArtistSection),
    /// The page of a third-party package (`plugins`).
    Plugin(&'static super::plugins::Plugin),
}

impl View {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Browse => t("Обзор"),
            Self::ForYou | Self::HomeSection(_) => t("Главная"),
            Self::Library => t("Медиатека"),
            Self::Stats => t("Статистика"),
            Self::Favorites => t("Избранное"),
            Self::Queue => t("Очередь"),
            Self::Recent => t("Недавно слушали"),
            Self::Settings | Self::Connections => t("Настройки"),
            Self::Collection => t("Подборка"),
            Self::ArtistSection(section) => t(section.title()),
            Self::Plugin(plugin) => plugin.manifest.page_title(),
        }
    }
}

impl LibraryTab {
    pub(super) const SECTIONS: [Self; 3] = [Self::Songs, Self::Artists, Self::Albums];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Songs => t("Песни"),
            Self::Artists => t("Артисты"),
            Self::Albums => t("Альбомы"),
            Self::Playlists => t("Плейлисты"),
        }
    }

    pub(super) fn icon(self) -> &'static str {
        match self {
            Self::Songs => "note",
            Self::Artists => "artist",
            Self::Albums => "album",
            Self::Playlists => "playlist",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum CollectionAction {
    Play,
    Shuffle,
    Next,
    Append,
    Playlist,
}

pub(super) fn supports_collection_play(item: &Collection) -> bool {
    matches!(
        item.kind.as_str(),
        "albums" | "library-albums" | "playlists" | "library-playlists" | "artists"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LibraryTab {
    Songs,
    Artists,
    Albums,
    Playlists,
}
#[derive(Default)]
pub(super) struct QueueCheck {
    request: u64,
    pub(super) running: bool,
    /// Songs that are gone, each with what could stand in.
    pub(super) missing: Vec<(Track, Vec<Track>)>,
    pub(super) looked_at: usize,
    /// What was replaced: the old song and the ID that took its place.
    pub(super) replaced: Vec<(Track, String)>,
}

#[derive(Clone, Copy)]
pub(super) enum TrackAction {
    Play,
    Next,
    Queue,
    Playlist,
    Favorite,
    Library,
    Artist,
    Album,
    Jump(usize),
    Remove(usize),
}

struct Location {
    view: View,
    collection: Option<Collection>,
    library_tab: LibraryTab,
}

/// Tooltip of the favorite controls while no Apple Music account is connected.
pub(super) const FAVORITES_SIGN_IN: &str = n_("Войдите в Apple Music, чтобы добавлять в избранное");
/// Tooltip of the library controls while no Apple Music account is connected.
pub(super) const LIBRARY_SIGN_IN: &str = n_("Войдите в Apple Music, чтобы добавлять в медиатеку");
/// How long a confirmed change outranks an Apple Music index that has not caught up yet.
const FAVORITE_GRACE: Duration = Duration::from_secs(120);

/// State of one heart / "В избранное" control.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct FavoriteControl {
    pub active: bool,
    pub busy: bool,
    pub enabled: bool,
    /// What the control does: add or remove.
    pub label: &'static str,
    /// The label, or why the control is disabled.
    pub tooltip: &'static str,
}

fn favorite_error(error: ApiError) -> &'static str {
    match error {
        ApiError::NoSession | ApiError::Authorization | ApiError::NotInCatalog | ApiError::Region => {
            error.message()
        }
        _ => t("Apple Music не сохранил изменение избранного. Состояние восстановлено."),
    }
}

fn library_error(error: ApiError) -> &'static str {
    match error {
        ApiError::NoSession | ApiError::Authorization | ApiError::Region => error.message(),
        ApiError::NotInCatalog => {
            t("Этого нет в каталоге Apple Music, поэтому его нельзя добавить в медиатеку.")
        }
        _ => t("Apple Music не сохранил изменение медиатеки. Состояние восстановлено."),
    }
}

/// When the sleep timer stops the music.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SleepTimer {
    /// At the end of the song that plays when it ends, instead of going on to the next.
    AfterSong,
    /// Pauses at this moment.
    At(Instant),
}

impl SleepTimer {
    pub(super) fn describe(self) -> String {
        match self {
            Self::AfterSong => t("Остановится в конце песни").to_owned(),
            Self::At(deadline) => {
                let minutes = deadline.saturating_duration_since(Instant::now()).as_secs().div_ceil(60).max(1);
                tf("Остановится через {} мин", &[&minutes])
            }
        }
    }
}

#[derive(Default)]
struct Recovery {
    retry_at: Option<Instant>,
    attempts: u32,
    healthy_since: Option<Instant>,
    // Paused on the UI side only. A replacement core has no track to `resume`.
    interrupted: bool,
    resume_until: Option<Instant>,
    restart_login: bool,
}

impl Recovery {
    fn schedule(&mut self, connection: &Connection, now: Instant) {
        self.retry_at = None;
        let floor = match connection {
            Connection::Fault(CoreError::Pipe | CoreError::Timeout | CoreError::Download | CoreError::SessionInUse | CoreError::Unavailable | CoreError::Busy)
            | Connection::Ready { catalog_error: Some(ApiError::Network | ApiError::Unavailable), .. } => 1,
            Connection::Ready { catalog_error: Some(ApiError::RateLimited), .. } => 60,
            Connection::Ready { catalog_error: None, .. } | Connection::SignedOut { .. } => {
                self.healthy_since = Some(now);
                return;
            }
            _ => return,
        };
        // A core that dies immediately after every successful handshake must back off too.
        if self.healthy_since.take().is_some_and(|at| now.duration_since(at) >= Duration::from_secs(30)) {
            self.attempts = 0;
        }
        let delay = (1u64 << self.attempts.min(6)).clamp(floor, 60);
        self.attempts = self.attempts.saturating_add(1);
        self.retry_at = Some(now + Duration::from_secs(delay));
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum UpdateState {
    #[default]
    Idle,
    Checking,
    Current,
    Installing,
    Failed(&'static str),
}

pub(super) struct Player {
    pub(super) engine: Option<Engine>,
    pub(super) connection: Connection,
    recovery: Recovery,
    pub(super) settings: Settings,
    pub(super) file: PathBuf,
    pub(super) dirty: Option<Instant>,
    settings_write: Option<std::sync::mpsc::Receiver<bool>>,
    retry_settings_on_close: bool,
    pub(super) view: View,
    navigation: Vec<Location>,
    forward: Vec<Location>,
    pub(super) collection: Option<Collection>,
    pub(super) request: u64,
    pub(super) page: Option<Result<Arc<Page>, ApiError>>,
    pub(super) stores: Vec<Storefront>,
    pub(super) stores_error: Option<ApiError>,
    pub(super) library_tab: LibraryTab,
    pub(super) library_artists: Option<Arc<Page>>,
    /// Every Apple Music favorite as last reported by Apple Music.
    /// The part of the current song being listened to, for Apple Music's history.
    play_activity: crate::catalog::PlayActivityTracker,
    /// The album or playlist that was last started, and its songs.
    play_source: Option<(String, std::collections::HashSet<String>)>,
    favorite_index: Option<HashSet<FavoriteKey>>,
    /// Optimistic and recently confirmed changes, newer than `favorite_index`.
    favorite_overrides: HashMap<FavoriteKey, (bool, Instant)>,
    favorite_pending: HashSet<FavoriteKey>,
    /// Every song, album and playlist in the user's Apple Music library.
    library_index: Option<HashSet<FavoriteKey>>,
    /// Optimistic and recently confirmed library changes, newer than `library_index`.
    library_overrides: HashMap<FavoriteKey, (bool, Instant)>,
    library_pending: HashSet<FavoriteKey>,
    pub(super) notice: Option<(&'static str, Instant)>,
    /// A newer release, found this run.
    pub(super) update: Option<crate::update::Release>,
    pub(super) update_state: UpdateState,
    pub(super) normalization_supported: Option<bool>,
    pub(super) playlists: super::playlists::Playlists,
    pub(super) generation: u64,
    pub(super) end_gate: EndGate,
    /// The generation whose ending is fading out for a crossfade.
    fade_out: Option<u64>,
    /// The withdrawn song whose new ID is being looked up, the last one looked up, and the
    /// generation already told it is gone.
    relinking: Option<String>,
    relink_attempted: Option<String>,
    relinking_failed: Option<u64>,
    /// The listener's check of the queue for songs Apple Music no longer plays.
    pub(super) queue_check: Option<QueueCheck>,
    queue_checks: u64,
    pub(super) statistics: super::statistics::Statistics,
    /// When playback stops by itself; set from the player's menu, for this run only.
    pub(super) sleep: Option<SleepTimer>,
    /// The action whose new hotkey the settings wait for.
    pub(super) hotkey_capture: Option<super::hotkeys::Action>,
    pub(super) logged_playback: Option<u64>,
    transitions_supported: bool,
    /// What the core was last told follows the playing song, and the songs it was told of
    /// for this generation: it may pass into any of them.
    transition_sent: (Option<String>, Transition),
    told_next: Vec<Track>,
    /// Songs whose lyrics were already asked for, for AutoMix.
    vocals_asked: std::collections::VecDeque<String>,
    /// Set when the core passed into the next song, for the interface to redraw.
    pub(super) advanced: bool,
    pub(super) state: State,
    /// The song and place last written by `remember_position`.
    remembered: Option<(String, u64)>,
    pub(super) synced: Instant,
    /// Dominant colour of the current artwork, keyed by its template.
    pub(super) cover_tone: Option<(String, [u8; 3])>,
    tone_requested: Option<String>,
    pub(super) seek: Option<f64>,
    pub(super) pending_seek: Option<(u64, u64)>,
    pub(super) skip_from: Option<u64>,
    last_auto_seek: Option<(u64, Instant)>,
    pub(super) artist_info: bool,
    /// The window listing the kept TTML files is open.
    pub(super) ttml_manager: bool,
    pub(super) folder_dialog: Option<super::pins::FolderDialog>,
    /// The uploaded album whose cover link is being asked for.
    pub(super) cover_dialog: Option<Collection>,
    /// Counts the times names of kept files were found, for the window that lists them.
    pub(super) lyric_names: u32,
    /// The lyrics' settings window is open.
    pub(super) lyrics_options: bool,
    /// The cover shown large over the window: its artwork and animation.
    pub(super) zoomed_cover: Option<(String, Option<String>)>,
    /// The animated cover of the song on the full-screen lyrics: its id, and the animation
    /// once the album is known to have one.
    pub(super) stage_motion: Option<(String, Option<String>)>,
    /// Lyrics from a file for this playback only, by song id.
    one_play_lyrics: Option<(String, Arc<Lyrics>)>,
    pub(super) confirmation: Option<Confirmation>,
    pub(super) muted: bool,
    pub(super) queue_panel_open: bool,
    pub(super) queue_tab: QueueTab,
    pub(super) login: Login,
    pub(super) lyrics_open: bool,
    pub(super) lyrics_stage: bool,
    pub(super) mini_expanded: bool,
    pub(super) wave_pending: bool,
    /// The start of a song picked in the search, while songs like it are on the way.
    search_fill: Option<u64>,
    pub(super) artist_data: HashMap<Provider, Arc<ArtistInfo>>,
    artist_data_active: HashMap<Provider, (String, u64)>,
    artist_data_request: u64,
    #[allow(clippy::type_complexity)]
    artist_data_cache: HashMap<(String, Provider), (Instant, Option<Arc<ArtistInfo>>)>,
    pub(super) lyrics_id: u64,
    pub(super) lyrics: Option<Result<Arc<Lyrics>, LyricsError>>,
    pub(super) lyrics_cache: HashMap<(String, String), (Instant, Arc<Lyrics>)>,
    pages: VecDeque<(ViewQuery, Arc<Page>)>,
    page_query: Option<ViewQuery>,
    collection_request: u64,
    pub(super) pending_collection: Option<CollectionAction>,
    /// Third-party extensions and themes.
    pub(super) plugins: super::plugins::Host,
    /// The station on air; `None` while songs from the queue play.
    pub(super) radio: Option<crate::radio::Station>,
    /// A song-sequence station (personal, artist, genre) whose songs fill the queue.
    pub(super) station_flow: Option<super::radio::StationFlow>,
    /// Listen Together: the room and what it changed in the queue.
    pub(super) together: super::listen_together::Together,
}

/// How far into a song Back starts it again instead of going to the song before.
const RESTART_AFTER_MS: u64 = 3_000;

impl Player {
    pub(super) fn from_settings(settings: Settings, file: PathBuf, engine: Option<Engine>) -> Self {
        crate::i18n::apply(settings.language);
        let connection = if engine.is_some() {
            Connection::Connecting(t("Проверяем Native Core…"))
        } else {
            Connection::Fault(crate::core::CoreError::Pipe)
        };
        let view = match settings.start_page {
            StartPage::Home => View::ForYou,
            StartPage::Browse => View::Browse,
            StartPage::Library => View::Library,
        };
        let statistics = super::statistics::Statistics::new(&file);
        let mut player = Self {
            engine,
            connection,
            recovery: Recovery::default(),
            settings,
            file,
            remembered: None,
            dirty: None,
            settings_write: None,
            retry_settings_on_close: false,
            view,
            navigation: Vec::new(),
            forward: Vec::new(),
            collection: None,
            request: 0,
            page: None,
            stores: vec![],
            stores_error: None,
            library_tab: LibraryTab::Songs,
            library_artists: None,
            play_activity: Default::default(),
            play_source: None,
            favorite_index: None,
            favorite_overrides: HashMap::new(),
            favorite_pending: HashSet::new(),
            library_index: None,
            library_overrides: HashMap::new(),
            library_pending: HashSet::new(),
            notice: None,
            update: None,
            update_state: UpdateState::Idle,
            normalization_supported: None,
            playlists: Default::default(),
            generation: 0,
            end_gate: EndGate::default(),
            fade_out: None,
            relinking: None,
            relink_attempted: None,
            relinking_failed: None,
            queue_check: None,
            queue_checks: 0,
            statistics,
            sleep: None,
            hotkey_capture: None,
            logged_playback: None,
            transitions_supported: false,
            transition_sent: (None, Transition::None),
            told_next: Vec::new(),
            vocals_asked: std::collections::VecDeque::new(),
            advanced: false,
            state: State::default(),
            synced: Instant::now(),
            seek: None,
            pending_seek: None,
            skip_from: None,
            last_auto_seek: None,
            artist_info: false,
            ttml_manager: false,
            folder_dialog: None,
            cover_dialog: None,
            lyric_names: 0,
            lyrics_options: false,
            zoomed_cover: None,
            stage_motion: None,
            one_play_lyrics: None,
            confirmation: None,
            muted: false,
            queue_panel_open: false,
            queue_tab: QueueTab::Next,
            login: Login::default(),
            lyrics_open: false,
            lyrics_stage: false,
            mini_expanded: false,
            wave_pending: false,
            search_fill: None,
            artist_data: HashMap::new(),
            artist_data_active: HashMap::new(),
            artist_data_request: 0,
            artist_data_cache: HashMap::new(),
            lyrics_id: 0,
            lyrics: None,
            lyrics_cache: HashMap::new(),
            pages: VecDeque::new(),
            page_query: None,
            collection_request: 0,
            pending_collection: None,
            radio: None,
            station_flow: None,
            cover_tone: None,
            tone_requested: None,
            plugins: Default::default(),
            together: Default::default(),
        };
        // Resolve third-party themes before reconciling; otherwise a saved theme looks missing.
        if player.engine.is_some() {
            player.plugins.load_installed();
        }
        super::plugins::features::reconcile(&mut player);
        player
    }

    /// Requests the current artwork's colour once per artwork.
    pub(super) fn refresh_cover_tone(&mut self) {
        let template = match &self.radio {
            Some(station) => station.art.clone(),
            None => self.settings.queue.current.as_ref().and_then(|track| track.art.clone()),
        };
        if template == self.tone_requested {
            return;
        }
        self.tone_requested.clone_from(&template);
        match template {
            Some(template) => self.send(Command::CoverTone(template)),
            None => self.cover_tone = None,
        }
    }

    pub(super) fn refresh(&mut self) {
        self.request_page(false);
    }

    fn request_page(&mut self, force: bool) {
        self.request += 1;

        let query = match self.view {
            View::Browse => Some(ViewQuery::Browse(self.settings.region.clone())),
            View::ForYou | View::HomeSection(_) => Some(ViewQuery::ForYou),
            View::Recent => Some(ViewQuery::Recent),
            View::Library if self.library_tab == LibraryTab::Songs => Some(ViewQuery::LibrarySongs),
            View::Library if self.library_tab == LibraryTab::Artists => {
                Some(ViewQuery::LibraryArtists)
            }
            View::Library if self.library_tab == LibraryTab::Playlists => Some(ViewQuery::LibraryPlaylists),
            View::Library => Some(ViewQuery::LibraryAlbums),
            View::Favorites => Some(ViewQuery::Favorites(
                self.settings.favorites_playlist.clone(),
            )),
            View::Collection if self.on_radio_page() => Some(ViewQuery::Radio),
            View::Collection => self
                .collection
                .clone()
                .map(Box::new)
                .map(ViewQuery::Collection),
            View::ArtistSection(section) => self
                .collection
                .clone()
                .map(Box::new)
                .map(|artist| ViewQuery::ArtistSection(artist, section)),
            _ => None,
        };
        let query = query.filter(|_| self.has_catalog());
        self.page = query.as_ref().and_then(|query| {
            let index = self.pages.iter().position(|(cached, _)| cached == query)?;
            let cached = self.pages.remove(index)?;
            let page = cached.1.clone();
            self.pages.push_back(cached);
            Some(Ok(page))
        });
        self.page_query.clone_from(&query);
        self.refresh_artist_data();
        if matches!(query, Some(ViewQuery::ForYou)) {
            self.refresh_mixes();
        }
        self.send(Command::Page(self.request, query, force));
    }

    pub(super) fn reload_playlists(&mut self) {
        if !self.has_catalog() || self.playlists.busy() { return; }
        self.open_library_tab(LibraryTab::Playlists, true);
    }

    pub(super) fn receive(&mut self, event: Event) {
        match event {
            Event::Connection(connection) => {
                let now = Instant::now();
                self.recovery.schedule(&connection, now);
                if let Connection::Fault(error) = connection {
                    if self.recovery.retry_at.is_some() && self.login.visible {
                        self.recovery.restart_login = true;
                        self.login.start();
                    } else {
                        self.login.finish(Err(error.message()));
                    }
                    if self.recovery.retry_at.is_some() && !self.recovery.interrupted
                        && (self.playback_running() || self.state.status == Playback::Paused)
                    {
                        self.recovery.interrupted = true;
                        self.recovery.resume_until = self.playback_running().then(|| now + Duration::from_secs(30));
                        self.state.position = self.pending_seek.take().map_or_else(|| self.position(), |(_, p)| p);
                        self.state.status = Playback::Paused;
                        self.fade_out = None;
                    }
                }
                let previous_store = match &self.connection {
                    Connection::Ready { store, .. } => store.clone(),
                    _ => None,
                };
                self.connection = connection;
                if self.recovery.restart_login && !matches!(self.connection, Connection::Connecting(_))
                    && self.recovery.retry_at.is_none()
                {
                    self.recovery.restart_login = false;
                    if self.login.visible {
                        if matches!(self.connection, Connection::SignedOut { embedded_auth: true }) {
                            // Restart only the prompt. Never resubmit the user's password or 2FA code.
                            self.login.start();
                            self.send(Command::Authenticate);
                        } else {
                            self.login = Login::default();
                        }
                    }
                }
                if matches!(
                    self.connection,
                    Connection::Fault(_)
                        | Connection::SignedOut { .. }
                        | Connection::ProtectionFailed
                ) {
                    if self.recovery.retry_at.is_none() {
                        self.cancel_interruption();
                        self.state = State::default();
                    }
                    if let Some(flow) = &mut self.station_flow {
                        flow.pending = false;
                    }
                    self.seek = None;
                    self.clear_catalog();
                }
                if let Connection::Ready {
                    store: Some(store), ..
                } = &self.connection
                    && previous_store.as_ref() != Some(store)
                {
                    self.clear_catalog();
                    self.send(Command::Storefronts);
                    self.send(Command::FavoriteIds(self.settings.favorites_playlist.clone()));
                    self.send(Command::LibraryIds);
                    self.refresh();
                    if self.recovery.resume_until.take().is_some_and(|until| now < until) {
                        self.restart_interrupted();
                    } else if let Some(track) = self
                        .settings
                        .queue
                        .current
                        .clone()
                        .or_else(|| self.settings.queue.upcoming.first().cloned())
                    {
                        self.warm(track);
                    }
                }
            }
            Event::Page(id, mut result) if id == self.request => {
                if matches!(self.page_query, Some(ViewQuery::LibraryPlaylists)) && let Ok(page) = &mut result {
                    self.playlists.library(page);
                }
                if let Err(error) = result
                    && self.page.as_ref().is_some_and(Result::is_ok)
                {
                    self.notice(error.message());
                    return;
                }
                if self.settings.queue.current.is_none()
                    && let Ok(page) = &result
                    && let Some(track) = page
                        .groups
                        .iter()
                        .flat_map(|group| &group.tracks)
                        .find(|track| track.playable())
                {
                    self.warm(track.clone());
                }
                if let (Some(query), Ok(page)) = (&self.page_query, &result) {
                    if *query == ViewQuery::LibraryArtists {
                        self.library_artists = Some(page.clone());
                    }
                    self.pages.retain(|(cached, _)| cached != query);
                    if self.pages.len() >= 16 {
                        self.pages.pop_front();
                    }
                    self.pages.push_back((query.clone(), page.clone()));
                }
                self.page = Some(result);
                self.refresh_artist_data();
            }
            Event::CollectionTracks(id, result) if id == self.collection_request => {
                if let Some(action) = self.pending_collection.take() {
                    match result {
                        Ok(page) => self.finish_collection_action(&page, action),
                        Err(error) => self.notice(error.message()),
                    }
                }
            }
            Event::Storefronts(Ok(stores)) => {
                // A partial storefront response must not overwrite an explicit choice.
                self.stores = stores;
                self.stores_error = None;
            }
            Event::Storefronts(Err(error)) => self.stores_error = Some(error),
            Event::NormalizationSupported(supported) => self.normalization_supported = Some(supported),
            Event::TransitionsSupported(supported) => self.transitions_supported = supported,
            Event::Playlists(id, result) => self.playlists.receive(id, result),
            Event::PlaylistSaved(id, result) => {
                if self.playlists.moving() {
                    self.pages.retain(|(query, _)| !matches!(query, ViewQuery::Collection(item) if item.kind == "library-playlists"));
                    self.finish_playlist_move(id, result.err());
                    return;
                }
                let new_playlist = matches!(result, Ok(Some(_)));
                if let Some(item) = self.playlists.saved(id, result) {
                    self.pages.retain(|(query, _)| !matches!(query, ViewQuery::LibraryPlaylists)
                        && !matches!(query, ViewQuery::Collection(item) if item.kind == "library-playlists"));
                    if new_playlist { self.send(Command::LibraryIds); }
                    let active = self.view == View::Collection && self.collection.as_ref()
                        .is_some_and(|current| current.kind == item.kind && current.id == item.id);
                    for location in self.navigation.iter_mut().chain(self.forward.iter_mut()) {
                        if location.collection.as_ref().is_some_and(|old| old.kind == item.kind && old.id == item.id) {
                            location.collection = Some(item.clone());
                        }
                    }
                    if active { self.collection = Some(item); }
                    if self.view == View::Library || active {
                        self.refresh();
                    }
                    self.notice(t("Плейлист сохранён в Apple Music."));
                }
            }
            Event::Update(Ok(release)) => {
                if release.is_some() && self.update.is_none() {
                    self.notice(t("Доступно обновление Juniper Music. Откройте настройки → Основные."));
                }
                self.update_state = if release.is_none() { UpdateState::Current } else { UpdateState::Idle };
                self.update = release;
            }
            Event::Update(Err(error)) | Event::UpdatePrepared(Err(error)) => {
                self.update_state = UpdateState::Failed(error.message());
            }
            Event::Playback(generation, state) if generation == self.generation => {
                if self.radio.is_none() && self.settings.queue.current.as_ref().is_some_and(|track| track.id != state.track_id) {
                    self.pass_into(&state.track_id);
                }
                if state.status == Playback::Playing && self.logged_playback != Some(generation) && self.radio.is_none() {
                    self.log_play();
                    self.logged_playback = Some(generation);
                    self.changed();
                }
                self.state = state;
                self.synced = Instant::now();
                self.log_position(self.state.position);
                if self.state.status == Playback::Ended {
                    self.log_heard();
                }
                self.check_catalog_id();
                self.follow_play();
                if self.state.status != Playback::Buffering
                    && let Some((track, position)) = self.pending_seek.take()
                    && generation == track
                    && matches!(self.state.status, Playback::Playing | Playback::Paused)
                {
                    self.seek_to(position);
                }
                if self.state.status == Playback::Ended && self.radio.is_none() {
                    self.finish_song(false);
                }
            }
            Event::Listening(request, report) => self.receive_statistics(request, *report),
            Event::Mixes(request, mixes) => self.receive_mixes(request, mixes),
            Event::QueueChecked(request, result) => {
                let Some(check) = self.queue_check.as_mut().filter(|check| check.request == request) else { return };
                check.running = false;
                match result {
                    Ok((missing, looked_at)) => {
                        check.missing = missing;
                        check.looked_at = looked_at;
                        self.changed();
                    }
                    Err(error) => {
                        self.queue_check = None;
                        self.notice(error.message());
                    }
                }
            }
            Event::Relinked(generation, store, old, result) if generation == self.generation
                && self.relinking.as_deref() == Some(old.as_str()) =>
            {
                self.relinking = None;
                match result {
                    Ok(Some(id)) if self.settings.queue.relink(&store, &old, &id) => {
                        crate::journal::info("playback", format!("track {old} is now {id}"));
                        // If the new one is gone too, that is the end of it.
                        self.relink_attempted = Some(id);
                        if let Some(track) = self.settings.queue.current.clone() {
                            self.launch_at(track, self.state.position);
                        }
                    }
                    other => self.notice(other.err().map_or_else(
                        || CoreError::TrackUnavailable.message(), |error| error.message())),
                }
            }
            Event::PlayFailed(generation, message) if generation == self.generation => {
                self.pending_seek = None;
                self.report_left(crate::catalog::PlayEndReason::Stopped);
                self.state.status = Playback::Error;
                self.notice(message);
            }
            Event::CoverTone(template, tone) if self.tone_requested.as_ref() == Some(&template) => {
                self.cover_tone = tone.map(|tone| (template, tone));
            }
            Event::Favorite(key, wanted, result) => {
                if !self.favorite_pending.remove(&key) {
                    return;
                }
                match result {
                    Ok(changed) => {
                        let now = Instant::now();
                        self.favorite_overrides.insert(key, (wanted, now));
                        self.favorite_overrides.insert(changed, (wanted, now));
                        self.notice(if wanted {
                            t("Добавлено в избранное Apple Music.")
                        } else {
                            t("Удалено из избранного Apple Music.")
                        });
                        self.send(Command::FavoriteIds(self.settings.favorites_playlist.clone()));
                        if self.view == View::Favorites {
                            self.refresh();
                        }
                    }
                    Err(error) => {
                        self.favorite_overrides.remove(&key);
                        self.notice(favorite_error(error));
                    }
                }
            }
            Event::FavoriteIds(ids) => {
                let pending = &self.favorite_pending;
                self.favorite_overrides.retain(|key, (wanted, changed)| {
                    pending.contains(key)
                        || (changed.elapsed() < FAVORITE_GRACE && ids.contains(key) != *wanted)
                });
                self.favorite_index = Some(ids);
            }
            Event::Library(key, wanted, result) => {
                if !self.library_pending.remove(&key) {
                    return;
                }
                match result {
                    Ok(changed) => {
                        let now = Instant::now();
                        let playlist = key.kind == crate::catalog::FavoriteKind::Playlist;
                        let removed_playlist = !wanted && playlist;
                        if removed_playlist { self.playlists.forget(&key.id); }
                        let leave_playlist = removed_playlist && self.view == View::Collection
                            && self.collection.as_ref().is_some_and(|item| item.id == key.id);
                        self.library_overrides.insert(key, (wanted, now));
                        self.library_overrides.insert(changed, (wanted, now));
                        self.pages.retain(|(query, _)| match query {
                            ViewQuery::LibraryPlaylists => !playlist,
                            ViewQuery::LibraryAlbums | ViewQuery::LibrarySongs | ViewQuery::LibraryArtists => playlist,
                            _ => true,
                        });
                        if !playlist { self.library_artists = None; }
                        self.notice(if wanted {
                            t("Добавлено в медиатеку Apple Music.")
                        } else {
                            t("Удалено из медиатеки Apple Music.")
                        });
                        self.send(Command::LibraryIds);
                        if leave_playlist {
                            self.view = View::Library;
                            self.library_tab = LibraryTab::Playlists;
                            self.collection = None;
                        }
                        if self.view == View::Library {
                            self.refresh();
                        }
                    }
                    Err(error) => {
                        self.library_overrides.remove(&key);
                        self.notice(library_error(error));
                    }
                }
            }
            Event::LyricSong(song) => match song {
                Some(track) if track.playable() => self.play(*track),
                _ => self.notice(t("Не удалось найти эту песню в Apple Music.")),
            },
            Event::CoverLink(album, found) => match found {
                Some(picture) => self.set_cover(&album, Some(picture)),
                None => self.notice(t("По этой ссылке не нашлось картинки.")),
            },
            Event::LyricNames => {
                self.lyric_names += 1;
                self.changed();
            }
            Event::LibraryIds(ids) => {
                let pending = &self.library_pending;
                self.library_overrides.retain(|key, (wanted, changed)| {
                    pending.contains(key)
                        || (changed.elapsed() < FAVORITE_GRACE && ids.contains(key) != *wanted)
                });
                self.library_index = Some(ids);
            }
            Event::StationTracks(id, station, result) => self.station_tracks(id, &station, result),
            Event::Wave(id, _, result) if self.search_fill == Some(id) => {
                self.search_fill = None;
                // A song started since then has its own queue.
                if id == self.generation
                    && let Ok(mut tracks) = result
                {
                    self.drop_blocked(&mut tracks);
                    if !tracks.is_empty() {
                        self.settings.queue.follow(tracks);
                        self.changed();
                    }
                }
            }
            Event::Wave(id, mode, result) if id == self.generation && self.wave_pending => {
                // Loopy can stop the core while waiting for the next track, leaving it idle.
                // A user stop explicitly cancels the request instead.
                self.wave_pending = false;
                if self.settings.extensions.wave_mode != mode
                    || !self.settings.queue.upcoming.is_empty()
                {
                    return;
                }
                match result.map(|mut tracks| { self.drop_blocked(&mut tracks); tracks }) {
                    Ok(tracks) if !tracks.is_empty() => {
                        self.settings.queue.replace(tracks);
                        self.settings.queue.set_context(Vec::new());
                        self.next(false);
                    }
                    Ok(_) => self.notice(t("Волна не нашла подходящих треков.")),
                    Err(error) => self.notice(error.message()),
                }
            }
            Event::ArtistData(id, provider, info) => {
                if let Some((artist_id, request)) = self.artist_data_active.get(&provider)
                    && id == *request
                {
                    if info.is_none() && self.artist_data.contains_key(&provider) {
                        // Failed refresh after a disk preview. Do not mask it with a negative cache entry.
                        return;
                    }
                    if self.artist_data_cache.len() >= 48 {
                        self.artist_data_cache.clear();
                    }
                    let lifetime = info.as_ref().map_or(Duration::from_secs(60), |info| info.cache_lifetime);
                    self.artist_data_cache
                        .insert((artist_id.clone(), provider), (Instant::now() + lifetime, info.clone()));
                    if let Some(info) = info {
                        self.artist_data.insert(provider, info);
                    }
                }
            }
            Event::CoverMotion(id, motion) => {
                if let Some((song, held)) = &mut self.stage_motion
                    && *song == id
                {
                    *held = motion;
                    self.changed();
                }
            }
            Event::Lyrics(id, result) if id == self.lyrics_id => {
                if let Err(error) = &result {
                    crate::journal::info("lyrics", format!("no lyrics for the current song: {error:?}"));
                }
                if let (Ok(lyrics), Some(track)) = (&result, &self.settings.queue.current) {
                    if self.lyrics_cache.len() >= 24
                        && let Some(key) = self
                            .lyrics_cache
                            .iter()
                            .min_by_key(|(_, (created, _))| *created)
                            .map(|(key, _)| key.clone())
                    {
                        self.lyrics_cache.remove(&key);
                    }
                    self.lyrics_cache.insert(
                        (track.id.clone(), track.store.clone()),
                        (Instant::now(), lyrics.clone()),
                    );
                }
                self.lyrics = Some(result);
            }
            Event::Notice(message) => self.notice(message),
            Event::AuthStage(stage) => self.login.stage(stage),
            Event::AuthFinished(result) if !self.recovery.restart_login => self.login.finish(result),
            _ => {}
        }
    }

    pub(super) fn send(&self, command: Command) {
        if let Some(engine) = &self.engine {
            engine.send(command);
        }
    }

    /// Asks for a newer release when the user allows it and a day has passed since the last time.
    pub(super) fn check_updates_when_due(&mut self) {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        if self.engine.is_none() || !self.settings.check_updates || !crate::update::due(self.settings.update_checked_at, now) {
            return;
        }
        self.check_updates();
    }

    pub(super) fn check_updates(&mut self) {
        if self.engine.is_none() || matches!(self.update_state, UpdateState::Checking | UpdateState::Installing) {
            return;
        }
        self.update_state = UpdateState::Checking;
        self.settings.update_checked_at = time::OffsetDateTime::now_utc().unix_timestamp();
        self.changed();
        self.send(Command::CheckUpdate);
    }

    pub(super) fn install_update(&mut self) {
        if self.engine.is_some() && !matches!(self.update_state, UpdateState::Checking | UpdateState::Installing)
            && let Some(release) = self.update.as_ref().filter(|r| r.installable())
        {
            self.update_state = UpdateState::Installing;
            self.send(Command::InstallUpdate(release.clone()));
        }
    }

    pub(super) fn notice(&mut self, text: &'static str) {
        // What the user was told is what they will describe: the log keeps it beside the cause.
        crate::journal::info("notice", text);
        self.notice = Some((text, Instant::now()));
    }

    pub(super) fn has_catalog(&self) -> bool {
        matches!(self.connection, Connection::Ready { store: Some(_), .. })
    }

    pub(super) fn navigate(&mut self, target: View) {
        if target != self.view {
            self.remember_view();
            self.view = target;
            self.artist_info = false;
            self.refresh();
            if target == View::Stats {
                self.refresh_statistics(false);
            }
        }
    }

    pub(super) fn open_collection(&mut self, collection: Collection) {
        if self.view == View::Collection && self.collection.as_ref() == Some(&collection) {
            return;
        }
        self.remember_view();
        self.collection = Some(collection);
        self.view = View::Collection;
        self.artist_info = false;
        self.refresh();
    }

    pub(super) fn open_artist_for(&mut self, track: &Track) {
        if self.has_catalog() && !track.artist.trim().is_empty() {
            self.open_track_collection(track, "artist-of-song", &track.artist);
        }
    }

    fn open_track_collection(&mut self, track: &Track, kind: &str, name: &str) {
        self.open_collection(Collection {
            id: track.id.clone(),
            kind: kind.into(),
            name: name.to_owned(),
            artist: String::new(),
            store: track.store.clone(),
            art: None,
            genre: String::new(),
            year: String::new(),
            explicit: false,
            artist_id: None,
            artist_credits: Vec::new(),
            release_date: String::new(),
            copyright: String::new(),
            track_count: None,
            editorial_summary: None,
            wide_art: false,
            small_art: false,
            portrait_art: None,
            biography: None,
            origin: None,
            born_or_formed: None,
            motion_square: None,
            motion_tall: None,
            motion_wide: None,
            name_logo: None,
            url: None,
            live: false,
            can_edit: false,
        });
    }

    fn location(&self) -> Location {
        Location {
            view: self.view,
            collection: self.collection.clone(),
            library_tab: self.library_tab,
        }
    }

    fn restore_location(&mut self, location: Location) {
        self.view = location.view;
        self.collection = location.collection;
        self.library_tab = location.library_tab;
        self.artist_info = false;
        self.refresh();
    }

    fn remember_view(&mut self) {
        if self.navigation.len() == 40 {
            self.navigation.remove(0);
        }
        self.navigation.push(self.location());
        self.forward.clear();
    }

    pub(super) fn go_back(&mut self) {
        if let Some(location) = self.navigation.pop() {
            self.forward.push(self.location());
            self.restore_location(location);
        }
    }

    pub(super) fn go_forward(&mut self) {
        if let Some(location) = self.forward.pop() {
            self.navigation.push(self.location());
            self.restore_location(location);
        }
    }

    pub(super) fn can_go_back(&self) -> bool {
        !self.navigation.is_empty()
    }

    pub(super) fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub(super) fn select_library_tab(&mut self, tab: LibraryTab) {
        self.open_library_tab(tab, false);
    }

    fn open_library_tab(&mut self, tab: LibraryTab, force: bool) {
        if self.view != View::Library || self.library_tab != tab {
            self.remember_view();
            self.view = View::Library;
            self.library_tab = tab;
            self.artist_info = false;
        } else if !force { return; }
        self.request_page(force);
    }

    pub(super) fn active_library_tab(&self) -> Option<LibraryTab> {
        if self.view == View::Library {
            Some(self.library_tab)
        } else if self.view == View::Collection
            && self
                .collection
                .as_ref()
                .is_some_and(|item| item.kind == "library-artists")
            && self.library_artists.is_some()
        {
            Some(LibraryTab::Artists)
        } else {
            None
        }
    }

    pub(super) fn open_current_album(&mut self) {
        if let Some(track) = self.settings.queue.current.clone()
            && track.playable()
            && self.has_catalog()
            && !track.album.is_empty()
        {
            self.open_track_collection(&track, "album-of-song", &track.album);
        }
    }

    /// Looks up the animated cover of the current song for the full-screen lyrics, once.
    pub(super) fn load_stage_motion(&mut self) {
        let Some(track) = self.settings.queue.current.clone() else { return };
        if !self.has_catalog() || self.stage_motion.as_ref().is_some_and(|(id, _)| *id == track.id) {
            return;
        }
        self.stage_motion = Some((track.id.clone(), None));
        if track.in_catalog() && !track.album.is_empty() {
            self.send(Command::CoverMotion(track));
        }
    }

    pub(super) fn changed(&mut self) {
        self.dirty = Some(Instant::now());
    }

    pub(super) fn settings_snapshot(&self) -> Settings {
        let mut settings = self.settings.clone();
        self.together.restore_personal_queue(&mut settings.queue.upcoming);
        settings
    }

    /// Keeps the place in the current song in a file of its own, so that a restart, even a
    /// forced one, comes back to it.
    pub(super) fn remember_position(&mut self) {
        if self.radio.is_some() || !matches!(self.state.status, Playback::Playing | Playback::Paused | Playback::Ended) {
            return;
        }
        let Some(track) = &self.settings.queue.current else { return };
        let position = if self.state.status == Playback::Ended { 0 } else { self.position() };
        if self.remembered.as_ref().is_some_and(|(id, at)| *id == track.id && at.abs_diff(position) < 2_000) {
            return;
        }
        let place = (track.id.clone(), position);
        write_position(&self.file, &place);
        self.remembered = Some(place);
    }

    /// Shows the current song where it was left; playing it goes on from there.
    pub(super) fn restore_position(&mut self) {
        let Some(track) = &self.settings.queue.current else { return };
        if let Some(position) = read_position(&self.file, &track.id, track.duration) {
            self.state.position = position;
            self.state.duration = track.duration;
        }
    }

    pub(super) fn save(&mut self) {
        if self.settings_write.is_some() || self.dirty.take().is_none() {
            return;
        }
        let snapshot = self.settings_snapshot();
        let path = self.file.clone();
        let (done, result) = std::sync::mpsc::channel();
        tokio::task::spawn_blocking(move || {
            let _ = done.send(snapshot.save(&path).is_ok());
        });
        self.settings_write = Some(result);
    }

    pub(super) fn poll_settings_write(&mut self) -> bool {
        let Some(write) = &self.settings_write else {
            return false;
        };
        let result = match write.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        };
        self.settings_write = None;
        // Keep a failed snapshot dirty for shutdown without retrying on every UI tick.
        self.retry_settings_on_close = !result;
        if !result {
            self.notice(t("Не удалось сохранить настройки и очередь."));
        }
        !result
    }

    pub(super) fn flush_settings(&mut self) {
        let failed = self
            .settings_write
            .take()
            .map_or(self.retry_settings_on_close, |write| write.recv() != Ok(true));
        self.retry_settings_on_close = false;
        if (self.dirty.take().is_some() || failed) && self.settings_snapshot().save(&self.file).is_err() {
            self.notice(t("Не удалось сохранить настройки и очередь."));
        }
    }

    pub(super) fn reconnect(&mut self) {
        self.stores.clear();
        self.stores_error = None;
        self.connection = Connection::Connecting(t("Проверяем Native Core…"));
        self.normalization_supported = None;
        self.send(Command::Connect(
            self.settings.core.clone(),
            self.effective_volume(),
            self.settings.prewarm,
        ));
        if self.settings.normalization != crate::model::Normalization::Off {
            self.send(Command::Normalization(self.settings.normalization));
        }
    }

    pub(super) fn retry_when_due(&mut self) {
        if !self.recovery.retry_at.is_some_and(|at| Instant::now() >= at) {
            return;
        }
        self.recovery.retry_at = None;
        match self.connection {
            Connection::Ready { .. } => self.send(Command::RetryCatalog),
            Connection::Fault(_) => self.reconnect(),
            _ => {}
        }
    }

    pub(super) fn cancel_interruption(&mut self) {
        self.recovery.interrupted = false;
        self.recovery.resume_until = None;
        self.recovery.restart_login = false;
    }

    fn restart_interrupted(&mut self) {
        let counted = self.logged_playback == Some(self.generation);
        if let Some(station) = self.radio.clone() {
            self.play_station(station);
        } else if let Some(track) = self.settings.queue.current.clone() {
            self.launch_at(track, self.state.position);
            if counted {
                self.logged_playback = Some(self.generation);
            }
            self.continue_station();
        }
    }

    pub(super) fn clear_catalog(&mut self) {
        self.playlists.disconnect();
        if matches!(self.confirmation, Some(Confirmation::RemovePlaylist(_))) { self.confirmation = None; }
        self.wave_pending = false;
        self.queue_check = None;
        self.forget_statistics();
        self.request += 1;
        self.pages.clear();
        self.page_query = None;
        self.page = None;
        self.refresh_artist_data();
        self.library_artists = None;
        self.pending_collection = None;
        self.play_activity.clear();
        self.play_source = None;
        self.favorite_index = None;
        self.favorite_overrides.clear();
        self.favorite_pending.clear();
        self.library_index = None;
        self.library_overrides.clear();
        self.library_pending.clear();
    }

    pub(super) fn collection_action(&mut self, item: Collection, action: CollectionAction) {
        if !self.playable() || !self.has_catalog() || !supports_collection_play(&item) {
            return;
        }
        self.pending_collection = None;
        let query = ViewQuery::Collection(Box::new(item.clone()));
        let local = self
            .page
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .filter(|page| {
                page.collection.as_ref().is_some_and(|current| {
                    current.id == item.id
                        && current.kind == item.kind
                        && current.store == item.store
                })
            })
            .cloned()
            .or_else(|| {
                self.pages
                    .iter()
                    .find(|(cached, _)| cached == &query)
                    .map(|(_, page)| page.clone())
            });
        if let Some(page) = local {
            self.finish_collection_action(&page, action);
        } else {
            self.collection_request += 1;
            self.pending_collection = Some(action);
            self.send(Command::CollectionTracks(
                self.collection_request,
                Box::new(item),
            ));
        }
    }

    fn finish_collection_action(&mut self, page: &Page, action: CollectionAction) {
        let tracks = page
            .groups
            .iter()
            .flat_map(|group| &group.tracks)
            .filter(|track| track.playable())
            .cloned()
            .collect::<Vec<_>>();
        self.notice = None;
        if tracks.is_empty() {
            self.notice(t("В подборке нет доступных треков."));
            return;
        }
        match action {
            CollectionAction::Playlist => self.choose_playlist(tracks),
            CollectionAction::Play | CollectionAction::Shuffle => {
                let source = page.collection.as_ref().map(|item| item.id.clone());
                let songs = tracks.clone();
                self.play_collection(tracks, matches!(action, CollectionAction::Shuffle));
                self.note_source(source, &songs);
            }
            CollectionAction::Next | CollectionAction::Append => {
                self.settings.queue.add(tracks, matches!(action, CollectionAction::Next));
                self.changed();
                self.notice(t("Треки добавлены в очередь."));
            }
        }
    }

    pub(super) fn playable(&self) -> bool {
        matches!(self.connection, Connection::Ready { .. })
    }

    pub(super) fn warm(&self, track: Track) {
        if self.settings.prewarm && matches!(self.state.status, Playback::Idle | Playback::Ended) {
            self.send(Command::Warm(track, self.settings.quality));
        }
    }

    pub(super) fn play(&mut self, track: Track) {
        if !self.playable() {
            self.notice(t("Подключите Apple Music в настройках."));
            return;
        }
        let track = self.settings.queue.start(track);
        self.launch(track);
    }

    pub(super) fn launch(&mut self, track: Track) {
        self.launch_at(track, 0);
    }

    pub(super) fn check_queue(&mut self) {
        if !self.has_catalog() || self.queue_check.as_ref().is_some_and(|check| check.running) {
            return;
        }
        self.queue_checks += 1;
        let replaced = self.queue_check.take().map(|check| check.replaced).unwrap_or_default();
        self.queue_check = Some(QueueCheck { request: self.queue_checks, running: true, replaced, ..QueueCheck::default() });
        self.send(Command::CheckQueue(self.queue_checks, self.settings.queue.upcoming.clone()));
        self.changed();
    }

    /// Replaces a gone song with the chosen edition, or takes it out of the queue.
    pub(super) fn settle_missing(&mut self, id: &str, choice: Option<usize>) {
        let Some(check) = self.queue_check.as_mut() else { return };
        let Some(at) = check.missing.iter().position(|(old, _)| old.id == id) else { return };
        let (old, editions) = check.missing.remove(at);
        let with = choice.and_then(|choice| editions.get(choice));
        if self.settings.queue.swap(&old.store, &old.id, with)
            && let Some(with) = with
        {
            check.replaced.push((old, with.id.clone()));
        }
        self.changed();
    }

    pub(super) fn undo_replacements(&mut self) {
        let Some(check) = self.queue_check.as_mut() else { return };
        for (old, new) in check.replaced.drain(..).rev() {
            self.settings.queue.swap(&old.store, &new, Some(&old));
        }
        self.changed();
    }

    /// Looks for the new ID of the song that plays, once, when the catalog has lost it.
    fn check_catalog_id(&mut self) {
        if self.state.status != Playback::Error || self.state.error.as_deref() != Some("trackUnavailable")
            || self.relinking.is_some()
        {
            return;
        }
        let track = self.settings.queue.current.clone()
            .filter(|track| self.radio.is_none() && track.in_catalog() && track.id == self.state.track_id);
        match track {
            Some(track) if self.relink_attempted.as_ref() != Some(&track.id) => {
                self.relinking = Some(track.id.clone());
                self.relink_attempted = Some(track.id.clone());
                self.send(Command::Relink(self.generation, Box::new(track)));
            }
            // Said once: the same state keeps arriving.
            _ if self.relinking_failed != Some(self.generation) => {
                self.relinking_failed = Some(self.generation);
                self.notice(CoreError::TrackUnavailable.message());
            }
            _ => {}
        }
    }

    pub(super) fn launch_at(&mut self, mut track: Track, position: u64) {
        // A song added to the queue again under its withdrawn ID.
        let id = self.settings.queue.playback_id(&track);
        if id != track.id {
            track.id = id.to_owned();
            track.url = None;
            self.settings.queue.current = Some(track.clone());
        }
        self.relinking = None;
        self.cancel_interruption();
        // A song started while the last one fades out, by its end, a skip or the Listen
        // Together host, fades in.
        let fade_in = self.fade_out.take().is_some();
        self.report_left(crate::catalog::PlayEndReason::TrackSkipped);
        self.radio = None;
        // Any song but the station's own ends a song station.
        if !self.settings.queue.playing_own() && self.station_flow.as_ref().is_some_and(|flow| !flow.plays(&track.id)) {
            self.station_flow = None;
        }
        self.pending_collection = None;
        self.pending_seek = None;
        self.skip_from = None;
        self.last_auto_seek = None;
        let position = self.markers_for(&track.id, track.duration)
            .map_or(position, |marks| marks.playable_position(position));
        self.wave_pending = false;
        self.generation += 1;
        self.state = State {
            status: Playback::Buffering,
            duration: track.duration,
            position,
            ..State::default()
        };
        self.seek = None;
        self.synced = Instant::now();
        self.refresh_cover_tone();
        if self.one_play_lyrics.as_ref().is_some_and(|(id, _)| *id != track.id) {
            self.one_play_lyrics = None;
        }
        if self.lyrics_open {
            self.refresh_lyrics();
        }
        self.changed();
        let (next, transition) = self.following(&track);
        self.transition_sent = (next.as_ref().map(|next| next.id.clone()), transition);
        self.told_next = next.iter().cloned().collect();
        self.tell_vocals(&track, next.as_ref(), transition);
        self.send(Command::Play {
            generation: self.generation,
            track,
            position,
            next: next.map(Box::new),
            quality: self.settings.quality,
            transition,
        });
        if fade_in {
            let over = Duration::from_secs(u64::from(self.settings.crossfade.min(crate::model::CROSSFADE_MAX)));
            self.send(Command::Fade { to: self.effective_volume(), over });
        }
    }

    pub(super) fn stop(&mut self) {
        if self.recovery.interrupted {
            self.cancel_interruption();
            self.state = State::default();
        }
        self.wave_pending = false;
        self.station_flow = None;
        self.pending_collection = None;
        self.pending_seek = None;
        self.seek = None;
        self.skip_from = None;
        self.last_auto_seek = None;
        self.report_left(crate::catalog::PlayEndReason::Stopped);
        // An Ended event already on its way must not advance the queue after Stop.
        self.end_gate.consume(self.generation, Playback::Ended);
        self.send(Command::Stop(self.generation));
        self.cancel_fade();
    }

    pub(super) fn toggle(&mut self) {
        self.cancel_fade();
        if self.recovery.interrupted {
            if self.has_catalog() {
                self.restart_interrupted();
            } else {
                self.recovery.resume_until = None;
                self.notice(self.connection_message());
            }
            return;
        }
        if !self.playable() {
            self.notice(t("Подключите Apple Music в настройках."));
            return;
        }
        match self.state.status {
            Playback::Playing | Playback::Paused | Playback::Buffering => {
                self.send(Command::Toggle)
            }
            _ => {
                if let Some(station) = self.radio.clone() {
                    self.play_station(station);
                } else if let Some(track) = self.settings.queue.current.clone() {
                    // Not yet played since the start or a stop: go on from where it was.
                    let position = if self.state.status == Playback::Idle { self.state.position } else { 0 };
                    self.launch_at(track, position);
                } else {
                    self.next(false);
                }
            }
        }
    }

    pub(super) fn next(&mut self, ended: bool) {
        if self.playable()
            && let Some(track) =
                self.settings
                    .queue
                    .next(ended, self.settings.repeat, self.settings.shuffle)
        {
            self.launch(track);
            self.continue_station();
        } else if self.playable() && self.continue_station() {
            // The station's next songs arrive with `Event::StationTracks`.
        } else if self.playable()
            && self.settings.extensions.wave_mode != WaveMode::Off
            && !self.wave_pending
            && self.settings.queue.current.is_some()
        {
            self.wave_pending = true;
            self.search_fill = None;
            // Enough to not hand the album or playlist just heard straight back.
            let recent = self
                .settings
                .queue
                .recent()
                .take(60)
                .map(|track| track.id.clone())
                .collect();
            self.send(Command::Wave(
                self.generation,
                self.settings.extensions.wave_mode,
                self.settings.queue.seeds(),
                recent,
                self.settings.blocked_artists.clone(),
            ));
        }
    }

    pub(super) fn refresh_artist_data(&mut self) {
        let extensions = &self.settings.extensions;
        let source = extensions.artist_listeners;
        let artist = self.page.as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(|page| Some((page, page.collection.as_ref()?)))
            .filter(|(_, item)| self.view == View::Collection && item.kind == "artists" && extensions.artist_data);
        for provider in Provider::ALL {
            let target = artist.filter(|_| provider.enabled(source) && provider.allowed(extensions.artist_providers));
            let previous = self.artist_data_active.get(&provider).map(|(id, _)| id.as_str());
            if previous == target.map(|(_, item)| item.id.as_str()) {
                continue;
            }
            self.artist_data_request += 1;
            let request = self.artist_data_request;
            self.artist_data.remove(&provider);
            self.artist_data_active.remove(&provider);

            let lookup = target.and_then(|(page, artist)| {
                self.artist_data_active.insert(provider, (artist.id.clone(), request));
                let key = (artist.id.clone(), provider);
                if let Some((_, info)) = self.artist_data_cache.get(&key)
                    .filter(|(expires, _)| Instant::now() < *expires)
                {
                    if let Some(info) = info {
                        self.artist_data.insert(provider, info.clone());
                    }
                    return None;
                }
                let songs = page.groups.iter()
                    .filter(|group| group.title == ArtistSection::TopSongs.title())
                    .flat_map(|group| &group.tracks)
                    .take(20)
                    .map(|track| track.title.clone())
                    .collect();
                Some(Lookup {
                    apple_id: artist.id.clone(),
                    name: artist.name.clone(),
                    songs,
                })
            });
            self.send(Command::ArtistData(request, provider, lookup));
        }
    }

    /// Back, as on every player: a few seconds into the song it starts the song again; a press
    /// near its start goes to the song before.
    pub(super) fn previous(&mut self) {
        if !self.playable() || self.radio.is_some() {
            return;
        }
        let first = self.current_markers().map_or(0, |m| m.playable_position(0));
        if matches!(self.state.status, Playback::Playing | Playback::Paused)
            && self.position().saturating_sub(first) > RESTART_AFTER_MS
        {
            self.seek_to(first);
        } else if let Some(track) = self.settings.queue.previous() {
            self.launch(track);
        }
    }

    pub(super) fn track_action(&mut self, track: &Track, action: TrackAction) {
        match action {
            TrackAction::Play => self.play(track.clone()),
            TrackAction::Playlist => self.choose_playlist(vec![track.clone()]),
            TrackAction::Next => {
                self.settings.queue.add([track.clone()], true);
                self.changed();
                self.notice(t("Трек будет следующим в очереди."));
            }
            TrackAction::Queue => {
                self.settings.queue.add([track.clone()], false);
                self.changed();
                self.notice(t("Трек добавлен в очередь."));
            }
            TrackAction::Favorite => self.toggle_favorite(FavoriteTarget::Song(track.clone())),
            TrackAction::Library => self.toggle_library(FavoriteTarget::Song(track.clone())),
            TrackAction::Artist => self.open_artist_for(track),
            TrackAction::Album => self.open_track_collection(track, "album-of-song", &track.album),
            TrackAction::Jump(index) => {
                if self.playable()
                    && let Some(track) = self.settings.queue.jump(index)
                {
                    self.launch(track);
                }
            }
            TrackAction::Remove(index) => {
                if index < self.settings.queue.upcoming.len() {
                    self.settings.queue.upcoming.remove(index);
                    self.changed();
                }
            }
        }
    }

    /// Adds the item to the Apple Music favorites, or removes it when it is one. The control
    /// shows the new state at once and returns to the old one if Apple Music refuses.
    pub(super) fn toggle_favorite(&mut self, target: FavoriteTarget) {
        if !self.has_catalog() {
            self.notice(FAVORITES_SIGN_IN);
            return;
        }
        let Some(key) = target.key() else {
            self.notice(ApiError::NotInCatalog.message());
            return;
        };
        if self.favorite_pending.contains(&key) {
            return;
        }
        let wanted = !self.is_favorite(&target);
        self.favorite_pending.insert(key.clone());
        self.favorite_overrides.insert(key, (wanted, Instant::now()));
        self.send(Command::Favorite(target, wanted));
    }

    pub(super) fn is_favorite(&self, target: &FavoriteTarget) -> bool {
        match target {
            FavoriteTarget::Song(track) => self.remote_favorite(track),
            FavoriteTarget::Collection(item) => self.collection_favorite(item),
        }
    }

    /// Whether the item was taken out of the favorites in this session (the Favorites page
    /// hides it before Apple Music's list catches up).
    pub(super) fn unfavorited(&self, key: Option<FavoriteKey>) -> bool {
        key.is_some_and(|key| self.favorite_override(&key) == Some(false))
    }

    fn favorite_override(&self, key: &FavoriteKey) -> Option<bool> {
        let (wanted, changed) = self.favorite_overrides.get(key)?;
        (self.favorite_pending.contains(key) || changed.elapsed() < FAVORITE_GRACE).then_some(*wanted)
    }

    pub(super) fn remote_favorite(&self, track: &Track) -> bool {
        let Some(key) = FavoriteKey::song(track) else {
            return false;
        };
        if let Some(state) = self.favorite_override(&key) {
            return state;
        }
        if matches!(&self.connection, Connection::Ready { store: Some(store), .. }
            if store == &track.store || track.store.is_empty())
            && let Some(index) = &self.favorite_index
        {
            return index.contains(&key);
        }
        track.in_favorites == Some(true)
    }

    pub(super) fn collection_favorite(&self, item: &Collection) -> bool {
        let Some(key) = FavoriteKey::collection(item) else {
            return false;
        };
        // A library artist also carries its catalog id, the one the favorite is stored under.
        let catalog = (item.kind == "library-artists")
            .then(|| item.artist_id.clone())
            .flatten()
            .map(|id| FavoriteKey { kind: key.kind, id });
        let keys = std::iter::once(&key).chain(catalog.as_ref());
        if let Some(state) = keys.clone().find_map(|key| self.favorite_override(key)) {
            return state;
        }
        self.favorite_index
            .as_ref()
            .is_some_and(|index| keys.into_iter().any(|key| index.contains(key)))
    }

    pub(super) fn favorite_control(&self, target: &FavoriteTarget) -> FavoriteControl {
        let key = target.key();
        let active = self.has_catalog() && self.is_favorite(target);
        let busy = key.as_ref().is_some_and(|key| self.favorite_pending.contains(key));
        let label = if active {
            t("Убрать из избранного Apple Music")
        } else {
            t("В избранное Apple Music")
        };
        let tooltip = if !self.has_catalog() {
            t(FAVORITES_SIGN_IN)
        } else if key.is_none() {
            t("Этого нет в каталоге Apple Music, поэтому его нельзя добавить в избранное")
        } else {
            label
        };
        FavoriteControl { active, busy, enabled: self.has_catalog() && key.is_some() && !busy, label, tooltip }
    }

    pub(super) fn toggle_library(&mut self, target: FavoriteTarget) {
        let wanted = !self.in_library(&target);
        self.request_library_change(target, wanted);
    }

    /// Honor the action the user saw, even when the library index has since refreshed.
    pub(super) fn request_library_change(&mut self, target: FavoriteTarget, wanted: bool) {
        if !self.has_catalog() {
            self.notice(t(LIBRARY_SIGN_IN));
            return;
        }
        let Some(key) = target.library_key() else {
            self.notice(library_error(ApiError::NotInCatalog));
            return;
        };
        if self.library_pending.contains(&key) || wanted == self.in_library(&target) {
            return;
        }
        // A catalog playlist can resolve to the user's own library playlist.
        if key.kind == crate::catalog::FavoriteKind::Playlist && !wanted {
            if !self.playlists.busy() && self.confirmation.is_none()
                && let FavoriteTarget::Collection(item) = target
            {
                self.confirmation = Some(Confirmation::RemovePlaylist(item));
            }
            return;
        }
        self.send_library_change(target, key, wanted);
    }

    pub(super) fn confirm_playlist_removal(&mut self, expected: &Collection) {
        if !matches!(&self.confirmation, Some(Confirmation::RemovePlaylist(item)) if item.as_ref() == expected) {
            return;
        }
        let Some(Confirmation::RemovePlaylist(item)) = self.confirmation.take() else { return };
        let target = FavoriteTarget::Collection(item);
        let state = self.library_control(&target);
        if state.active && state.enabled
            && let Some(key) = target.library_key()
            && key.kind == crate::catalog::FavoriteKind::Playlist
        {
            self.send_library_change(target, key, false);
        }
    }

    fn send_library_change(&mut self, target: FavoriteTarget, key: FavoriteKey, wanted: bool) {
        self.library_pending.insert(key.clone());
        self.library_overrides.insert(key, (wanted, Instant::now()));
        self.send(Command::Library(target, wanted));
    }

    pub(super) fn has_library_removals(&self) -> bool {
        self.library_overrides.keys().any(|key| self.library_override(key) == Some(false))
    }

    /// Whether the item was removed from the library in this session.
    pub(super) fn removed_from_library(&self, key: Option<FavoriteKey>) -> bool {
        key.is_some_and(|key| self.library_override(&key) == Some(false))
    }

    fn library_override(&self, key: &FavoriteKey) -> Option<bool> {
        let (wanted, changed) = self.library_overrides.get(key)?;
        (self.library_pending.contains(key) || changed.elapsed() < FAVORITE_GRACE).then_some(*wanted)
    }

    pub(super) fn in_library(&self, target: &FavoriteTarget) -> bool {
        let Some(key) = target.library_key() else {
            return false;
        };
        if let Some(state) = self.library_override(&key) {
            return state;
        }
        if let FavoriteTarget::Collection(item) = target
            && item.kind.starts_with("library-")
        {
            return true;
        }
        if let FavoriteTarget::Song(track) = target
            && track.date_added.is_some()
        {
            return true;
        }
        self.library_index.as_ref().is_some_and(|index| index.contains(&key))
    }

    pub(super) fn library_control(&self, target: &FavoriteTarget) -> FavoriteControl {
        let key = target.library_key();
        let active = self.has_catalog() && self.in_library(target);
        let removing_playlist = active && key.as_ref().is_some_and(|k| k.kind == crate::catalog::FavoriteKind::Playlist);
        let busy = key.as_ref().is_some_and(|key| self.library_pending.contains(key))
            || (self.playlists.busy() && removing_playlist);
        let label = if removing_playlist {
            t("Удалить плейлист из медиатеки…")
        } else if active {
            t("Удалить из медиатеки Apple Music")
        } else {
            t("Добавить в медиатеку Apple Music")
        };
        let tooltip = if !self.has_catalog() {
            t(LIBRARY_SIGN_IN)
        } else if key.is_none() {
            t("Этого нет в каталоге Apple Music, поэтому его нельзя добавить в медиатеку")
        } else {
            label
        };
        FavoriteControl {
            active,
            busy,
            enabled: self.has_catalog() && key.is_some() && !busy,
            label,
            tooltip,
        }
    }

    pub(super) fn play_collection(&mut self, tracks: Vec<Track>, shuffle: bool) {
        if !self.playable() || tracks.is_empty() {
            return;
        }
        self.replace_queue(tracks, shuffle);
    }

    pub(super) fn play_library_from<'a>(&mut self, ordered: impl Iterator<Item = &'a Track> + Clone, index: usize) {
        let Some(current) = ordered.clone()
            .nth(index)
            .filter(|track| track.playable() && self.playable())
        else {
            return;
        };
        let mut whole: Vec<Track> = ordered.clone().filter(|track| track.playable()).cloned().collect();
        self.drop_blocked(&mut whole);
        let shuffle = self.settings.shuffle;
        let start = if shuffle { 0 } else { index + 1 };
        let mut tracks = ordered
            .skip(start)
            .enumerate()
            .filter(|(offset, track)| start + offset != index && track.playable())
            .map(|(_, track)| track.clone())
            .collect::<Vec<_>>();
        if shuffle {
            use rand::seq::SliceRandom;
            tracks.shuffle(&mut rand::rng());
        }
        // A song picked by hand plays even when its artist is blocked.
        self.drop_blocked(&mut tracks);
        tracks.insert(0, current.clone());
        self.replace_library_queue(tracks);
        // Repeat All goes round the whole list, the songs before this one too.
        self.settings.queue.set_context(whole);
        self.changed();
    }

    fn note_source(&mut self, id: Option<String>, tracks: &[Track]) {
        self.play_source = id.map(|id| (id, tracks.iter().map(|track| track.id.clone()).collect()));
    }

    /// The album or playlist whose page is open.
    fn open_source(&self) -> Option<String> {
        self.collection.as_ref().filter(|_| self.view == View::Collection).map(|item| item.id.clone())
    }

    pub(super) fn replace_library_queue(&mut self, tracks: Vec<Track>) {
        self.note_source(self.open_source(), &tracks);
        self.settings.queue.replace(tracks);
        self.next(false);
    }

    /// Leaves out the songs of blocked artists.
    pub(super) fn drop_blocked(&self, tracks: &mut Vec<Track>) {
        tracks.retain(|track| !crate::model::track_blocked(&self.settings.blocked_artists, track));
    }

    pub(super) fn artist_blocked(&self, id: &str, name: &str) -> bool {
        self.settings.blocked_artists.iter().any(|blocked| blocked.is(id, name))
    }

    /// Blocks the artist or lets them back. Their songs leave what is up next, though not the
    /// listener's own queue, and one that is playing gives way.
    pub(super) fn toggle_blocked(&mut self, id: String, name: String) {
        if self.artist_blocked(&id, &name) {
            self.settings.blocked_artists.retain(|blocked| !blocked.is(&id, &name));
            self.notice(t("Артист разблокирован."));
        } else {
            self.settings.blocked_artists.push(crate::model::BlockedArtist { name, id });
            let blocked = self.settings.blocked_artists.clone();
            let out = |track: &Track| crate::model::track_blocked(&blocked, track);
            self.settings.queue.drop_from_rest(out);
            let playing = self.settings.queue.current.as_ref().is_some_and(out);
            if playing && matches!(self.state.status, Playback::Playing | Playback::Buffering) {
                self.next(false);
            }
            self.notice(t("Артист заблокирован: его песни будут пропускаться."));
        }
        self.changed();
    }

    pub(super) fn replace_queue(&mut self, mut tracks: Vec<Track>, shuffle: bool) {
        self.drop_blocked(&mut tracks);
        if tracks.is_empty() {
            return;
        }
        self.note_source(self.open_source(), &tracks);
        self.settings.shuffle = shuffle;
        if shuffle {
            use rand::seq::SliceRandom;
            tracks.shuffle(&mut rand::rng());
        }
        self.settings.queue.replace(tracks);
        self.next(false);
    }

    pub(super) fn refresh_lyrics(&mut self) {
        self.lyrics_id += 1;
        self.lyrics = None;
        let track = self
            .settings
            .queue
            .current
            .clone()
            .filter(|_| self.lyrics_open);
        if let Some(track) = &track
            && let Some((id, lyrics)) = &self.one_play_lyrics
            && *id == track.id
        {
            self.lyrics = Some(Ok(lyrics.clone()));
            self.send(Command::Lyrics(self.lyrics_id, None, self.settings.spicy_lyrics));
        } else if let Some(track) = &track
            && let Some((_, lyrics)) = self
                .lyrics_cache
                .get(&(track.id.clone(), track.store.clone()))
                .filter(|(created, _)| created.elapsed() < Duration::from_secs(1800))
        {
            self.lyrics = Some(Ok(lyrics.clone()));
            self.send(Command::Lyrics(
                self.lyrics_id,
                None,
                self.settings.spicy_lyrics,
            ));
        } else {
            self.send(Command::Lyrics(
                self.lyrics_id,
                track,
                self.settings.spicy_lyrics,
            ));
        }
    }

    /// Takes the TTML file chosen for the song `id`: kept for it, or for this playback.
    pub(super) fn import_lyrics(&mut self, id: String, path: &std::path::Path, keep: bool) {
        use crate::lyrics::custom;
        let Some((text, lyrics)) = custom::open(path) else {
            self.notice(crate::i18n::n_("В этом файле нет текста TTML."));
            return;
        };
        if keep {
            let song = self.settings.queue.current.iter()
                .chain(&self.settings.queue.upcoming)
                .find(|track| track.id == id);
            let store = song.map_or_else(String::new, |track| track.store.clone());
            let name = song.map_or_else(String::new, |track| format!("{} — {}", track.artist, track.title));
            if let Err(error) = custom::keep(&store, &id, &text, &name) {
                crate::journal::warn("lyrics", format!("could not keep the file: {error}"));
                self.notice(crate::i18n::n_("Не удалось сохранить текст."));
                return;
            }
            self.one_play_lyrics = None;
        } else {
            self.one_play_lyrics = Some((id.clone(), Arc::new(lyrics)));
        }
        self.reload_lyrics(&id);
    }

    /// Back to the services' lyrics for the song `id`.
    pub(super) fn drop_own_lyrics(&mut self, store: &str, id: &str) {
        self.one_play_lyrics = None;
        if let Err(error) = crate::lyrics::custom::forget_song(store, id) {
            crate::journal::warn("lyrics", format!("could not remove the file: {error}"));
        }
        self.reload_lyrics(id);
    }

    /// Removes these kept files.
    pub(super) fn drop_kept_lyrics(&mut self, keys: &[String]) {
        for key in keys {
            if let Err(error) = crate::lyrics::custom::forget(key) {
                crate::journal::warn("lyrics", format!("could not remove the file: {error}"));
            }
            self.reload_lyrics(crate::lyrics::custom::id_of(key));
        }
    }

    /// Asks Apple Music what the songs of these kept files are called.
    pub(super) fn name_kept_lyrics(&mut self, keys: Vec<String>) {
        if !keys.is_empty() {
            self.send(Command::LyricNames(keys));
        }
    }

    pub(super) fn find_cover(&mut self, album: Collection, link: String) {
        self.send(Command::CoverLink(Box::new(album), link));
    }

    /// Sets or takes back the listener's own cover for an uploaded album, also on the songs
    /// already loaded.
    pub(super) fn set_cover(&mut self, album: &Collection, picture: Option<String>) {
        let key = crate::covers::key(&album.artist, &album.name);
        match &picture {
            Some(picture) => { self.settings.cover_links.insert(key.clone(), picture.clone()); }
            None => { self.settings.cover_links.remove(&key); }
        }
        crate::covers::set_all(&self.settings.cover_links);
        if let Some(picture) = picture {
            let mine = |track: &&mut Track| track.uploaded() && crate::covers::key(&track.artist, &track.album) == key;
            let queue = &mut self.settings.queue;
            for track in queue.current.iter_mut().chain(queue.upcoming.iter_mut()).filter(mine) {
                track.art = Some(picture.clone());
            }
            if let Some(shown) = self.collection.as_mut().filter(|shown| shown.kind == album.kind && shown.id == album.id) {
                shown.art = Some(picture);
            }
        }
        self.changed();
        // The pages are read again, with the new picture.
        self.request_page(true);
    }

    /// Plays the song of a kept file. The queue stays as it is.
    pub(super) fn play_kept_lyrics(&mut self, key: String) {
        if !self.playable() {
            self.notice(t("Подключите Apple Music в настройках."));
            return;
        }
        self.send(Command::LyricSong(key));
    }

    /// A song picked in the search: songs like it take the place of what was to come. The
    /// listener's own queue stays.
    pub(super) fn play_from_search(&mut self, track: Track) {
        self.play(track.clone());
        if !self.playable() {
            return;
        }
        self.search_fill = Some(self.generation);
        self.send(Command::Wave(
            self.generation,
            WaveMode::Flow,
            vec![track],
            self.settings.queue.recent().take(16).map(|track| track.id.clone()).collect(),
            self.settings.blocked_artists.clone(),
        ));
    }

    pub(super) fn plays_own_lyrics_once(&self, id: &str) -> bool {
        self.one_play_lyrics.as_ref().is_some_and(|(own, _)| own == id)
    }

    fn reload_lyrics(&mut self, id: &str) {
        self.lyrics_cache.retain(|(cached, _), _| cached != id);
        self.refresh_lyrics();
    }

    pub(super) fn toggle_lyrics(&mut self) {
        self.lyrics_open = !self.lyrics_open;
        if !self.lyrics_open {
            self.lyrics_stage = false;
        }
        if self.lyrics_open {
            self.queue_panel_open = false;
        }
        self.refresh_lyrics();
    }

    pub(super) fn toggle_queue_panel(&mut self) {
        self.queue_panel_open = !self.queue_panel_open;
        if self.queue_panel_open && self.lyrics_open {
            self.toggle_lyrics();
        }
    }

    pub(super) fn connection_message(&self) -> &'static str {
        if self.recovery.retry_at.is_some() {
            return match self.connection {
                Connection::Ready { .. } => t("Каталог недоступен. Повторим подключение автоматически."),
                _ => t("Восстанавливаем соединение с плеером…"),
            };
        }
        match &self.connection {
            Connection::Connecting(message) => message,
            Connection::Ready {
                catalog_error: Some(error),
                ..
            } => error.message(),
            Connection::Ready { .. } => t("Аккаунт Apple Music подключён."),
            Connection::SignedOut { .. } => {
                t("Войдите в Apple Music, чтобы слушать музыку с подпиской.")
            }
            Connection::Fault(error) => error.message(),
            Connection::ProtectionFailed => {
                t("Windows не смогла включить EFS для папки сессии. Выберите доступную папку на локальном диске NTFS.")
            }
        }
    }

    pub(super) fn duration(&self) -> u64 {
        if self.radio.is_some() {
            return 0;
        }
        if self.state.duration > 0 {
            self.state.duration
        } else {
            self.settings
                .queue
                .current
                .as_ref()
                .map_or(0, |track| track.duration)
        }
    }

    pub(super) fn position(&self) -> u64 {
        let elapsed = if self.state.status == Playback::Playing {
            self.synced.elapsed().as_millis() as u64
        } else {
            0
        };
        // The core's numbers are not trusted to leave room for the elapsed time.
        self.clamp_position(self.state.position.saturating_add(elapsed))
    }

    fn clamp_position(&self, ms: u64) -> u64 {
        match self.duration() {
            0 => ms,
            duration => ms.min(duration),
        }
    }

    pub(super) fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.settings.volume
        }
    }

    /// The song to come after `current`, and how the two should pass into each other.
    fn following(&self, current: &Track) -> (Option<Track>, Transition) {
        let next = self.settings.queue.upcoming.first().filter(|_| self.settings.repeat != Repeat::One);
        let transition = next.map_or(Transition::None, |next| self.transition_between(current, next));
        let next = next.filter(|_| self.settings.prewarm || transition != Transition::None);
        (next.cloned(), transition)
    }

    fn transition_between(&self, current: &Track, next: &Track) -> Transition {
        // Songs that must end where they end, or that another listener controls.
        let held = !self.transitions_supported
            || self.sleep == Some(SleepTimer::AfterSong)
            || self.together.service.role().is_some()
            || !next.in_catalog()
            || current.same_song(next)
            || self.markers_for(&current.id, current.duration).is_some()
            || self.markers_for(&next.id, next.duration).is_some();
        if held {
            return Transition::None;
        }
        if self.settings.automix {
            // An album played in order keeps the way from song to song its makers gave it.
            let album = !self.settings.shuffle
                && !current.album.is_empty()
                && current.album == next.album
                && !next.queued;
            return if album { Transition::None } else { Transition::AutoMix };
        }
        match self.settings.crossfade.min(crate::model::CROSSFADE_MAX) {
            0 => Transition::None,
            seconds => Transition::Crossfade(seconds),
        }
    }

    /// Lets the core know where two songs are sung before it mixes them.
    fn tell_vocals(&mut self, current: &Track, next: Option<&Track>, transition: Transition) {
        if transition != Transition::AutoMix {
            return;
        }
        for track in [Some(current), next].into_iter().flatten() {
            if self.vocals_asked.contains(&track.id) {
                continue;
            }
            self.vocals_asked.push_back(track.id.clone());
            if self.vocals_asked.len() > 32 {
                self.vocals_asked.pop_front();
            }
            self.send(Command::Vocals(Box::new(track.clone()), self.settings.spicy_lyrics));
        }
    }

    /// Keeps the core's idea of the next song up to date with the queue and the settings.
    fn sync_transition(&mut self) {
        if self.radio.is_some() || !matches!(self.state.status, Playback::Playing | Playback::Paused) {
            return;
        }
        let Some(current) = self.settings.queue.current.clone() else { return };
        let (next, transition) = self.following(&current);
        let wanted = (next.as_ref().map(|next| next.id.clone()), transition);
        if wanted == self.transition_sent {
            return;
        }
        self.transition_sent = wanted;
        self.tell_vocals(&current, next.as_ref(), transition);
        if let Some(next) = &next
            && !self.told_next.iter().any(|told| told.id == next.id)
        {
            self.told_next.push(next.clone());
        }
        if self.transitions_supported {
            self.send(Command::Next { generation: self.generation, next: next.map(Box::new), transition });
        }
    }

    /// The core overlapped the playing song with `id` and that one is now heard: the queue
    /// moves on as if the song had ended, without starting anything.
    fn pass_into(&mut self, id: &str) {
        let Some(told) = self.told_next.iter().find(|track| track.id == id).cloned() else { return };
        // A transition may leave out the quiet end of the song; it was heard all the same.
        self.log_heard();
        let records = self.play_activity.on_ended(now_ms());
        self.report_plays(records);
        let queue = &mut self.settings.queue;
        match queue.upcoming.iter().position(|track| track.id == id) {
            Some(index) => queue.jump(index),
            // It was taken out of the queue while the two were already overlapping.
            None => Some(queue.start(told)),
        };
        self.logged_playback = None;
        self.advanced = true;
        self.fade_out = None;
        self.pending_seek = None;
        self.seek = None;
        self.skip_from = None;
        self.last_auto_seek = None;
        self.transition_sent = (None, Transition::None);
        self.told_next.clear();
        self.refresh_cover_tone();
        self.one_play_lyrics = None;
        if self.lyrics_open {
            self.refresh_lyrics();
        }
        self.changed();
        self.continue_station();
    }

    /// Starts fading out the end of the song when it is within the crossfade, so the next one
    /// can fade in. This is for where the core cannot overlap the two.
    pub(super) fn check_crossfade(&mut self) {
        self.sync_transition();
        // A transition that is ready makes its own way; so will one still being made.
        if self.state.transition.is_some() {
            self.cancel_fade();
            return;
        }
        let window = u64::from(self.settings.crossfade.min(crate::model::CROSSFADE_MAX)) * 1000;
        if self.state.status != Playback::Playing {
            return;
        }
        // AutoMix decides by itself, also when it is better to leave the songs as they are.
        let automix = self.settings.automix && self.transitions_supported;
        if window == 0 || automix || self.radio.is_some() || self.settings.repeat == Repeat::One {
            self.cancel_fade();
            return;
        }
        let duration = self.duration();
        let marks = self.current_markers();
        let remaining_at = |at| marks.map_or_else(
            || duration.saturating_sub(at),
            |m| m.remaining(at, duration),
        );
        let remaining = remaining_at(self.position());
        // Short sections would spend most of their audible time fading.
        if remaining > window || remaining_at(0) < window * 3 {
            self.cancel_fade();
            return;
        }
        if self.fade_out == Some(self.generation) {
            return;
        }
        self.fade_out = Some(self.generation);
        self.send(Command::Fade { to: 0.0, over: Duration::from_millis(remaining) });
    }

    pub(super) fn set_sleep(&mut self, sleep: Option<SleepTimer>) {
        self.sleep = sleep;
    }

    /// Pauses playback once the sleep timer's time has come; returns whether it did.
    pub(super) fn check_sleep_timer(&mut self) -> bool {
        let Some(SleepTimer::At(deadline)) = self.sleep else { return false };
        if Instant::now() < deadline {
            return false;
        }
        self.sleep = None;
        self.recovery.resume_until = None;
        if self.playback_running() {
            self.toggle();
        }
        self.notice(t("Таймер сна: музыка остановлена."));
        true
    }

    /// Brings the volume back when the listener interrupts a fading ending.
    pub(super) fn cancel_fade(&mut self) {
        if self.fade_out.take().is_some() {
            self.send(Command::Volume(self.effective_volume()));
        }
    }

    pub(super) fn set_volume(&mut self, volume: f32) {
        let previous = self.effective_volume();
        self.muted = false;
        if self.settings.volume != volume {
            self.settings.volume = volume;
            self.changed();
        }
        if previous != self.effective_volume() {
            self.send(Command::Volume(volume));
        }
    }

    pub(super) fn playback_running(&self) -> bool {
        matches!(self.state.status, Playback::Playing | Playback::Buffering)
    }

    pub(super) fn clear_queue(&mut self) {
        self.settings.queue.clear_rest();
        self.changed();
    }

    pub(super) fn clear_own_queue(&mut self) {
        self.settings.queue.clear_own();
        self.changed();
    }

    /// Whether a song is loading, or one has ended and another is about to start.
    fn between_songs(&self) -> bool {
        match self.state.status {
            Playback::Buffering => true,
            Playback::Ended => !self.settings.queue.upcoming.is_empty() || self.settings.repeat != Repeat::Off,
            _ => false,
        }
    }

    /// Notes what the core says is heard, for Apple Music's listening history.
    fn follow_play(&mut self) {
        if self.radio.is_some() {
            return;
        }
        let records = match self.state.status {
            Playback::Playing => {
                let Some(track) = self.settings.queue.current.clone() else { return };
                let context = crate::catalog::PlayActivityContext {
                    storefront: match &self.connection {
                        Connection::Ready { store: Some(store), .. } => store.clone(),
                        _ => self.settings.region.clone(),
                    },
                    mode: crate::catalog::PlayModeSnapshot {
                        repeat: self.settings.repeat,
                        shuffle: self.settings.shuffle,
                        autoplay: self.settings.extensions.wave_mode != WaveMode::Off,
                    },
                    container_id: self.play_source.as_ref()
                        .filter(|(_, songs)| songs.contains(&track.id))
                        .map(|(id, _)| id.clone()),
                };
                self.play_activity.on_playing(&track, self.state.position, self.duration(), &context, now_ms())
            }
            Playback::Paused => self.play_activity.on_paused(self.state.position, now_ms()),
            Playback::Ended => self.play_activity.on_ended(now_ms()),
            _ => return,
        };
        self.report_plays(records);
    }

    /// The song being heard is left before its end.
    pub(super) fn report_left(&mut self, reason: crate::catalog::PlayEndReason) {
        if matches!(reason, crate::catalog::PlayEndReason::TrackSkipped) {
            self.log_left();
        }
        let records = self.play_activity.on_skipped(reason, self.position(), now_ms());
        self.report_plays(records);
    }

    fn report_plays(&self, records: Vec<crate::catalog::PlayActivityRecord>) {
        if self.settings.apple_play_activity && self.has_catalog() && !records.is_empty() {
            self.send(Command::PlayActivity(records));
        }
    }

    pub(super) fn update_presence(&self) {
        let Some(engine) = &self.engine else { return };
        // Between two songs the last one stays up, at its end, rather than the status
        // blinking off while the next one loads.
        if self.settings.discord_enabled && self.between_songs() {
            return;
        }
        let station = self.radio.as_ref().map(crate::radio::Station::as_track);
        let song = (self.state.status == Playback::Playing)
            .then_some(station.as_ref().or(self.settings.queue.current.as_ref()))
            .flatten();
        let playback_ms = song.and_then(|_| {
            let duration = self.duration();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            let start = (now.as_millis() as u64).saturating_sub(self.position());
            (duration > 0).then_some((start, start.saturating_add(duration)))
        });
        let next = discord::presence(&self.settings, song, playback_ms);
        engine.presence.send_if_modified(|previous| {
            let changed = !discord::same(previous, &next);
            if changed {
                *previous = next;
            }
            changed
        });
    }
    pub(super) fn open_section(&mut self, artist: Collection, section: ArtistSection) {
        self.remember_view();
        self.collection = Some(artist);
        self.view = View::ArtistSection(section);
        self.refresh();
    }

    pub(super) fn seek_to(&mut self, position: u64) {
        if self.radio.is_some() { return; }
        let position = self.clamp_position(position);
        let position = self.current_markers().map_or(position, |m| m.playable_position(position));
        if self.state.status == Playback::Buffering {
            self.pending_seek = Some((self.generation, position));
            return;
        }
        self.cancel_fade();
        self.last_auto_seek = None;
        let records = self.play_activity.on_seek(self.position(), position, now_ms());
        self.report_plays(records);
        self.state.position = position;
        self.synced = Instant::now();
        if self.recovery.interrupted {
            return;
        }
        self.send(Command::Seek {
            position,
            quality: self.settings.quality,
        });
    }

    pub(super) fn seek_from_lyrics(&mut self, position: u64) {
        if self.radio.is_some() { return; }
        match self.state.status {
            Playback::Playing | Playback::Paused | Playback::Buffering => self.seek_to(position),
            _ => {
                if self.playable()
                    && let Some(track) = self.settings.queue.current.clone().filter(Track::playable)
                {
                    let position = if track.duration > 0 {
                        position.min(track.duration)
                    } else {
                        position
                    };
                    self.launch_at(track, position);
                }
            }
        }
    }

    pub(super) fn markers_enabled(&self) -> bool {
        self.settings.extensions.loopy_loop && self.radio.is_none()
            && self.together.service.role() != Some(crate::listen_together::Role::Guest)
    }

    fn markers_for(&self, id: &str, duration: u64) -> Option<&LoopMarkers> {
        if !self.markers_enabled() { return None; }
        self.settings.extensions.loopy_tracks.get(id).filter(|m| m.valid(duration))
    }

    pub(super) fn current_markers(&self) -> Option<&LoopMarkers> {
        self.markers_for(&self.settings.queue.current.as_ref()?.id, self.duration())
    }

    /// Wake at the next boundary even when the core reports only every few hundred ms.
    pub(super) fn marker_delay(&self) -> Duration {
        let idle = Duration::from_millis(400);
        if self.state.status != Playback::Playing { return idle; }
        let Some(m) = self.current_markers() else { return idle };
        let now = self.position();
        let next = m.skips.iter().map(|s| s.0).chain(m.end).filter(|&p| p > now).min();
        next.map_or(idle, |at| Duration::from_millis((at - now).clamp(10, 400)))
    }

    fn finish_song(&mut self, early: bool) -> bool {
        let generation = self.generation;
        if !self.end_gate.consume(generation, Playback::Ended) { return false; }
        if self.sleep == Some(SleepTimer::AfterSong) {
            self.sleep = None;
            self.notice(t("Таймер сна: музыка остановлена."));
        } else {
            self.next(true);
        }
        if early && self.generation == generation {
            self.send(Command::Stop(generation));
            self.state.status = Playback::Ended;
        }
        self.cancel_fade();
        true
    }

    pub(super) fn apply_markers(&mut self) -> bool {
        if self.state.status != Playback::Playing || self.seek.is_some() || !self.playable() {
            return false;
        }
        let Some(m) = self.current_markers() else { return false };
        let current = self.position();
        let mut target = m.playable_position(current);
        if target >= m.end.unwrap_or(self.duration()) && (m.end.is_some() || target != current) {
            if self.settings.repeat == Repeat::One && self.sleep != Some(SleepTimer::AfterSong) {
                target = m.playable_position(0);
            } else {
                return self.finish_song(true);
            }
        }
        // Ignore duplicate core reports, without suppressing a real short loop.
        let guard_ms = m.end.map_or(250, |end| end.saturating_sub(target).min(250));
        if target == current || self.last_auto_seek.is_some_and(|(to, at)| {
            to == target && at.elapsed() < Duration::from_millis(guard_ms)
        }) {
            return false;
        }
        self.seek_to(target);
        self.last_auto_seek = Some((target, Instant::now()));
        true
    }

    pub(super) fn toggle_shuffle(&mut self) {
        self.settings.shuffle = !self.settings.shuffle;
        if self.settings.shuffle {
            self.settings.queue.shuffle();
        }
        self.changed();
    }
}

fn now_ms() -> i64 {
    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::FavoriteKind, model::ArtistListenersSource};

    fn signed_in() -> Player {
        let mut player = Player::from_settings(Settings::default(), PathBuf::new(), None);
        player.connection = Connection::Ready {
            store: Some("us".to_owned()),
            aac: true,
            embedded_auth: true,
            catalog_error: None,
        };
        player
    }

    fn song(id: &str) -> Track {
        Track { id: id.to_owned(), store: "us".to_owned(), ..Track::default() }
    }

    #[test]
    fn a_gone_song_in_the_queue_is_replaced_by_choice_and_can_be_put_back() {
        let mut player = signed_in();
        player.play_library_from([song("1"), song("2"), song("3")].iter(), 0);
        player.check_queue();
        let request = player.queue_checks;
        player.receive(Event::QueueChecked(request, Ok((vec![(song("2"), vec![song("20")]), (song("3"), Vec::new())], 2))));
        player.settle_missing("2", Some(0));
        player.settle_missing("3", None);
        let ids = |p: &Player| p.settings.queue.upcoming.iter().map(|track| track.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&player), ["20"]);
        player.undo_replacements();
        assert_eq!(ids(&player), ["2"]);
    }

    #[test]
    fn a_withdrawn_song_is_looked_up_once_and_a_late_answer_does_not_restart_another() {
        let gone = |id: &str| State {
            status: Playback::Error, track_id: id.into(), position: 4500,
            error: Some("trackUnavailable".into()), ..State::default()
        };
        let found = |generation| Event::Relinked(generation, "us".into(), "11".into(), Ok(Some("21".into())));
        let mut player = signed_in();
        player.play(song("11"));
        let generation = player.generation;
        player.receive(Event::Playback(generation, gone("11")));
        assert_eq!(player.relinking.as_deref(), Some("11"));
        player.receive(found(generation));
        assert_eq!(player.settings.queue.current.as_ref().unwrap().id, "21");
        assert_eq!(player.state.position, 4500);
        player.receive(Event::Playback(player.generation, gone("21")));
        assert!(player.relinking.is_none());
        player.play(song("11"));
        assert_eq!(player.settings.queue.current.as_ref().unwrap().id, "21");

        let mut player = signed_in();
        player.play(song("11"));
        let generation = player.generation;
        player.receive(Event::Playback(generation, gone("11")));
        player.play(song("30"));
        player.receive(found(generation));
        assert_eq!(player.settings.queue.current.as_ref().unwrap().id, "30");
    }

    #[test]
    fn a_transition_moves_the_queue_on_without_starting_a_song() {
        let mut player = signed_in();
        player.receive(Event::TransitionsSupported(true));
        player.settings.automix = true;
        player.settings.queue.start(song("1"));
        player.settings.queue.upcoming = vec![song("2"), song("3")];
        player.launch(song("1"));
        let generation = player.generation;
        assert_eq!(player.following(&song("1")), (Some(song("2")), Transition::AutoMix));

        // An album in order keeps its own way from song to song; a crossfade does not mind.
        let of_album = |id| Track { album: "A".to_owned(), ..song(id) };
        assert_eq!(player.transition_between(&of_album("1"), &of_album("2")), Transition::None);
        player.settings.shuffle = true;
        assert_eq!(player.transition_between(&of_album("1"), &of_album("2")), Transition::AutoMix);
        assert_eq!(player.transition_between(&song("1"), &song("1")), Transition::None);
        player.settings.automix = false;
        player.settings.crossfade = 6;
        assert_eq!(player.transition_between(&of_album("1"), &of_album("2")), Transition::Crossfade(6));

        let playing = |id: &str| State { status: Playback::Playing, track_id: id.to_owned(), ..State::default() };
        player.receive(Event::Playback(generation, playing("1")));
        player.receive(Event::Playback(generation, playing("2")));
        assert_eq!(player.generation, generation, "nothing new is started");
        assert_eq!(player.settings.queue.current.as_ref().map(|track| track.id.as_str()), Some("2"));
        assert_eq!(player.settings.queue.upcoming, [song("3")]);
        assert_eq!(player.logged_playback, Some(generation), "the new song is logged too");
        assert!(player.advanced);
    }

    fn song_key(id: &str) -> FavoriteKey {
        FavoriteKey { kind: FavoriteKind::Song, id: id.to_owned() }
    }

    #[test]
    fn qa_failed_background_save_retries_once_on_close() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = signed_in();
        p.file = dir.path().join("профиль.json");
        p.settings.save(&p.file).unwrap();
        p.settings.volume = 17.0;
        let (send, receive) = std::sync::mpsc::channel();
        p.settings_write = Some(receive);
        send.send(false).unwrap();
        assert!(p.poll_settings_write());
        p.flush_settings();
        assert_eq!(Settings::load(&p.file).volume, 17.0);
    }

    #[test]
    fn recovery_preserves_queue_position_and_does_not_count_song_twice() {
        let mut p = signed_in();
        let ready = p.connection.clone();
        p.play(song("1"));
        p.settings.queue.upcoming.push(song("2"));
        p.receive(Event::Playback(p.generation, State { status: Playback::Playing, position: 13_400, ..State::default() }));
        let previous = p.generation;
        p.receive(Event::Connection(Connection::Fault(CoreError::Pipe)));
        assert!(p.recovery.retry_at.is_some());
        assert_eq!(p.state.status, Playback::Paused);
        let position = p.position();
        assert!(position >= 13_400);
        p.receive(Event::Connection(Connection::Fault(CoreError::Timeout)));
        p.receive(Event::Connection(ready));
        assert_eq!(p.generation, previous + 1);
        assert_eq!(p.position(), position);
        assert_eq!(p.state.status, Playback::Buffering);
        p.receive(Event::Playback(previous, State { status: Playback::Ended, ..State::default() }));
        p.receive(Event::Playback(p.generation, State { status: Playback::Playing, ..State::default() }));
        assert_eq!(p.settings.queue.play_count(&song("1")), Some(1));
        assert_eq!(p.settings.queue.upcoming, [song("2")]);
    }

    #[test]
    fn interrupted_pause_and_expired_sleep_timer_wait_for_explicit_play() {
        for status in [Playback::Paused, Playback::Playing] {
            let mut p = signed_in();
            let ready = p.connection.clone();
            p.play(song("1"));
            p.state.status = status;
            p.state.position = 8300;
            p.receive(Event::Connection(Connection::Fault(CoreError::Pipe)));
            if status == Playback::Playing {
                p.set_sleep(Some(SleepTimer::At(Instant::now())));
                p.check_sleep_timer();
            }
            p.receive(Event::Connection(ready));
            assert_eq!(p.state.status, Playback::Paused);
            p.seek_to(13_700);
            p.toggle();
            assert_eq!((p.state.status, p.position()), (Playback::Buffering, 13_700));
        }
    }

    #[test]
    fn retry_backoff_respects_rate_limit_and_stops_for_permanent_failures() {
        let mut r = Recovery::default();
        let now = Instant::now();
        for seconds in [1, 2, 4, 8, 16, 32, 60, 60] {
            r.schedule(&Connection::Fault(CoreError::Pipe), now);
            assert_eq!(r.retry_at, Some(now + Duration::from_secs(seconds)));
        }
        r.schedule(&signed_in().connection, now);
        let later = now + Duration::from_secs(31);
        r.schedule(&Connection::Fault(CoreError::Pipe), later);
        assert_eq!(r.retry_at, Some(later + Duration::from_secs(1)));
        for (error, delay) in [(ApiError::RateLimited, Some(60)), (ApiError::Authorization, None)] {
            r.schedule(&Connection::Ready { store: None, aac: true, embedded_auth: true, catalog_error: Some(error) }, later);
            assert_eq!(r.retry_at, delay.map(|s| later + Duration::from_secs(s)));
        }
        for error in [CoreError::Missing, CoreError::Integrity, CoreError::Incompatible, CoreError::SignIn] {
            r.schedule(&Connection::Fault(error), later);
            assert!(r.retry_at.is_none());
        }
    }

    #[test]
    fn incomplete_storefronts_keep_the_browse_region() {
        let mut p = signed_in();
        p.settings.region = "ru".into();
        p.receive(Event::Storefronts(Ok(vec![])));
        p.navigate(View::Browse);
        assert!(matches!(p.page_query, Some(ViewQuery::Browse(region)) if region == "ru"));
    }

    #[test]
    fn buffering_coalesces_seeks_and_does_not_transfer_them_to_a_new_song() {
        let mut p = signed_in();
        p.launch(song("1"));
        let id = p.generation;
        p.seek_from_lyrics(7_500);
        p.seek_to(13_400);
        assert_eq!(p.state.position, 0);
        p.receive(Event::Playback(id, State { status: Playback::Paused, ..State::default() }));
        assert_eq!(p.position(), 13_400);
        p.launch(song("2"));
        p.seek_to(8_000);
        p.launch(song("3"));
        p.receive(Event::Playback(id + 1, State { status: Playback::Playing, ..State::default() }));
        assert_eq!(p.state.status, Playback::Buffering);
        p.receive(Event::Playback(id + 2, State { status: Playback::Paused, ..State::default() }));
        assert_eq!(p.position(), 0);
    }

    #[test]
    fn loopy_wave_survives_the_internal_stop() {
        let mut p = signed_in();
        p.settings.extensions.wave_mode = WaveMode::Flow;
        p.settings.extensions.loopy_tracks.insert("1".into(), LoopMarkers {
            end: Some(15_000), ..Default::default()
        });
        p.play(Track { duration: 60_000, ..song("1") });
        p.state.status = Playback::Playing;
        p.seek_to(15_000);
        assert!(p.apply_markers());
        assert!(p.wave_pending);
        let id = p.generation;
        p.receive(Event::Playback(id, State::default()));
        p.receive(Event::Wave(id, WaveMode::Flow, Ok(vec![song("2")])));
        assert_eq!(p.settings.queue.current.unwrap().id, "2");
    }

    #[test]
    fn a_picked_song_queues_the_rest_of_its_list_and_repeat_goes_round_all_of_it() {
        let mut p = signed_in();
        let album = [song("1"), song("2"), song("3")];
        p.settings.queue.add([song("9")], false);
        p.play_library_from(album.iter(), 1);
        let ids = |p: &Player| p.settings.queue.upcoming.iter().map(|track| track.id.clone()).collect::<Vec<_>>();
        assert_eq!(p.settings.queue.current.as_ref().unwrap().id, "2");
        assert_eq!(ids(&p), ["9", "3"], "their own queue stays");
        p.settings.repeat = Repeat::All;
        p.next(false);
        p.next(false);
        assert!(p.settings.queue.upcoming.is_empty());
        p.next(false);
        assert_eq!(p.settings.queue.current.as_ref().unwrap().id, "1");
        assert_eq!(ids(&p), ["2", "3"]);
    }

    #[test]
    fn blocked_artists_leave_what_is_up_next_but_not_a_song_picked_by_hand() {
        let mut p = signed_in();
        let by = |id: &str, artist: &str| Track { artist: artist.into(), ..song(id) };
        let list = [by("1", "A"), by("2", "B"), by("3", "A & B"), by("4", "A")];
        p.play_library_from(list.iter(), 0);
        p.toggle_blocked(String::new(), "B".into());
        let ids = |p: &Player| p.settings.queue.upcoming.iter().map(|track| track.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&p), ["4"]);
        p.play_library_from(list.iter(), 1);
        assert_eq!(p.settings.queue.current.as_ref().unwrap().id, "2");
        assert_eq!(ids(&p), ["4"]);
    }

    #[test]
    fn loopy_manual_stop_prevents_late_wave_and_end_events() {
        let mut p = signed_in();
        p.settings.extensions.wave_mode = WaveMode::Flow;
        p.play(song("1"));
        let id = p.generation;
        p.next(false);
        assert!(p.wave_pending);
        p.stop();
        p.receive(Event::Wave(id, WaveMode::Flow, Ok(vec![song("2")])));
        p.receive(Event::Playback(id, State { status: Playback::Ended, ..State::default() }));
        assert_eq!(p.generation, id);
        assert!(!p.wave_pending);
    }

    #[test]
    fn loopy_fades_at_the_last_playable_section() {
        let mut p = signed_in();
        p.settings.crossfade = 4;
        p.settings.extensions.loopy_tracks.insert("1".into(), LoopMarkers {
            start: Some(1_000), end: Some(30_000), skips: vec![(20_000, 25_000), (25_000, 31_000)]
        });
        p.play(Track { duration: 60_000, ..song("1") });
        p.state.status = Playback::Playing;
        p.seek_to(17_000);
        p.check_crossfade();
        assert_eq!(p.fade_out, Some(p.generation));
        p.settings.extensions.loopy_tracks.clear();
        p.check_crossfade();
        assert_eq!(p.fade_out, None);
        p.settings.extensions.loopy_tracks.insert("1".into(), LoopMarkers {
            start: Some(50_000), ..Default::default()
        });
        p.seek_to(58_000);
        p.check_crossfade();
        assert_eq!(p.fade_out, None);
    }

    #[test]
    fn loopy_respects_repeat_and_persists_per_track() {
        let mut p = signed_in();
        let bounds = LoopMarkers { start: Some(2000), end: Some(15_000), skips: vec![(5000, 7500), (7500, 9000)] };
        assert!(!bounds.valid(14_000));
        assert!(!LoopMarkers { skips: vec![(0, 15_000)], ..bounds.clone() }.valid(20_000));
        p.settings.extensions.loopy_tracks.insert("1".into(), bounds.clone());
        p.settings = serde_json::from_slice(&serde_json::to_vec(&p.settings).unwrap()).unwrap();
        p.play(Track { duration: 20_000, ..song("1") });
        assert_eq!(p.state.position, 2000);
        p.state.status = Playback::Playing;
        p.seek_to(6000);
        assert_eq!(p.state.position, 9000);
        p.settings.repeat = Repeat::One;
        p.seek_to(15_100);
        assert!(p.apply_markers());
        assert_eq!(p.state.position, 2000);
        assert!(!p.apply_markers());
        p.settings.repeat = Repeat::Off;
        p.settings.queue.upcoming.push(song("2"));
        p.seek_to(15_001);
        assert!(p.apply_markers());
        assert_eq!(p.settings.queue.current.as_ref().unwrap().id, "2");
        assert_eq!(p.state.position, 0);
        p.settings.extensions.loopy_loop = false;
        p.play(Track { duration: 20_000, ..song("1") });
        assert_eq!(p.state.position, 0);
        assert_eq!(p.settings.extensions.loopy_tracks["1"], bounds);
    }

    #[test]
    fn artist_data_source_switch_uses_its_own_cache_and_ignores_late_results() {
        let mut player = signed_in();
        let artist = serde_json::from_value(serde_json::json!({
            "id": "42", "kind": "artists", "name": "Artist", "artist": "", "store": "us",
            "genre": "", "year": "", "explicit": false, "release_date": "", "copyright": "",
            "wide_art": false,
        })).unwrap();
        player.view = View::Collection;
        player.page = Some(Ok(Arc::new(Page { collection: Some(artist), ..Page::default() })));
        let info = |count| Some(Arc::new(ArtistInfo {
            monthly_listeners: Some(count),
            upcoming: None,
            cache_lifetime: crate::artist_data::CACHE_LIFETIME,
        }));
        let count = |player: &Player, provider| {
            player.artist_data.get(&provider).and_then(|info| info.monthly_listeners)
        };

        player.settings.extensions.artist_listeners = ArtistListenersSource::BothSum;
        player.refresh_artist_data();
        let yandex = player.artist_data_active[&Provider::Yandex].1;
        let spotify = player.artist_data_active[&Provider::Spotify].1;
        player.receive(Event::ArtistData(yandex, Provider::Yandex, info(100)));
        assert_eq!(count(&player, Provider::Yandex), Some(100));
        assert_eq!(count(&player, Provider::Spotify), None);

        player.settings.extensions.artist_listeners = ArtistListenersSource::BothSeparate;
        player.refresh_artist_data();
        assert_eq!(player.artist_data_active[&Provider::Spotify].1, spotify);
        let stale = ArtistInfo { monthly_listeners: Some(150), upcoming: None, cache_lifetime: Duration::ZERO };
        player.receive(Event::ArtistData(spotify, Provider::Spotify, Some(Arc::new(stale))));
        player.receive(Event::ArtistData(spotify, Provider::Spotify, None));
        assert_eq!(count(&player, Provider::Spotify), Some(150));
        player.receive(Event::ArtistData(spotify, Provider::Spotify, info(200)));
        assert_eq!(count(&player, Provider::Spotify), Some(200));

        player.settings.extensions.artist_listeners = ArtistListenersSource::Spotify;
        player.refresh_artist_data();
        player.receive(Event::ArtistData(yandex, Provider::Yandex, info(101)));
        assert_eq!(count(&player, Provider::Yandex), None);
        assert_eq!(count(&player, Provider::Spotify), Some(200));

        player.settings.extensions.artist_listeners = ArtistListenersSource::None;
        player.refresh_artist_data();
        player.receive(Event::ArtistData(spotify, Provider::Spotify, info(201)));
        assert!(player.artist_data.is_empty());

        player.settings.extensions.artist_listeners = ArtistListenersSource::BothSum;
        player.refresh_artist_data();
        assert_eq!(count(&player, Provider::Yandex), Some(100));
        assert_eq!(count(&player, Provider::Spotify), Some(200));

        // A service switched off is not asked and shows nothing; the other one stays.
        player.settings.extensions.artist_providers.spotify = false;
        player.refresh_artist_data();
        assert!(!player.artist_data_active.contains_key(&Provider::Spotify));
        assert_eq!(count(&player, Provider::Spotify), None);
        assert_eq!(count(&player, Provider::Yandex), Some(100));
    }

    #[test]
    fn crossfade_starts_in_the_last_seconds_and_a_skip_fades_the_next_song_in() {
        let mut player = signed_in();
        player.settings.crossfade = 4;
        player.launch(Track { duration: 200_000, ..song("1") });
        player.settings.queue.upcoming.push(Track { duration: 200_000, ..song("2") });
        let playing_at = |player: &mut Player, position| {
            player.state.status = Playback::Playing;
            player.state.position = position;
            player.synced = Instant::now();
        };

        playing_at(&mut player, 150_000);
        player.check_crossfade();
        assert_eq!(player.fade_out, None, "not yet in the last four seconds");
        playing_at(&mut player, 197_000);
        player.check_crossfade();
        assert_eq!(player.fade_out, Some(player.generation));

        // A seek back interrupts the fade; the volume comes back.
        player.seek_to(10_000);
        assert_eq!(player.fade_out, None);

        playing_at(&mut player, 197_000);
        player.check_crossfade();
        player.next(false);
        assert_eq!(player.fade_out, None, "the next song took over the fade and fades in");
        assert_eq!(player.settings.queue.current.as_ref().map(|track| track.id.as_str()), Some("2"));

        // Off, a repeated song and a song too short for it never fade.
        playing_at(&mut player, 197_000);
        player.settings.repeat = Repeat::One;
        player.check_crossfade();
        assert_eq!(player.fade_out, None);
        player.settings.repeat = Repeat::default();
        player.settings.crossfade = 0;
        player.check_crossfade();
        assert_eq!(player.fade_out, None);
        player.settings.crossfade = 12;
        player.state.duration = 30_000;
        playing_at(&mut player, 25_000);
        player.check_crossfade();
        assert_eq!(player.fade_out, None);
    }

    #[test]
    fn sleep_timer_stops_at_the_end_of_the_song_or_when_its_time_comes() {
        let mut player = signed_in();
        player.settings.queue.upcoming.push(song("2"));
        player.launch(song("1"));
        player.set_sleep(Some(SleepTimer::AfterSong));
        let generation = player.generation;
        player.receive(Event::Playback(generation, State { status: Playback::Ended, ..State::default() }));
        assert_eq!(player.generation, generation, "no next song starts");
        assert_eq!(player.sleep, None, "the timer is used up");
        assert_eq!(player.settings.queue.upcoming.len(), 1);

        player.set_sleep(Some(SleepTimer::At(Instant::now() + Duration::from_secs(60))));
        assert!(!player.check_sleep_timer());
        player.set_sleep(Some(SleepTimer::At(Instant::now())));
        assert!(player.check_sleep_timer());
        assert_eq!(player.sleep, None);
        assert!(player.notice.is_some());
    }

    #[test]
    fn apple_music_favorite_is_optimistic_and_rolls_back_when_refused() {
        let mut player = signed_in();
        let track = song("42");
        player.receive(Event::FavoriteIds(HashSet::new()));
        player.track_action(&track, TrackAction::Favorite);
        let control = player.favorite_control(&FavoriteTarget::Song(track.clone()));
        assert!(control.active && control.busy && !control.enabled);
        // A second click while Apple Music answers does not send another request.
        player.track_action(&track, TrackAction::Favorite);
        assert!(player.remote_favorite(&track));

        player.receive(Event::Favorite(song_key("42"), true, Err(ApiError::Unavailable)));
        assert!(!player.remote_favorite(&track));
        assert!(player.favorite_control(&FavoriteTarget::Song(track)).enabled);
        assert!(player.notice.is_some_and(|(text, _)| text.contains("восстановлено")));
    }

    #[test]
    fn confirmed_changes_outrank_an_index_that_has_not_caught_up() {
        let mut player = signed_in();
        let track = song("42");
        player.receive(Event::FavoriteIds(HashSet::new()));
        player.track_action(&track, TrackAction::Favorite);
        player.receive(Event::Favorite(song_key("42"), true, Ok(song_key("42"))));
        player.receive(Event::FavoriteIds(HashSet::new()));
        assert!(player.remote_favorite(&track));

        // The heart removes the song again.
        player.receive(Event::FavoriteIds(HashSet::from([song_key("42")])));
        player.track_action(&track, TrackAction::Favorite);
        assert!(!player.remote_favorite(&track));
        player.receive(Event::Favorite(song_key("42"), false, Ok(song_key("42"))));
        player.receive(Event::FavoriteIds(HashSet::from([song_key("42")])));
        assert!(!player.remote_favorite(&track));
        assert!(player.favorite_control(&FavoriteTarget::Song(track)).label.starts_with("В избранное"));
    }

    #[test]
    fn favorites_are_disabled_without_an_apple_music_account() {
        let mut player = Player::from_settings(Settings::default(), PathBuf::new(), None);
        player.connection = Connection::SignedOut { embedded_auth: true };
        let track = song("42");
        let control = player.favorite_control(&FavoriteTarget::Song(track.clone()));
        assert!(!control.enabled && !control.active);
        assert_eq!(control.tooltip, FAVORITES_SIGN_IN);
        player.track_action(&track, TrackAction::Favorite);
        assert!(!player.remote_favorite(&track));
        assert_eq!(player.notice.map(|(text, _)| text), Some(FAVORITES_SIGN_IN));
    }

    #[test]
    fn library_items_use_their_catalog_favorites() {
        let mut player = signed_in();
        let artist = Collection {
            id: "r.abc".to_owned(),
            kind: "library-artists".to_owned(),
            artist_id: Some("909".to_owned()),
            ..serde_json::from_value(serde_json::json!({
                "id": "", "kind": "", "name": "", "artist": "", "store": "", "art": null,
                "genre": "", "year": "", "explicit": false, "artist_id": null,
                "release_date": "", "copyright": "", "wide_art": false, "biography": null,
                "origin": null, "born_or_formed": null, "motion_square": null,
                "motion_tall": null, "url": null
            }))
            .unwrap()
        };
        assert!(!player.collection_favorite(&artist));
        player.receive(Event::FavoriteIds(HashSet::from([FavoriteKey {
            kind: FavoriteKind::Artist,
            id: "909".to_owned(),
        }])));
        assert!(player.collection_favorite(&artist));
        let mut playlist = artist.clone();
        playlist.kind = "library-playlists".to_owned();
        assert!(!player.collection_favorite(&playlist));
    }

    #[test]
    fn history_restores_cached_library_tabs_without_waiting_for_core() {
        let mut settings = Settings::default();
        settings.start_page = StartPage::Library;
        let mut player = Player::from_settings(settings, PathBuf::new(), None);
        player.connection = Connection::Ready {
            store: Some("us".to_owned()),
            aac: true,
            embedded_auth: true,
            catalog_error: None,
        };
        player.refresh();
        let songs = Arc::new(Page::default());
        player.receive(Event::Page(player.request, Ok(songs.clone())));
        player.select_library_tab(LibraryTab::Artists);
        let artists = Arc::new(Page::default());
        player.receive(Event::Page(player.request, Ok(artists.clone())));
        let delayed = player.request;

        player.go_back();
        assert!(player.library_tab == LibraryTab::Songs);
        assert!(Arc::ptr_eq(
            player.page.as_ref().unwrap().as_ref().unwrap(),
            &songs
        ));
        player.receive(Event::Page(delayed, Ok(artists.clone())));
        assert!(Arc::ptr_eq(
            player.page.as_ref().unwrap().as_ref().unwrap(),
            &songs
        ));
        player.go_forward();
        assert!(player.library_tab == LibraryTab::Artists);
        assert!(Arc::ptr_eq(
            player.page.as_ref().unwrap().as_ref().unwrap(),
            &artists
        ));
    }

    #[test]
    fn both_playlist_kinds_require_confirmation_for_the_exact_playlist() {
        for kind in ["library-playlists", "playlists"] {
            let mut player = signed_in();
            let item = Collection {
                kind: kind.into(),
                id: "p.42".into(),
                name: "Evening Mix".into(),
                ..Default::default()
            };
            let target = FavoriteTarget::Collection(Box::new(item.clone()));
            let key = target.library_key().unwrap();
            player.receive(Event::LibraryIds(HashSet::from([key.clone()])));
            // An Add button rendered before the index arrived may only add.
            player.request_library_change(target.clone(), true);
            assert!(player.confirmation.is_none());
            assert!(player.library_pending.is_empty());

            player.request_library_change(target.clone(), false);
            assert!(matches!(player.confirmation, Some(Confirmation::RemovePlaylist(_))));
            assert!(player.library_pending.is_empty());
            assert!(player.in_library(&target));
            player.confirm_playlist_removal(&Collection { id: "p.other".into(), ..item.clone() });
            assert!(player.library_pending.is_empty());
            player.confirmation = None;
            player.confirm_playlist_removal(&item);
            assert!(player.library_pending.is_empty());

            player.request_library_change(target.clone(), false);
            player.confirm_playlist_removal(&item);
            assert!(player.confirmation.is_none());
            assert!(player.library_pending.contains(&key));
            assert!(!player.in_library(&target));
            player.receive(Event::Library(key, false, Err(ApiError::Network)));
            assert!(player.in_library(&target));
        }
    }

    #[test]
    fn playlist_removal_cannot_turn_into_add_if_the_playlist_is_already_gone() {
        let mut player = signed_in();
        let item = Collection { kind: "playlists".into(), id: "pl.42".into(), ..Default::default() };
        let target = FavoriteTarget::Collection(Box::new(item.clone()));
        player.receive(Event::LibraryIds(HashSet::from([target.library_key().unwrap()])));
        player.request_library_change(target, false);
        assert!(matches!(player.confirmation, Some(Confirmation::RemovePlaylist(_))));
        player.receive(Event::LibraryIds(HashSet::new()));
        player.confirm_playlist_removal(&item);
        assert!(player.library_pending.is_empty());
        assert!(player.confirmation.is_none());
    }

    #[test]
    fn apple_music_library_toggle_is_optimistic_and_rolls_back_when_refused() {
        let mut player = signed_in();
        let track = song("42");
        let target = FavoriteTarget::Song(track.clone());
        player.receive(Event::LibraryIds(HashSet::new()));
        assert!(player.library_control(&target).enabled && !player.library_control(&target).active);

        player.track_action(&track, TrackAction::Library);
        let control = player.library_control(&target);
        assert!(control.active && control.busy && !control.enabled);

        player.receive(Event::Library(song_key("42"), true, Err(ApiError::Unavailable)));
        let control = player.library_control(&target);
        assert!(!control.active && !control.busy && control.enabled);

        player.track_action(&track, TrackAction::Library);
        player.receive(Event::Library(song_key("42"), true, Ok(song_key("42"))));
        player.receive(Event::LibraryIds(HashSet::new()));
        let control = player.library_control(&target);
        assert!(control.active && !control.busy && control.enabled);

        // Clicking again removes from library optimistically and honours grace window.
        player.receive(Event::LibraryIds(HashSet::from([song_key("42")])));
        player.track_action(&track, TrackAction::Library);
        assert!(!player.in_library(&target));
        player.receive(Event::Library(song_key("42"), false, Ok(song_key("42"))));
        player.receive(Event::LibraryIds(HashSet::from([song_key("42")])));
        assert!(!player.in_library(&target));
        assert!(player.library_control(&target).label.starts_with("Добавить"));
    }
}

fn position_file(settings: &std::path::Path) -> std::path::PathBuf {
    settings.with_file_name("position.json")
}

fn write_position(settings: &std::path::Path, place: &(String, u64)) {
    let path = position_file(settings);
    // A restart can come in the middle of a write: replace the file in one step.
    let partial = path.with_extension("tmp");
    if let Ok(json) = serde_json::to_vec(place) {
        let _ = std::fs::write(&partial, json).and_then(|()| std::fs::rename(&partial, &path));
    }
}

/// Where the song `id` was left, unless that is as good as its end.
fn read_position(settings: &std::path::Path, id: &str, duration: u64) -> Option<u64> {
    let (saved, position): (String, u64) = serde_json::from_slice(&std::fs::read(position_file(settings)).ok()?).ok()?;
    (saved == id && (duration == 0 || position.saturating_add(3_000) < duration)).then_some(position)
}

#[cfg(test)]
mod position_tests {
    use super::*;

    #[test]
    fn the_place_in_a_song_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        write_position(&settings, &("42".into(), 30_000));
        write_position(&settings, &("42".into(), 61_000));
        assert_eq!(read_position(&settings, "42", 200_000), Some(61_000));
        assert_eq!(read_position(&settings, "7", 200_000), None);
        assert_eq!(read_position(&settings, "42", 62_000), None);
    }
}
