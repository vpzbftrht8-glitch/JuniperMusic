//! Song lists and their rows.

use super::*;
use crate::desktop::playlists::drag;

// A row and its menu keep the immutable page, not a second copy of its songs.
#[derive(Clone, PartialEq)]
pub(super) enum TrackSource {
    Group(VisiblePage, usize),
    Owned(Arc<Vec<Track>>),
}

impl From<Vec<Track>> for TrackSource {
    fn from(tracks: Vec<Track>) -> Self {
        Self::Owned(Arc::new(tracks))
    }
}

impl std::ops::Deref for TrackSource {
    type Target = [Track];

    fn deref(&self) -> &[Track] {
        match self {
            Self::Group(page, index) => &page.0.groups[*index].tracks,
            Self::Owned(tracks) => tracks,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::desktop) struct LibraryOrder {
    tracks: TrackSource,
    indices: Arc<Vec<usize>>,
}

impl LibraryOrder {
    pub(in crate::desktop) fn len(&self) -> usize {
        self.indices.len()
    }

    pub(in crate::desktop) fn iter(&self) -> impl Iterator<Item = &Track> + Clone {
        self.indices.iter().map(|&i| &self.tracks[i])
    }
}

#[component]
pub(super) fn Tracks(
    #[props(into)] tracks: TrackSource,
    #[props(default)] queue: bool,
    #[props(default)] table: bool,
    #[props(default)] playlist: bool,
    #[props(default)] album_artist: Option<String>,
    /// Each row's place in the queue, when the list shows only part of it.
    #[props(default)] positions: Option<Vec<usize>>,
    /// A click plays the one song and leaves what is up next alone (the history).
    #[props(default)] single: bool,
) -> Element {
    let album = album_artist.is_some();
    let mut limit = use_signal(|| 90);
    let mut filter = use_signal(String::new);
    let mut sort = use_signal(|| None::<(usize, bool)>);
    let ui = use_context::<Ui>();
    let sorting = sort();
    if matches!(sorting, Some((6, _))) {
        let _ = ui.queue.read();
    }
    let player = ui.player.peek();
    let plays = |track: &Track| {
        track
            .play_count
            .or_else(|| player.settings.queue.play_count(track))
    };
    let columns = [
        t("Название"),
        t("Время"),
        t("Артист"),
        t("Альбом"),
        t("Дата добавления"),
        t("Жанр"),
        t("Прослушивания"),
    ];
    let dates_available = tracks.iter().any(|track| track.date_added.is_some());
    let total = tracks.len();
    let mut order = (0..total).collect::<Vec<_>>();
    if table && let Some((column, reversed)) = sorting {
        order.sort_by(|&a, &b| {
            let (left, right) = (&tracks[a], &tracks[b]);
            let order = match column {
                1 => left.duration.cmp(&right.duration),
                2 => left.artist.cmp(&right.artist),
                3 => left.album.cmp(&right.album),
                4 => return compare_added(left.date_added, right.date_added, reversed),
                5 => left.genre.cmp(&right.genre),
                6 => {
                    return compare_added(
                        plays(left).map(i64::from),
                        plays(right).map(i64::from),
                        reversed,
                    );
                }
                _ => left.title.cmp(&right.title),
            };
            if reversed { order.reverse() } else { order }
        });
    }
    let order_indices = Arc::new(order);
    let library_order = (!queue && !single).then(|| LibraryOrder {
        tracks: tracks.clone(),
        indices: order_indices.clone(),
    });
    // A search within the list: it narrows what is shown, never what a click queues.
    let searchable = (playlist || table) && total > SEARCHABLE;
    let words: Vec<String> = filter().to_lowercase().split_whitespace().map(str::to_owned).collect();
    let shown: Vec<(usize, usize)> = order_indices.iter().copied().enumerate()
        .filter(|&(_, i)| !searchable || matches_words(&tracks[i], &words))
        .collect();
    let count = limit().min(shown.len());
    let remaining = count < shown.len();
    let nothing = shown.is_empty() && !words.is_empty();
    rsx! {
        div { class: "track-list", class: if table { "song-table" }, class: if album { "album-tracks" }, class: if playlist { "playlist-tracks" },
            if searchable {
                div { class: "native-field track-filter",
                    Placeholder { shown: filter.read().is_empty(), text: t("Поиск в списке") }
                    input { r#type: "text", value: filter(), "aria-label": t("Поиск в списке"),
                        onkeydown: move |event| event.stop_propagation(),
                        oninput: move |event| filter.set(event.value()),
                    }
                }
                if nothing { p { class: "subtle", {t("Ничего не найдено.")} } }
            }
            if playlist {
                div { class: "track-columns track-grid",
                    span {}
                    span { {t("Песня")} }
                    span { {t("Артист")} }
                    span { class: "column-3", {t("Альбом")} }
                    span { class: "column-1", {t("Время")} }
                    span {}
                }
            }
            if table {
                div { class: "track-columns track-grid",
                    span { class: "track-index", "#" }
                    for (column, label) in columns.into_iter().enumerate() {
                        button {
                            key: "{label}", class: "column-{column}",
                            title: match column {
                                4 if !dates_available => t("Apple Music не предоставил даты добавления"),
                                6 => t("Прослушивания Apple Music, если доступны, или прослушивания в Juniper"),
                                _ => label,
                            },
                            disabled: column == 4 && !dates_available,
                            "aria-pressed": sorting.is_some_and(|(index, _)| index == column).to_string(),
                            onclick: move |_| {
                                let reversed = sorting.is_some_and(|(index, reversed)| index == column && !reversed);
                                sort.set(Some((column, reversed)));
                            },
                            "{label}"
                            if let Some((index, reversed)) = sorting.filter(|(index, _)| *index == column) {
                                span { key: "{index}", "aria-label": if reversed { t("По убыванию") } else { t("По возрастанию") }, if reversed { " ↓" } else { " ↑" } }
                            }
                        }
                    }
                }
            }
            for (position, index, track) in shown.into_iter().take(count).map(|(position, i)| (position, i, &tracks[i])) {
                TrackRow { key: "{index}-{track.id}", index: positions.as_ref().and_then(|places| places.get(index).copied()).unwrap_or(index),
                    position, track: track.clone(), queue, table, album,
                    show_credit: album_artist.as_ref().is_some_and(|artist| {
                        !track.artist.trim().is_empty() && track.artist.trim() != artist.trim()
                    }),
                    library_order: library_order.clone(), filtering: !words.is_empty(),
                    playlist: playlist && !table,
                }
            }
        }
        if remaining {
            button { class: "button more-tracks", onclick: move |_| *limit.write() += 90, {t("Показать ещё")} }
        }
    }
}

/// Lists shorter than this need no search of their own.
const SEARCHABLE: usize = 8;

fn matches_words(track: &Track, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let text = format!("{} {} {}", track.title, track.artist, track.album).to_lowercase();
    words.iter().all(|word| text.contains(word.as_str()))
}

pub(super) fn compare_added(left: Option<i64>, right: Option<i64>, descending: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (left, right) {
        (Some(left), Some(right)) if descending => right.cmp(&left),
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub(super) fn date_added(timestamp: i64) -> Option<String> {
    let date = time::OffsetDateTime::from_unix_timestamp(timestamp).ok()?;
    Some(crate::i18n::short_date(date.day(), u8::from(date.month()), date.year()))
}

#[component]
pub(super) fn TrackRow(
    index: usize,
    position: usize,
    track: Track,
    queue: bool,
    table: bool,
    album: bool,
    show_credit: bool,
    library_order: Option<LibraryOrder>,
    playlist: bool,
    #[props(default)] filtering: bool,
) -> Element {
    let ui = use_context::<Ui>();
    let menu = super::super::controls::use_menu_scope();
    let _ = ui.structure.read();
    let playback_row = use_memo(use_reactive!(|track, queue| {
        let _ = ui.queue.read();
        let _ = ui.structure.read();
        let player = ui.player.peek();
        (
            // What is still to come is not what plays, even when it is the same song: one from
            // autoplay must not look like a place in an album added behind it.
            !queue
                && player
                    .settings
                    .queue
                    .current
                    .as_ref()
                    .is_some_and(|song| song.same_song(&track)),
            player.settings.queue.play_count(&track),
        )
    }));
    let (active, local_plays) = playback_row();
    let player = ui.player.peek();
    let play = track.clone();
    let artist = track.clone();
    let open_album = track.clone();
    let enabled = track.playable() && player.playable();
    let artist_enabled = !track.artist.trim().is_empty() && player.has_catalog();
    let favorite = (album || table || playlist) && player.remote_favorite(&track);
    let date = track.date_added.and_then(date_added);
    let plays = track
        .play_count
        .or(local_plays)
        .map_or_else(|| "—".to_owned(), |value| value.to_string());
    let source = if track.play_count.is_some() {
        "Apple Music"
    } else {
        t("Прослушивания в Juniper")
    };
    let menu_order = library_order.clone();
    let editable = playlist && player.view == View::Collection
        && player.page.as_ref().and_then(|p| p.as_ref().ok()).and_then(|page| page.collection.as_ref()).is_some_and(|item| item.can_edit);
    let draggable = editable && !filtering && !player.playlists.busy();
    let marker = use_memo(move || playlist.then(|| drag::marker(index)).flatten());
    let mut context = menu.on_context_down(ui);
    rsx! {
        div { class: "track-row track-grid", "data-active": active.to_string(), "data-drop": if draggable { marker() } else { None },
            "data-reorder": draggable.then_some("true"),
            onmousedown: move |event| {
                if draggable { drag::start(ui, index, &event); }
                context(event);
            },
            onmousemove: move |event| if draggable { drag::over(ui, index, event); },
            onmouseup: move |event| if draggable { drag::release(ui, index, event); },
            oncontextmenu: menu.on_context(ui),
            span { class: "track-index", title: draggable.then(|| t("Перетащите, чтобы изменить порядок песен")),
                if playlist {
                    if favorite { span { title: t("Избранное Apple Music"), Glyph { name: "star-filled" } } }
                } else {
                    span { "{position + 1}" }
                }
                if draggable { Glyph { name: "grip" } }
            }
            button { class: "track-name", disabled: !enabled, onclick: move |_| ui.transport(|p| {
                if queue { p.track_action(&play, TrackAction::Jump(index)); }
                else if let Some(order) = &library_order { p.play_library_from(order.iter(), position); }
                else { p.track_action(&play, TrackAction::Play); }
            }),
                if !table && !album { Cover { art: track.art.clone(), pixels: 96 } }
                span { class: "track-copy",
                    span { class: "track-title-line",
                        span { class: "track-title", title: "{track.title}", "{track.title}" }
                        if track.explicit { ExplicitBadge {} }
                    }
                    if !album || show_credit {
                        span { class: "track-caption", title: "{track.artist}", "{track.artist}" }
                    }
                }
                if table && favorite {
                    FavoriteMark {}
                }
            }
            if !playlist { time { class: "track-duration", "{time_text(track.duration)}" } }
            if album {
                if favorite { FavoriteMark {} } else { span { class: "track-badges" } }
            } else {
                button { class: "track-artist", title: "{track.artist}", disabled: !artist_enabled,
                    onclick: move |_| ui.update(|p| p.open_artist_for(&artist)), "{track.artist}"
                }
                button { class: "track-album", title: "{track.album}", disabled: !player.has_catalog() || !track.in_catalog() || track.album.is_empty(),
                    onclick: move |_| ui.update(|p| p.track_action(&open_album, TrackAction::Album)), "{track.album}"
                }
                if playlist { time { class: "track-duration", "{time_text(track.duration)}" } }
                if table {
                    span { class: "track-added", title: date.as_deref().unwrap_or(t("Apple Music не предоставил дату добавления")), {date.as_deref().unwrap_or("—")} }
                    span { class: "track-genre", title: "{track.genre}", "{track.genre}" }
                    span { class: "track-plays", title: "{source}", "{plays}" }
                }
            }
            div { class: "track-actions",
                // Shown while the row is pointed at; songs outside the catalog cannot be liked.
                if FavoriteKey::song(&track).is_some() {
                    FavoriteButton { class: "row-favorite", target: FavoriteTarget::Song(track.clone()) }
                }
                ContextMenu { scope: menu, label: t("Действия с треком"), class: "track-menu",
                    TrackMenu { track: track.clone(), queue_index: queue.then_some(index),
                        playlist_index: editable.then_some(index),
                        library: menu_order.map(|order| (order, position)),
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn ExplicitBadge() -> Element {
    rsx! { span { class: "explicit-badge", title: t("Ненормативный контент"), "aria-label": t("Ненормативный контент"), "E" } }
}

#[component]
pub(super) fn FavoriteMark() -> Element {
    rsx! {
        span { class: "track-badges",
            span { title: t("Избранное Apple Music"), "aria-label": t("Избранное Apple Music"), Glyph { name: "star-filled" } }
        }
    }
}
