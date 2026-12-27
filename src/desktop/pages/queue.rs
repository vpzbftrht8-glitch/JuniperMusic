//! The queue and the listening panel beside the page.

use super::*;

#[component]
pub(super) fn Queue(#[props(default)] panel: bool) -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let _ = ui.queue.read();
    let player = ui.player.peek();
    let queue = &player.settings.queue;
    let has_own = queue.own().next().is_some();
    let tab = match player.queue_tab {
        QueueTab::Own if !has_own => QueueTab::Next,
        tab => tab,
    };
    let (positions, tracks): (Vec<usize>, Vec<_>) = match tab {
        QueueTab::Next => queue.rest().map(|(index, track)| (index, track.clone())).unzip(),
        QueueTab::Own => queue.own().map(|(index, track)| (index, track.clone())).unzip(),
        QueueTab::History => (Vec::new(), queue.recent().cloned().collect()),
    };
    let history = tab == QueueTab::History;
    let remaining = tracks
        .iter()
        .fold(0_u64, |total, track| total.saturating_add(track.duration));
    let heading = match tab {
        QueueTab::Next => t("На очереди"),
        QueueTab::Own => t("Моя очередь"),
        QueueTab::History => t("История"),
    };
    let tabs = [
        Some((QueueTab::Next, t("Далее"))),
        has_own.then(|| (QueueTab::Own, t("Моя очередь"))),
        Some((QueueTab::History, t("История"))),
    ];
    let listed = tracks.clone();
    rsx! {
        div { class: "queue-header",
            if !panel { h1 { {t("Очередь")} } }
            div { class: "tabs queue-tabs", "aria-label": t("Прослушивание"),
                for (value, label) in tabs.into_iter().flatten() {
                    button { key: "{label}", "aria-pressed": (tab == value).to_string(), onclick: move |_| ui.update(|p| p.queue_tab = value), "{label}" }
                }
            }
            if panel {
                IconButton { icon: "close", label: t("Закрыть очередь"), action: move |_| ui.update(Player::toggle_queue_panel) }
            }
        }
        div { class: "queue-heading",
            h2 { "{heading}" }
            if !history && remaining > 0 && player.settings.extensions.queue_time {
                span { class: "queue-length", title: t("Суммарная длительность следующих треков"),
                    "{tracks.len()} · {time_text(remaining)}"
                }
            }
            if !history && !tracks.is_empty() {
                IconButton { icon: "playlist", label: t("Добавить очередь в плейлист"), disabled: !player.has_catalog() || player.playlists.busy(),
                    action: move |_| ui.update(|p| p.choose_playlist(listed.clone())) }
                button { class: "queue-clear", onclick: move |_| ui.update(|p| {
                    let own = tab == QueueTab::Own;
                    if p.settings.confirm_queue {
                        p.confirmation = Some(if own { Confirmation::ClearOwnQueue } else { Confirmation::ClearQueue });
                    } else if own {
                        p.clear_own_queue();
                    } else {
                        p.clear_queue();
                    }
                }), {t("Очистить")} }
            }
        }
        if tracks.is_empty() {
            p { class: "empty", if history { {t("В истории пока нет треков.")} } else { {t("Добавьте треки, чтобы продолжить прослушивание.")} } }
        } else {
            Tracks { key: "{heading}", tracks, queue: !history, positions: (!history).then_some(positions) }
        }
    }
}

#[component]
pub(in crate::desktop) fn ListeningPanel() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let player = ui.player.peek();
    let lyrics = player.lyrics_open;
    rsx! {
        aside { class: "listen-panel", class: if lyrics { "lyrics-panel" }, "aria-label": if lyrics { t("Текст песни") } else { t("Очередь") },
            if lyrics {
                LyricsPanel {}
            } else { Queue { panel: true } }
        }
    }
}
