//! The statistics page, its smart lists, and the Daily Mixes of the home page.

use super::*;
use crate::listening::{self, Smart, Top, report::{Refusal, Report, Week}};

fn plays(count: u32) -> String {
    tn(u64::from(count), "{n} прослушивание|{n} прослушивания|{n} прослушиваний")
}

#[component]
pub(super) fn MixShelf() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let player = ui.player.peek();
    let mixes = player.statistics.mixes().to_vec();
    let playable = player.playable();
    if mixes.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "shelf",
            h2 { {t("Миксы дня")} }
            div { class: "cards mixes", "data-one-row": true,
                for (at, mix) in mixes.into_iter().enumerate() {
                    {
                        let art = mix.tracks.iter().find_map(|track| track.art.clone());
                        let artists = mix.artists.join(", ");
                        let (tracks, save) = (mix.tracks.clone(), mix.tracks);
                        rsx! {
                            article { key: "{at}", class: "card-tile",
                                button { class: "music-card", disabled: !playable,
                                    onclick: move |_| ui.transport(|p| p.play_collection(tracks.clone(), false)),
                                    Cover { art, pixels: 400 }
                                    span { class: "card-copy", strong { "Daily Mix {at + 1}" } span { "{artists}" } }
                                }
                                button { class: "queue-clear mix-save",
                                    onclick: move |_| ui.update(|p| p.choose_playlist(save.clone())),
                                    {t("Сохранить в плейлист")}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Stats() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let player = ui.player.peek();
    let report = player.statistics.report.clone();
    let loading = player.statistics.loading;
    rsx! {
        div { class: "stats",
            div { class: "stats-head",
                if let Some(report) = &report {
                    p { class: "subtle",
                        if let Some(user) = &report.user {
                            {tf("История Last.fm: {}", &[user])}
                        } else if let Some(Refusal(code)) = report.unreachable {
                            if code == Some(Refusal::HIDDEN) {
                                {t("Last.fm скрывает вашу историю. Отключите «Hide recent listening information» в настройках приватности Last.fm. Пока показана история приложения.")}
                            } else if let Some(code) = code {
                                {tf("Last.fm ответил ошибкой {} — показана история приложения", &[&code])}
                            } else {
                                {t("Last.fm не ответил — показана история приложения")}
                            }
                        } else {
                            {t("По истории этого приложения")}
                        }
                    }
                }
                button { class: "queue-clear", disabled: loading,
                    onclick: move |_| ui.update(|p| p.refresh_statistics(true)),
                    {t("Обновить")}
                }
            }
            if let Some(report) = report {
                ThisWeek { report: Gathered(report.clone()) }
                Analyses { report: Gathered(report.clone()) }
                Weeks { report: Gathered(report.clone()) }
                SmartLists { report: Gathered(report) }
            } else if loading {
                Loading { label: t("Загружаем музыку…") }
            }
        }
    }
}

#[derive(Clone)]
struct Gathered(Arc<Report>);
impl PartialEq for Gathered {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A round picture, or the first letter of a name.
fn face(name: &str, art: Option<String>) -> Element {
    let letter = name.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default();
    rsx! {
        if art.is_some() {
            Cover { art, pixels: 200, class: "stats-face" }
        } else {
            span { class: "stats-letter", "{letter}" }
        }
    }
}

/// A row of a ranking; a song that can be played is a button.
fn row(ui: Ui, top: Top, song: bool) -> Element {
    let track = top.track.clone().filter(|_| song && ui.player.peek().playable());
    let disabled = track.is_none();
    let detail = if song { top.artist.clone() } else { plays(top.plays) };
    rsx! {
        button { key: "{top.name}-{top.artist}", class: "stats-row", disabled,
            onclick: move |_| if let Some(track) = track.clone() {
                ui.transport(|p| p.play(track));
            },
            if song {
                Cover { art: top.art.clone(), pixels: 200, class: "stats-thumb" }
            } else {
                {face(&top.name, top.art.clone())}
            }
            span { class: "stats-copy", strong { "{top.name}" } span { "{detail}" } }
            if !top.people.is_empty() {
                span { class: "stats-people",
                    for person in top.people.iter().take(3) {
                        span { key: "{person}", class: "stats-letter small", title: "{person}",
                            {person.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default()}
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ThisWeek(report: Gathered) -> Element {
    let ui = use_context::<Ui>();
    let report = &report.0;
    let week = &report.week.summary;
    let minutes = week.minutes;
    let place = report.group.as_ref()
        .map(|group| tf("{}-е место из {} среди ваших подписок", &[&group.place, &group.size]));
    rsx! {
        section { class: "shelf",
            h2 { {t("Эта неделя")} }
            div { class: "stats-tiles",
                div { class: "stats-tile",
                    h3 { {t("Прослушано минут")} }
                    strong { class: "stats-number", "{minutes}" }
                    if let Some(place) = place { span { class: "subtle", "{place}" } }
                }
                if let Some(artist) = week.artists.first() {
                    div { class: "stats-tile",
                        h3 { {t("Любимый исполнитель")} }
                        {row(ui, artist.clone(), false)}
                    }
                }
                if let Some(song) = week.songs.first() {
                    div { class: "stats-tile",
                        h3 { {t("Любимая песня")} }
                        {row(ui, song.clone(), true)}
                    }
                }
                if let Some(group) = &report.group {
                    div { class: "stats-tile",
                        h3 { {t("Популярные исполнители у ваших подписок")} }
                        for top in group.artists.iter().take(3) { {row(ui, top.clone(), false)} }
                    }
                    div { class: "stats-tile",
                        h3 { {t("Популярные песни у ваших подписок")} }
                        for top in group.songs.iter().take(3) { {row(ui, top.clone(), true)} }
                    }
                }
            }
            if week.songs.is_empty() {
                p { class: "subtle", {t("Пока нечего показать")} }
            }
        }
    }
}

#[component]
fn Analyses(report: Gathered) -> Element {
    let month = &report.0.month;
    if month.minutes == 0 {
        return rsx! {};
    }
    let minutes = month.minutes;
    rsx! {
        section { class: "shelf",
            h2 { {t("Свежий анализ")} }
            div { class: "stats-tiles",
                div { class: "stats-card first",
                    h3 { {t("Минут за этот месяц")} }
                    strong { class: "stats-number", "{minutes}" }
                }
                for (class, label, top) in [
                    ("stats-card second", t("Альбом месяца"), month.albums.first()),
                    ("stats-card third", t("Исполнитель месяца"), month.artists.first()),
                ] {
                    if let Some(top) = top {
                        div { key: "{label}", class,
                            h3 { "{label}" }
                            Cover { art: top.art.clone(), pixels: 400, class: "stats-art" }
                            strong { "{top.name}" }
                            span { {plays(top.plays)} }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Weeks(report: Gathered) -> Element {
    let ui = use_context::<Ui>();
    let offset = report.0.offset;
    let weeks: Vec<Week> = report.0.earlier.clone();
    if weeks.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "shelf",
            h2 { {t("Последние недели")} }
            div { class: "stats-weeks",
                for week in weeks {
                    {
                        let from = listening::short_date(week.start, offset);
                        let to = listening::short_date(week.start + 6 * 86_400, offset);
                        let top = week.summary.songs.first().cloned();
                        rsx! {
                            div { key: "{week.start}", class: "stats-week",
                                span { class: "stats-range", "{from} – {to}" }
                                if let Some(top) = top { {row(ui, top, true)} }
                                span { class: "subtle", {plays(week.plays)} }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn SmartLists(report: Gathered) -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let mut list = use_signal(|| Smart::Forgotten);
    let player = ui.player.peek();
    let rules = player.settings.smart;
    let chosen = list();
    let report = &report.0;
    let tracks = listening::smart(chosen, rules, &report.library, &report.history, listening::now());
    let (play, save) = (tracks.clone(), tracks.clone());
    let number = match chosen {
        Smart::Skipped => (t("Пропусков"), [1, 2, 3, 5], rules.skips),
        _ => (t("Дней"), [7, 14, 30, 60], rules.days),
    };
    let (label, choices, current) = number;
    let key = format!("{chosen:?}-{}-{}-{}", rules.days, rules.skips, rules.limit);
    rsx! {
        section { class: "shelf",
            h2 { {t("Умные списки")} }
            div { class: "tabs",
                for (value, name) in [
                    (Smart::Forgotten, t("Давно не слушали")),
                    (Smart::Added, t("Недавно добавленные")),
                    (Smart::Skipped, t("Часто пропускаете")),
                ] {
                    button { key: "{name}", "aria-pressed": (chosen == value).to_string(), onclick: move |_| list.set(value), "{name}" }
                }
            }
            div { class: "stats-rules",
                span { class: "subtle", "{label}" }
                div { class: "tabs",
                    for value in choices {
                        button { key: "{value}", "aria-pressed": (current == value).to_string(),
                            onclick: move |_| ui.update(|p| {
                                match chosen {
                                    Smart::Skipped => p.settings.smart.skips = value,
                                    _ => p.settings.smart.days = value,
                                }
                                p.save();
                                p.changed();
                            }),
                            "{value}"
                        }
                    }
                }
                span { class: "subtle", {t("Песен")} }
                div { class: "tabs",
                    for value in [25u16, 50, 100] {
                        button { key: "{value}", "aria-pressed": (rules.limit == value).to_string(),
                            onclick: move |_| ui.update(|p| {
                                p.settings.smart.limit = value;
                                p.save();
                                p.changed();
                            }),
                            "{value}"
                        }
                    }
                }
            }
            if tracks.is_empty() {
                p { class: "subtle", {t("Пока нечего показать")} }
            } else {
                div { class: "stats-actions",
                    button { class: "button primary", disabled: !player.playable(),
                        onclick: move |_| ui.transport(|p| p.play_collection(play.clone(), false)),
                        {t("Слушать всё")}
                    }
                    button { class: "button",
                        onclick: move |_| ui.update(|p| p.choose_playlist(save.clone())),
                        {t("Сохранить в плейлист")}
                    }
                }
                for (key, tracks) in [(key, tracks)] {
                    div { key: "{key}", Tracks { tracks } }
                }
            }
        }
    }
}
