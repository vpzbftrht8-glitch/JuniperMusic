//! Lyrics beside the page and over the whole window.

use super::*;

#[component]
pub(in crate::desktop) fn LyricsStage() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let _ = ui.queue.read();
    let player = ui.player.peek();
    let track = player.settings.queue.current.as_ref();
    let options = &player.settings.extensions.lyric_stage_options;
    let artwork = options.artwork == crate::model::LyricStageArtwork::Left;
    let poster = options.artwork == crate::model::LyricStageArtwork::Poster;
    let controls = options.controls;
    use crate::model::LyricStageControls;
    let buttons = matches!(controls, LyricStageControls::Buttons | LyricStageControls::Both);
    let progress = matches!(controls, LyricStageControls::Progress | LyricStageControls::Both);
    let backdrop = StageBackdrop::of(&player);
    let has_backdrop = backdrop.is_some();
    // The song that plays after this one: radio picks its own, so it has none to show.
    let next = (options.up_next && player.radio.is_none())
        .then(|| player.settings.queue.upcoming.first())
        .flatten();
    let now = options.now_playing.then_some(track).flatten();
    let animate = player.settings.motion_artwork && super::super::motion_allowed(&player.settings);
    let motion = player.stage_motion.as_ref()
        .filter(|(id, _)| animate && track.is_some_and(|track| track.id == *id))
        .and_then(|(_, motion)| motion.clone());
    let wanted = (animate && artwork).then(|| track.map(|track| track.id.clone())).flatten();
    use_effect(use_reactive((&wanted,), move |(wanted,)| {
        if wanted.is_some() {
            ui.update(Player::load_stage_motion);
        }
    }));
    rsx! {
        main { class: "lyrics-stage", "aria-label": t("Текст на весь экран"),
            "data-artwork": if artwork { "left" } else if poster { "poster" } else { "hidden" },
            "data-background": if has_backdrop { "artwork" } else { "theme" },
            "data-controls": match controls {
                LyricStageControls::Both => "both",
                LyricStageControls::Buttons => "buttons",
                LyricStageControls::Progress => "progress",
                LyricStageControls::Hidden => "hidden",
            },
            "data-next": next.is_some().to_string(),
            if let Some(backdrop) = backdrop {
                super::super::lyric_sync::LyricsBackdrop { mode: backdrop.mode, art: track.and_then(|track| track.art.clone()),
                    artist: backdrop.artist, animated: backdrop.animated, blur: backdrop.blur, fps: backdrop.fps,
                    grain: backdrop.grain, poster: poster.then(|| track.and_then(|track| track.art.clone())).flatten() }
            }
            // Over the artwork background the shader draws the poster; over the theme's colour
            // it is a picture whose edge a gradient fades into that colour.
            if poster && !has_backdrop {
                div { class: "lyrics-stage-poster", "aria-hidden": "true",
                    Cover { art: track.and_then(|track| track.art.clone()), pixels: 1200, eager: true }
                    div { class: "lyrics-stage-poster-fade" }
                }
            }
            super::super::controls::WindowDrag { class: "lyrics-window-drag" }
            if artwork {
                div { class: "lyrics-stage-cover",
                    div { class: "lyrics-stage-stack",
                        Cover { art: track.and_then(|track| track.art.clone()), pixels: 720, eager: true,
                            motion, large_motion: true }
                        if buttons { super::super::controls::PlayerControls {} }
                    }
                }
            }
            section { class: "lyrics-stage-lines", LyricsPanel { stage: true } }
            if now.is_some() || (!artwork && buttons) || progress {
                div { class: "lyrics-stage-now",
                    if let Some(track) = now {
                        div { class: "lyrics-stage-head",
                            div { class: "lyrics-stage-title",
                                h1 { title: "{track.title}", "{track.title}" }
                                p { class: "subtle", title: "{track.artist}", "{track.artist}"
                                    super::super::release_date::ReleaseDate { placement: super::super::release_date::Placement::Lyrics }
                                }
                            }
                            div { class: "lyrics-stage-quick",
                                super::super::controls::FavoriteButton { class: "stage-favorite",
                                    target: crate::catalog::FavoriteTarget::Song(track.clone()) }
                                super::super::controls::Volume {}
                            }
                        }
                    }
                    if progress {
                        super::super::controls::NowProgress {}
                    }
                    if !artwork && buttons {
                        // Without the artwork column, the controls sit under the title.
                        super::super::controls::PlayerControls {}
                    }
                }
            }
            if let Some(next) = next {
                div { class: "lyrics-stage-next-strip",
                    button { class: "lyrics-stage-next", "aria-label": tf("Далее — {}. Включить", &[&next.title]),
                        onclick: move |_| ui.update(|player| player.next(false)),
                        Cover { art: next.art.clone(), pixels: 96, class: "lyrics-stage-next-art" }
                        div { class: "lyrics-stage-next-copy",
                            span { class: "lyrics-stage-next-label", {t("Далее")} }
                            strong { title: "{next.title}", "{next.title}" }
                            span { class: "lyrics-stage-next-artist", title: "{next.artist}", "{next.artist}" }
                        }
                    }
                }
            }
        }
    }
}

/// The blurred artwork behind the whole full-screen lyrics, when it has one.
pub(super) struct StageBackdrop {
    mode: crate::model::LyricsBackground,
    artist: Option<String>,
    animated: bool,
    blur: f64,
    fps: u8,
    grain: bool,
}

impl StageBackdrop {
    fn of(player: &Player) -> Option<Self> {
        use crate::model::{LyricStageBackground, LyricsBackground};
        let settings = &player.settings;
        if settings.extensions.lyric_stage_options.background != LyricStageBackground::Artwork {
            return None;
        }
        let animate = super::super::motion_allowed(settings);
        let grain = settings.extensions.lyric_stage_options.grain;
        if settings.extensions.lyrics_style != LyricsStyle::Spicy {
            return Some(Self { mode: LyricsBackground::Dynamic, artist: None, animated: animate, blur: 0.0, fps: 30, grain });
        }
        // Spicy Lyrics keeps its own choice of background, now under the whole stage.
        let spicy = &settings.extensions.spicy_lyrics;
        // Only the artwork modes are painted by the native backdrop (and with it the poster);
        // the cover colours and «none» leave the stage to CSS, where the poster is a picture.
        if !spicy.artwork_background
            || !matches!(spicy.background, LyricsBackground::Dynamic | LyricsBackground::Artist | LyricsBackground::Cover)
        {
            return None;
        }
        let track = settings.queue.current.as_ref();
        let artist = track.and_then(|track| {
            player
                .collection
                .as_ref()
                .filter(|item| item.kind == "artists" && item.name.eq_ignore_ascii_case(&track.artist))
                .and_then(|item| item.art.clone())
        });
        Some(Self {
            mode: spicy.background,
            artist,
            animated: animate && spicy.animate_background,
            blur: spicy.background_blur.clamp(0.0, 67.0),
            fps: spicy.frame_rate,
            grain,
        })
    }
}

#[component]
pub(super) fn LyricsPanel(#[props(default)] stage: bool) -> Element {
    use super::super::lyric_sync::{
        Attribution, LineOptions, LyricsBackdrop, SCROLL_ID, SharedLyrics, TimedLines,
        static_lyrics,
    };
    use crate::model::{LyricsBackground, LyricsRomanization};

    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let lyric_version = use_memo(move || {
        let _ = ui.playback.read();
        let player = ui.player.peek();
        (player.lyrics_id, player.lyrics.as_ref().map(Result::is_ok))
    });
    let (version, _) = lyric_version();
    let player = ui.player.peek();
    let track = player.settings.queue.current.clone();
    let stage_icon = if stage { "mini" } else { "expand" };
    let stage_label = if stage {
        t("Вернуть боковую панель")
    } else {
        t("Развернуть текст песни")
    };
    let size = player.settings.lyrics_size;
    let spicy = player.settings.extensions.lyrics_style == LyricsStyle::Spicy;
    let options_label = if spicy {
        t("Настройки Spicy Lyrics")
    } else {
        t("Настройки текста на весь экран")
    };
    let options = &player.settings.extensions.spicy_lyrics;
    let options_open = player.lyrics_options;
    let seekable = player.playable() && track.as_ref().is_some_and(Track::playable);
    let timed = player.lyrics.as_ref().is_some_and(|result| {
        matches!(
            result.as_deref().map(|lyrics| &lyrics.content),
            Ok(LyricsContent::Timed(_))
        )
    });
    let track_offset = track
        .as_ref()
        .and_then(|track| options.track_offsets.get(&format!("{}/{}", track.store, track.id)))
        .copied()
        .unwrap_or_default()
        .clamp(-5000, 5000);
    let animate = super::super::motion_allowed(&player.settings);
    let background = if spicy && options.artwork_background {
        options.background
    } else {
        LyricsBackground::None
    };
    let art = track.as_ref().and_then(|track| track.art.clone());
    let artist = track.as_ref().and_then(|track| {
        player
            .collection
            .as_ref()
            .filter(|item| item.kind == "artists" && item.name.eq_ignore_ascii_case(&track.artist))
            .and_then(|item| item.art.clone())
    });
    let line_options = LineOptions {
        seekable,
        spicy,
        offset: i64::from(player.settings.lyrics_offset_ms) + i64::from(track_offset),
        duration: player.duration(),
        romanization: if options.romanization {
            options.romanization_display
        } else {
            LyricsRomanization::Off
        },
        translation: options.translation,
        renderer: options.renderer,
        animate,
        early_scroll: options.early_scroll,
        highlight_on_hover: options.highlight_on_hover,
        frame_rate: options.frame_rate,
        simple: options.simple,
        minimal: stage && spicy && options.minimal,
        blur: !stage || player.settings.extensions.lyric_stage_options.blur_lines,
        font_size: if stage {
            (size * if spicy { 1.65 } else { 1.38 }).clamp(21.0, 56.0)
        } else {
            size
        },
    };
    rsx! {
        // The stage draws its background under the whole window (`LyricsStage`).
        if spicy && !stage {
            LyricsBackdrop { mode: background, art, artist, animated: animate && options.animate_background,
                blur: options.background_blur.clamp(0.0, 67.0), fps: options.frame_rate }
        }
        header { class: if stage { "lyrics-stage-actions" } else { "lyrics-head" },
          if !stage {
            if let Some(track) = track.as_ref() {
                Cover { art: track.art.clone(), pixels: 96, class: "lyric-art" }
                div { class: "lyrics-track",
                    h2 { title: "{track.title}", "{track.title}" }
                    if player.has_catalog() && !track.artist.trim().is_empty() {
                        button { class: "artist-link", title: tf("Открыть артиста — {}", &[&track.artist]),
                            onclick: {
                                let track = track.clone();
                                move |_| ui.update(|p| p.open_artist_for(&track))
                            }, "{track.artist}" }
                    } else { span { "{track.artist}" } }
                }
            } else {
                h2 { {t("Текст песни")} }
            }
          }
            div { class: "lyrics-actions",
                if spicy || stage {
                    // The settings open in a window of their own, by category.
                    div { class: "lyrics-options", "data-open": options_open.to_string(),
                        IconButton { icon: "settings", label: options_label, active: options_open,
                            action: move |_| ui.update(|p| p.lyrics_options = true)
                        }
                    }
                }
                // In the side panel only: full screen keeps its three buttons.
                if let Some(track) = track.as_ref() {
                    ContextMenu { label: t("Свой текст TTML"), icon: "pencil", class: "lyrics-file",
                        OwnLyricsMenu { store: track.store.clone(), id: track.id.clone(), once: player.plays_own_lyrics_once(&track.id) }
                    }
                }
                if player.settings.extensions.lyric_stage {
                    IconButton { icon: stage_icon, label: stage_label,
                        action: move |_| ui.update(|p| p.lyrics_stage = !p.lyrics_stage)
                    }
                }
                IconButton { icon: "close", label: t("Закрыть текст песни"), action: move |_| ui.update(Player::toggle_lyrics) }
            }
        }
        div { id: SCROLL_ID, class: "lyric-scroll", "data-timed": timed.to_string(), tabindex: "0", "aria-label": t("Строки песни"),
          "data-fade-edges": (stage && timed).then_some("true"),
          if track.is_none() {
            p { class: "empty", {t("Выберите песню.")} }
          } else {
            match &player.lyrics {
                None => rsx! { Loading { label: t("Загружаем текст…") } },
                Some(Err(error)) => rsx! {
                    p { class: "empty", "{error.label()}" }
                    button { class: "button", onclick: move |_| ui.update(Player::refresh_lyrics), {t("Повторить")} }
                },
                Some(Ok(lyrics)) => rsx! {
                    match &lyrics.content {
                        LyricsContent::Plain(text) => static_lyrics(text, size, None, None, line_options),
                        LyricsContent::Static(lines) => rsx! {
                            for (index, line) in lines.iter().enumerate() {
                                div { key: "{index}", class: "lyric-static-row",
                                    {static_lyrics(&line.text, size, line.romanized.as_deref(), line.translated.as_deref(), line_options)}
                                }
                            }
                        },
                        LyricsContent::Instrumental => rsx! { p { class: "empty", {t("Инструментальный трек")} } },
                        LyricsContent::Timed(_) => rsx! {
                            TimedLines { key: "{version}", lyrics: SharedLyrics(lyrics.clone()),
                            size, hide_past: stage && spicy && options.minimal,
                                options: line_options,
                            },
                        },
                    }
                    Attribution { lyrics: SharedLyrics(lyrics.clone()) }
                },
            }
          }
        }
    }
}

#[component]
fn OwnLyricsMenu(store: String, id: String, once: bool) -> Element {
    let ui = use_context::<Ui>();
    let own = once || crate::lyrics::custom::is_kept(&store, &id);
    let choose = move |id: String, keep: bool| {
        let owner = own_window_handle();
        // The menu is gone by the time the file is chosen: the task must outlive it.
        dioxus::core::spawn_forever(async move {
            let chosen = super::super::pick_file::modal(move || super::super::pick_file::ttml(owner)).await;
            if let Ok(Some(path)) = chosen {
                ui.update(|p| p.import_lyrics(id, &path, keep));
            }
        });
    };
    let keep = id.clone();
    let play = id.clone();
    rsx! {
        button { onclick: move |_| choose(keep.clone(), true), {t("Загрузить TTML и сохранить для этой песни")} }
        button { onclick: move |_| choose(play.clone(), false), {t("Загрузить TTML только на это прослушивание")} }
        button { onclick: move |_| ui.update(|p| p.ttml_manager = true), {t("Сохранённые TTML…")} }
        if own {
            hr {}
            button { onclick: move |_| { let id = id.clone(); let store = store.clone(); ui.update(|p| p.drop_own_lyrics(&store, &id)) }, {t("Убрать свой текст")} }
        }
    }
}

/// The TTML files kept for songs, to remove one or all of them.
#[component]
pub(in crate::desktop) fn KeptLyrics() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let mut kept = use_signal(crate::lyrics::custom::list);
    let found = ui.player.peek().lyric_names;
    use_effect(use_reactive((&found,), move |_| kept.set(crate::lyrics::custom::list())));
    use_hook(move || {
        let unnamed: Vec<String> = kept.peek().iter()
            .filter(|(_, name)| name.is_empty()).map(|(key, _)| key.clone()).collect();
        dioxus::core::spawn_forever(async move {
            ui.update(|p| p.name_kept_lyrics(unnamed));
        });
    });
    rsx! {
        Modal { title: t("Сохранённые TTML").to_owned(), dismiss: move |_| ui.update(|p| p.ttml_manager = false),
            if kept.read().is_empty() {
                p { class: "subtle", {t("Здесь пока пусто.")} }
            } else {
                div { class: "kept-lyrics",
                    for (id, name) in kept() {
                        div { key: "{id}", class: "kept-lyrics-row",
                            IconButton { icon: "play", label: t("Слушать"), action: {
                                let key = id.clone();
                                move |_| ui.transport(|p| p.play_kept_lyrics(key.clone()))
                            } }
                            div { class: "kept-lyrics-song",
                                if !name.is_empty() { span { title: "{name}", "{name}" } }
                                small { class: "subtle", {crate::lyrics::custom::id_of(&id)} }
                            }
                            IconButton { icon: "trash", label: t("Удалить"), action: move |_| {
                                let gone = [id.clone()];
                                ui.update(|p| p.drop_kept_lyrics(&gone));
                                kept.set(crate::lyrics::custom::list());
                            } }
                        }
                    }
                }
                button { class: "button", onclick: move |_| {
                    let all: Vec<String> = kept.peek().iter().map(|(id, _)| id.clone()).collect();
                    ui.update(|p| p.drop_kept_lyrics(&all));
                    kept.set(crate::lyrics::custom::list());
                }, {t("Удалить все")} }
            }
        }
    }
}

fn own_window_handle() -> Option<isize> {
    #[cfg(windows)]
    return super::super::shell::window().hwnd();
    #[cfg(not(windows))]
    None
}
