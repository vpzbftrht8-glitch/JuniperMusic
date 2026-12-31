//! Playlists and artists pinned to the sidebar, in folders the listener names.

use super::*;
use crate::{catalog::Collection, i18n::tf, model::Pin};
use controls::{CollectionMenu, ContextMenu, use_menu_scope};
use media::Cover;

/// Only playlists and artists go to the sidebar.
pub(super) fn pinnable(item: &Collection) -> bool {
    item.kind.ends_with("playlists") || item.kind.ends_with("artists")
}

/// The name of the folder being asked for.
#[derive(Clone, PartialEq)]
pub(super) enum FolderDialog {
    /// A new folder, with the pin that goes into it.
    New(Box<Collection>),
    Rename(String),
}

impl Player {
    fn pin_of(&mut self, item: &Collection) -> Option<&mut Pin> {
        self.settings.pins.iter_mut().find(|pin| pin.is(item))
    }

    pub(super) fn toggle_pin(&mut self, item: &Collection) {
        if self.settings.pins.iter().any(|pin| pin.is(item)) {
            self.settings.pins.retain(|pin| !pin.is(item));
        } else {
            self.settings.pins.push(Pin { item: item.clone(), folder: None });
        }
        self.changed();
    }

    pub(super) fn move_pin(&mut self, item: &Collection, folder: Option<String>) {
        if let Some(pin) = self.pin_of(item) {
            pin.folder = folder;
            self.changed();
        }
    }

    /// Creates or renames a folder; a name already taken joins the two.
    pub(super) fn name_folder(&mut self, dialog: FolderDialog, name: &str) {
        let name: String = name.trim().chars().take(60).collect();
        if name.is_empty() {
            return;
        }
        let exists = self.settings.pin_folders.contains(&name);
        match dialog {
            FolderDialog::New(item) => {
                if !exists {
                    self.settings.pin_folders.push(name.clone());
                }
                self.move_pin(&item, Some(name));
            }
            FolderDialog::Rename(old) => {
                if old == name {
                    return;
                }
                for pin in &mut self.settings.pins {
                    if pin.folder.as_deref() == Some(&old) {
                        pin.folder = Some(name.clone());
                    }
                }
                if exists {
                    self.settings.pin_folders.retain(|folder| *folder != old);
                } else if let Some(folder) = self.settings.pin_folders.iter_mut().find(|folder| **folder == old) {
                    *folder = name;
                }
            }
        }
        self.changed();
    }

    /// Removes the folder; what it held stays pinned.
    pub(super) fn remove_folder(&mut self, name: &str) {
        self.settings.pin_folders.retain(|folder| folder != name);
        for pin in &mut self.settings.pins {
            if pin.folder.as_deref() == Some(name) {
                pin.folder = None;
            }
        }
        self.changed();
    }
}

/// The pin entries of a playlist's or an artist's menu.
#[component]
pub(super) fn PinMenu(item: Collection) -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let player = ui.player.peek();
    let pin = player.settings.pins.iter().find(|pin| pin.is(&item));
    let pinned = pin.is_some();
    let folder = pin.and_then(|pin| pin.folder.clone());
    let toggle = item.clone();
    let out = item.clone();
    let new = item.clone();
    rsx! {
        button { onclick: move |_| ui.update(|p| p.toggle_pin(&toggle)),
            if pinned { {t("Открепить от бокового меню")} } else { {t("Закрепить в боковом меню")} }
        }
        if pinned {
            for name in player.settings.pin_folders.iter().filter(|name| folder.as_ref() != Some(*name)).cloned() {
                button { key: "{name}", onclick: {
                        let item = item.clone();
                        let name = name.clone();
                        move |_| ui.update(|p| p.move_pin(&item, Some(name.clone())))
                    },
                    {tf("В папку «{}»", &[&name])}
                }
            }
            if folder.is_some() {
                button { onclick: move |_| ui.update(|p| p.move_pin(&out, None)), {t("Убрать из папки")} }
            }
            button { onclick: move |_| ui.update(|p| p.folder_dialog = Some(FolderDialog::New(Box::new(new.clone())))),
                {t("Новая папка…")} }
        }
    }
}

/// The pinned section of the sidebar.
#[component]
pub(super) fn Pinned() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let mut closed = use_signal(std::collections::BTreeSet::<String>::new);
    let player = ui.player.peek();
    let pins = &player.settings.pins;
    let folders = &player.settings.pin_folders;
    if pins.is_empty() && folders.is_empty() {
        return rsx! {};
    }
    // A pin naming a folder that is gone shows at the top level.
    let loose: Vec<Pin> = pins.iter()
        .filter(|pin| pin.folder.as_ref().is_none_or(|name| !folders.contains(name)))
        .cloned().collect();
    rsx! {
        div { class: "nav-group pinned",
            for name in folders.iter().cloned() {
                div { key: "folder-{name}", class: "pinned-folder",
                    PinFolder { name: name.clone(), open: !closed.read().contains(&name),
                        toggle: {
                            let name = name.clone();
                            move |_| {
                                let mut closed = closed.write();
                                if !closed.remove(&name) {
                                    closed.insert(name.clone());
                                }
                            }
                        }
                    }
                    if !closed.read().contains(&name) {
                        div { class: "pinned-inside",
                            for pin in pins.iter().filter(|pin| pin.folder.as_ref() == Some(&name)).cloned() {
                                PinRow { key: "{pin.item.kind}-{pin.item.id}", item: pin.item }
                            }
                        }
                    }
                }
            }
            for pin in loose {
                PinRow { key: "{pin.item.kind}-{pin.item.id}", item: pin.item }
            }
        }
    }
}

#[component]
fn PinFolder(name: String, open: bool, toggle: EventHandler<MouseEvent>) -> Element {
    let ui = use_context::<Ui>();
    let menu = use_menu_scope();
    let rename = name.clone();
    let remove = name.clone();
    rsx! {
        div { class: "pinned-row", onmousedown: menu.on_context_down(ui), oncontextmenu: menu.on_context(ui),
            button { class: "nav-item", title: "{name}", "aria-expanded": open.to_string(),
                onclick: move |event| toggle.call(event),
                Glyph { name: "folder" }
                span { "{name}" }
            }
            ContextMenu { label: t("Действия с папкой"), scope: menu,
                button { onclick: move |_| ui.update(|p| p.folder_dialog = Some(FolderDialog::Rename(rename.clone()))),
                    {t("Переименовать…")} }
                button { onclick: move |_| ui.update(|p| p.remove_folder(&remove)), {t("Удалить папку")} }
            }
        }
    }
}

#[component]
fn PinRow(item: Collection) -> Element {
    let ui = use_context::<Ui>();
    let menu = use_menu_scope();
    let open = item.clone();
    let current = {
        let player = ui.player.peek();
        player.view == View::Collection
            && player.collection.as_ref().is_some_and(|shown| shown.kind == item.kind && shown.id == item.id)
    };
    let shape = if item.kind.ends_with("artists") { "round" } else { "" };
    rsx! {
        div { class: "pinned-row", onmousedown: menu.on_context_down(ui), oncontextmenu: menu.on_context(ui),
            button { class: "nav-item", title: "{item.name}", "aria-current": if current { "page" } else { "false" },
                onclick: move |_| ui.update(|p| p.open_collection(open.clone())),
                Cover { art: item.art.clone(), pixels: 48, class: shape }
                span { "{item.name}" }
            }
            ContextMenu { label: t("Действия"), scope: menu,
                CollectionMenu { item: item.clone() }
            }
        }
    }
}

/// Asks for the name of a folder.
#[component]
pub(super) fn Dialog() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let mut name = use_signal(|| match &ui.player.peek().folder_dialog {
        Some(FolderDialog::Rename(old)) => old.clone(),
        _ => String::new(),
    });
    let Some(dialog) = ui.player.peek().folder_dialog.clone() else {
        return rsx! {};
    };
    let save = use_callback(move |()| {
        let chosen = name();
        if chosen.trim().is_empty() {
            return;
        }
        ui.update(|p| {
            if let Some(dialog) = p.folder_dialog.take() {
                p.name_folder(dialog, &chosen);
            }
        });
    });
    let title = match dialog {
        FolderDialog::New(_) => t("Новая папка"),
        FolderDialog::Rename(_) => t("Переименовать папку"),
    };
    rsx! {
        Modal { title: title.to_owned(), dismiss: move |_| ui.update(|p| p.folder_dialog = None),
            div { class: "folder-dialog",
                input { r#type: "text", value: "{name}", maxlength: "60", "aria-label": t("Название папки"),
                    placeholder: t("Название папки"),
                    oninput: move |event| name.set(event.value()),
                    onkeydown: move |event| if event.key() == Key::Enter { save.call(()) },
                }
                button { class: "button primary", disabled: name.read().trim().is_empty(),
                    onclick: move |_| save.call(()), {t("Сохранить")} }
            }
        }
    }
}

/// Asks for the link to the cover of an uploaded album.
#[component]
pub(super) fn CoverDialog() -> Element {
    let ui = use_context::<Ui>();
    let _ = ui.structure.read();
    let mut link = use_signal(String::new);
    let Some(album) = ui.player.peek().cover_dialog.clone() else {
        return rsx! {};
    };
    let save = use_callback(move |()| {
        let link = link().trim().to_owned();
        if link.is_empty() {
            return;
        }
        ui.update(|p| {
            if let Some(album) = p.cover_dialog.take() {
                p.find_cover(album, link);
            }
        });
    });
    rsx! {
        Modal { title: t("Обложка по ссылке").to_owned(), dismiss: move |_| ui.update(|p| p.cover_dialog = None),
            p { class: "subtle", "{album.name}" }
            p { class: "subtle", {t("Вставьте ссылку на картинку или на страницу альбома, например на Bandcamp.")} }
            div { class: "folder-dialog",
                input { r#type: "text", value: "{link}", placeholder: "https://", "aria-label": t("Ссылка"),
                    oninput: move |event| link.set(event.value()),
                    onkeydown: move |event| if event.key() == Key::Enter { save.call(()) },
                }
                button { class: "button primary", disabled: link.read().trim().is_empty(),
                    onclick: move |_| save.call(()), {t("Сохранить")} }
            }
        }
    }
}
