//! The queue and the listening panel beside the page.

use super::*;

#[component]
pub(super) fn Queue(#[props(default)] panel: bool) -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let _ = ui.queue.read();
    let player = ui.player.peek();
    let queue = &player.settings.queue;
    // Their own queue is no tab of its own: it has a block above what else is up next.
    let history = player.queue_tab == QueueTab::History;
    let own = queue.own().next().is_some();
    let rest = queue.rest().next().is_some();
    rsx! {
        div { class: "queue-header",
            if !panel { h1 { {t("Очередь")} } }
            div { class: "tabs queue-tabs", "aria-label": t("Прослушивание"),
                for (value, label) in [(QueueTab::Next, t("Очередь")), (QueueTab::History, t("История"))] {
                    button { key: "{label}", "aria-pressed": (player.queue_tab == value).to_string(), onclick: move |_| ui.update(|p| p.queue_tab = value), "{label}" }
                }
            }
            if panel {
                IconButton { icon: "close", label: t("Закрыть очередь"), action: move |_| ui.update(Player::toggle_queue_panel) }
            }
        }
        if history {
            QueueList { part: QueuePart::History }
        } else {
            if own || rest {
                QueueCheckBlock {}
            }
            if own {
                div { class: "own-queue", QueueList { part: QueuePart::Own } }
            }
            if rest || !own {
                QueueList { part: QueuePart::Rest }
            }
        }
    }
}

/// The button that checks the queue, and what it found.
#[component]
fn QueueCheckBlock() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let _ = ui.queue.read();
    let player = ui.player.peek();
    let check = player.queue_check.as_ref();
    let running = check.is_some_and(|check| check.running);
    let missing = check.map(|check| check.missing.clone()).unwrap_or_default();
    let replaced = check.map_or(0, |check| check.replaced.len());
    let clean = check.filter(|check| !check.running && check.missing.is_empty() && check.replaced.is_empty())
        .map(|check| check.looked_at);
    rsx! {
        div { class: "queue-check",
            button { class: "queue-clear", disabled: running || !player.has_catalog(),
                onclick: move |_| ui.update(Player::check_queue),
                if running { {t("Проверяем…")} } else { {t("Проверить доступность")} }
            }
            if replaced > 0 {
                button { class: "queue-clear", onclick: move |_| ui.update(Player::undo_replacements), {t("Отменить замены")} }
            }
            if let Some(count) = clean {
                span { class: "queue-length", {tf("Все треки доступны ({})", &[&count])} }
            }
        }
        for (old, editions) in missing {
            div { key: "{old.id}", class: "queue-missing",
                p { strong { "{old.title}" } " — {old.artist}: " {t("недоступен")} }
                for (at, edition) in editions.into_iter().enumerate() {
                    button { key: "{edition.id}", class: "button", onclick: {
                            let id = old.id.clone();
                            move |_| ui.update(|p| p.settle_missing(&id, Some(at)))
                        },
                        "{edition.album} · {time_text(edition.duration)}"
                    }
                }
                button { class: "queue-clear", onclick: {
                        let id = old.id.clone();
                        move |_| ui.update(|p| p.settle_missing(&id, None))
                    },
                    {t("Убрать из очереди")}
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum QueuePart {
    /// The listener's own queue.
    Own,
    Rest,
    History,
}

/// One list of the queue under its heading.
#[component]
fn QueueList(part: QueuePart) -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let _ = ui.queue.read();
    let player = ui.player.peek();
    let queue = &player.settings.queue;
    let (positions, tracks): (Vec<usize>, Vec<_>) = match part {
        QueuePart::Own => queue.own().map(|(index, track)| (index, track.clone())).unzip(),
        QueuePart::Rest => queue.rest().map(|(index, track)| (index, track.clone())).unzip(),
        QueuePart::History => (Vec::new(), queue.recent().cloned().collect()),
    };
    let history = part == QueuePart::History;
    let remaining = tracks
        .iter()
        .fold(0_u64, |total, track| total.saturating_add(track.duration));
    let heading = match part {
        QueuePart::Own => t("Моя очередь"),
        QueuePart::Rest => t("Очередь"),
        QueuePart::History => t("История"),
    };
    let listed = tracks.clone();
    rsx! {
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
                    let own = part == QueuePart::Own;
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
            Tracks { key: "{heading}", tracks, queue: !history, single: history, positions: (!history).then_some(positions) }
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
