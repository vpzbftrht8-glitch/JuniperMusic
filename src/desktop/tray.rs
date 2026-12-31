//! Windows system tray (notification area) icon, native popup menu, and startup registry entry.
//!
//! Commands from the tray subclass arrive inside the main window procedure and are forwarded over
//! an unbounded channel to the Dioxus UI task, matching `system_media.rs`. Platform Win32 calls
//! live in `platform`; pure state, tooltip formatting, menu specification, pixel conversion, and
//! startup path quoting live at module scope so they are fully unit-tested on every host.

use super::player::Player;
use crate::model::{APP_NAME, Playback, Repeat, WaveMode};
use std::path::Path;

/// Maximum UTF-16 code units in `NOTIFYICONDATAW::szTip` excluding the trailing NUL terminator.
pub(crate) const MAX_TOOLTIP_UTF16: usize = 127;

/// Registry subkey and value name for per-user Windows login autostart.
#[cfg_attr(any(not(windows), test), allow(dead_code))]
pub(crate) const AUTOSTART_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg_attr(any(not(windows), test), allow(dead_code))]
pub(crate) const AUTOSTART_VALUE_NAME: &str = "JuniperMusic";

/// Commands emitted by the system tray icon and its context menu.
///
/// Kept as a clean, extensible enum so additional tray actions (such as toggling the Stage 4
/// Desktop Lyrics Overlay) can be added as one variant plus one entry in [`build_menu_items`].
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrayCommand {
    PlayPause,
    Next,
    Previous,
    ShowAndFocus,
    ToggleVisibility,
    Quit,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl TrayCommand {
    const ID_PLAY_PAUSE: u32 = 1001;
    const ID_NEXT: u32 = 1002;
    const ID_PREVIOUS: u32 = 1003;
    const ID_TOGGLE_VISIBILITY: u32 = 1004;
    const ID_QUIT: u32 = 1005;

    pub(crate) fn menu_id(self) -> Option<u32> {
        match self {
            Self::PlayPause => Some(Self::ID_PLAY_PAUSE),
            Self::Next => Some(Self::ID_NEXT),
            Self::Previous => Some(Self::ID_PREVIOUS),
            Self::ToggleVisibility => Some(Self::ID_TOGGLE_VISIBILITY),
            Self::Quit => Some(Self::ID_QUIT),
            Self::ShowAndFocus => None,
        }
    }

    pub(crate) fn from_menu_id(id: u32) -> Option<Self> {
        match id {
            Self::ID_PLAY_PAUSE => Some(Self::PlayPause),
            Self::ID_NEXT => Some(Self::Next),
            Self::ID_PREVIOUS => Some(Self::Previous),
            Self::ID_TOGGLE_VISIBILITY => Some(Self::ToggleVisibility),
            Self::ID_QUIT => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Snapshot of player and window state rendered by the tray icon and its popup menu.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TrayState {
    pub playing: bool,
    pub can_previous: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    pub window_hidden: bool,
    pub tooltip: String,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            playing: false,
            can_previous: false,
            can_toggle: false,
            can_next: false,
            window_hidden: false,
            tooltip: APP_NAME.to_owned(),
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
impl TrayState {
    pub(super) fn from_player(player: &Player, window_hidden: bool) -> Self {
        let available = player.playable();
        let station = player.radio.as_ref().map(crate::radio::Station::as_track);
        let radio = station.is_some();
        let track = station.as_ref().or(player.settings.queue.current.as_ref());
        let current = track.is_some() && !radio;
        let next = (!radio && !player.settings.queue.upcoming.is_empty())
            || (current
                && (player.settings.repeat == Repeat::All
                    || player.settings.extensions.wave_mode != WaveMode::Off));
        let playing =
            track.is_some() && matches!(player.state.status, Playback::Playing | Playback::Buffering);
        let tooltip = format_tooltip(
            playing,
            track.map(|item| item.title.as_str()),
            track.map(|item| item.artist.as_str()),
        );
        Self {
            playing,
            can_previous: available && current,
            can_toggle: available && (current || next || radio),
            can_next: available && next,
            window_hidden,
            tooltip,
        }
    }
}

/// Platform-independent specification of one entry in the tray popup menu.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MenuItem {
    Action {
        id: u32,
        command: TrayCommand,
        label: &'static str,
        enabled: bool,
        checked: bool,
    },
    Separator,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl MenuItem {
    fn action(command: TrayCommand, label: &'static str, enabled: bool, checked: bool) -> Self {
        Self::Action {
            id: command.menu_id().expect("tray menu item command must have an id"),
            command,
            label,
            enabled,
            checked,
        }
    }
}

/// Builds the localized popup menu entries for `state` using the current interface language.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn build_menu_items(state: &TrayState) -> Vec<MenuItem> {
    use crate::i18n::t;

    let play_pause_label = if state.playing {
        t("Пауза")
    } else {
        t("Воспроизвести")
    };
    let visibility_label = if state.window_hidden {
        t("Показать окно")
    } else {
        t("Скрыть окно")
    };

    vec![
        MenuItem::action(TrayCommand::PlayPause, play_pause_label, state.can_toggle, false),
        MenuItem::action(TrayCommand::Next, t("Следующий трек"), state.can_next, false),
        MenuItem::action(TrayCommand::Previous, t("Предыдущий трек"), state.can_previous, false),
        MenuItem::Separator,
        MenuItem::action(TrayCommand::ToggleVisibility, visibility_label, true, false),
        MenuItem::Separator,
        MenuItem::action(TrayCommand::Quit, t("Выход"), true, false),
    ]
}

/// Formats the tray icon tooltip for the current playback state.
pub(crate) fn format_tooltip(playing: bool, title: Option<&str>, artist: Option<&str>) -> String {
    if !playing {
        return APP_NAME.to_owned();
    }
    let title = title.map(str::trim).filter(|text| !text.is_empty());
    let artist = artist.map(str::trim).filter(|text| !text.is_empty());
    match (title, artist) {
        (Some(title), Some(artist)) => format!("{APP_NAME} — {title} · {artist}"),
        (Some(title), None) => format!("{APP_NAME} — {title}"),
        (None, _) => APP_NAME.to_owned(),
    }
}

/// Encodes `text` into a NUL-terminated UTF-16 buffer of 128 code units (at most 127 content
/// units), truncating cleanly on scalar boundaries with `…` so surrogate pairs are never split.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn encode_tooltip_utf16(text: &str) -> [u16; 128] {
    let mut out = [0u16; 128];
    let total_units: usize = text.chars().map(char::len_utf16).sum();
    let mut pos = 0usize;
    if total_units <= MAX_TOOLTIP_UTF16 {
        for ch in text.chars() {
            let mut buf = [0u16; 2];
            let encoded = ch.encode_utf16(&mut buf);
            out[pos..pos + encoded.len()].copy_from_slice(encoded);
            pos += encoded.len();
        }
        return out;
    }

    // Reserve one UTF-16 code unit for the trailing ellipsis (`…`).
    let limit = MAX_TOOLTIP_UTF16 - 1;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if pos + len > limit {
            break;
        }
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        out[pos..pos + encoded.len()].copy_from_slice(encoded);
        pos += encoded.len();
    }
    out[pos] = '…' as u16;
    out
}

/// Converts packed RGBA8 pixel bytes into little-endian `0xAARRGGBB` words for a 32-bit Win32 DIB.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn rgba_to_bgra_u32(rgba: &[u8]) -> Vec<u32> {
    rgba.as_chunks::<4>().0.iter()
        .map(|px| {
            u32::from(px[3]) << 24
                | u32::from(px[0]) << 16
                | u32::from(px[1]) << 8
                | u32::from(px[2])
        })
        .collect()
}

/// The command of the login entry: the quoted path of the program.
#[cfg_attr(any(not(windows), test), allow(dead_code))]
pub(crate) fn startup_command(exe: &Path) -> Option<String> {
    let path = exe.to_str()?;
    (!path.trim().is_empty() && !path.contains(['"', '\0', '\r', '\n'])).then(|| format!("\"{path}\""))
}

pub(super) use platform::{
    set_launch_at_startup, shutdown, sync_launch_at_startup, update, update_player, use_tray,
};

#[cfg(windows)]
mod platform {
    use super::{
        MenuItem, TrayCommand, TrayState, build_menu_items, encode_tooltip_utf16,
        rgba_to_bgra_u32,
    };
    use crate::desktop::{Ui, player::Player, shell, system_media};
    use dioxus::prelude::*;
    use std::{
        cell::RefCell,
        sync::{
            Mutex,
            atomic::{AtomicU32, Ordering},
        },
    };
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection,
                DIB_RGB_COLORS, DeleteObject,
            },
            UI::{
                Shell::{
                    DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
                    NIM_MODIFY, NOTIFYICONDATAW, RemoveWindowSubclass, SetWindowSubclass,
                    Shell_NotifyIconW,
                },
                WindowsAndMessaging::{
                    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu,
                    GetCursorPos, GetSystemMetrics, HICON, ICONINFO, IDI_APPLICATION, IsIconic,
                    IsWindowVisible, LoadIconW, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING,
                    PostMessageW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SW_RESTORE,
                    SW_SHOW, SetForegroundWindow, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD,
                    TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK,
                    WM_LBUTTONUP, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP,
                },
            },
        },
        core::{PCWSTR, w},
    };

    const SUBCLASS_ID: usize = 0x4A4D_5452;
    const TRAY_ICON_ID: u32 = 1;
    const WM_TRAY_ICON: u32 = WM_APP + 0x4A;

    static SENDER: Mutex<Option<UnboundedSender<TrayCommand>>> = Mutex::new(None);
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

    thread_local! {
        static BACKEND: RefCell<Option<Backend>> = const { RefCell::new(None) };
    }

    fn send(command: TrayCommand) {
        if let Ok(sender) = SENDER.lock()
            && let Some(sender) = sender.as_ref()
        {
            let _ = sender.send(command);
        }
    }

    pub(in crate::desktop) fn use_tray(ui: Ui) {
        let window = shell::use_window();
        let attach_window = window.clone();
        use_hook(move || {
            if let Some(hwnd) = attach_window.hwnd() {
                let initial = TrayState::from_player(&ui.player.peek(), attach_window.is_hidden());
                attach(HWND(hwnd as _), initial);
            }
        });
        use_future(move || {
            let window = window.clone();
            async move {
                let (sender, mut receiver) = unbounded_channel::<TrayCommand>();
                if let Ok(mut slot) = SENDER.lock() {
                    *slot = Some(sender);
                }
                while let Some(command) = receiver.recv().await {
                    match command {
                        TrayCommand::PlayPause => {
                            ui.transport(Player::toggle);
                            system_media::update(&ui.player.peek());
                            update(&ui.player.peek(), window.is_hidden());
                        }
                        TrayCommand::Next => {
                            ui.transport(|player| player.next(false));
                            system_media::update(&ui.player.peek());
                            update(&ui.player.peek(), window.is_hidden());
                        }
                        TrayCommand::Previous => {
                            ui.transport(Player::previous);
                            system_media::update(&ui.player.peek());
                            update(&ui.player.peek(), window.is_hidden());
                        }
                        TrayCommand::ShowAndFocus => {
                            window.show_and_focus();
                            update(&ui.player.peek(), false);
                        }
                        TrayCommand::ToggleVisibility => {
                            if window.is_hidden() {
                                window.show_and_focus();
                                update(&ui.player.peek(), false);
                            } else {
                                crate::desktop::hide_to_tray(ui, &window);
                            }
                        }
                        TrayCommand::Quit => {
                            crate::desktop::quit_from_tray(ui, &window);
                        }
                    }
                }
            }
        });
    }

    pub(in crate::desktop) fn update(player: &Player, window_hidden: bool) {
        BACKEND.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut()
                && let Some(backend) = slot.as_mut()
            {
                let next = TrayState::from_player(player, window_hidden);
                backend.apply_state(next);
            }
        });
    }

    pub(in crate::desktop) fn update_player(player: &Player) {
        BACKEND.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut()
                && let Some(backend) = slot.as_mut()
            {
                let hidden = backend.state.window_hidden;
                let next = TrayState::from_player(player, hidden);
                backend.apply_state(next);
            }
        });
    }

    pub(in crate::desktop) fn shutdown() {
        if let Ok(mut slot) = SENDER.lock() {
            slot.take();
        }
        BACKEND.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                slot.take();
            }
        });
    }

    /// Writes or removes the per-user Windows login startup entry for the current executable.
    pub(in crate::desktop) fn set_launch_at_startup(enabled: bool) -> Result<(), String> {
        #[cfg(test)]
        {
            let _ = enabled;
            Ok(())
        }
        #[cfg(not(test))]
        {
            use super::{AUTOSTART_SUBKEY, AUTOSTART_VALUE_NAME, startup_command};
            use windows::Win32::{
                Foundation::ERROR_FILE_NOT_FOUND,
                System::Registry::{
                    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
                },
            };
            let subkey: Vec<u16> = AUTOSTART_SUBKEY.encode_utf16().chain([0]).collect();
            let value_name: Vec<u16> = AUTOSTART_VALUE_NAME.encode_utf16().chain([0]).collect();
            if enabled {
                let exe = std::env::current_exe().map_err(|error| error.to_string())?;
                let command = startup_command(&exe)
                    .ok_or_else(|| "executable path could not be formatted".to_owned())?;
                let data: Vec<u16> = command.encode_utf16().chain([0]).collect();
                // SAFETY: all strings are NUL-terminated UTF-16 buffers alive for this call.
                let status = unsafe {
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER,
                        PCWSTR(subkey.as_ptr()),
                        PCWSTR(value_name.as_ptr()),
                        REG_SZ.0,
                        Some(data.as_ptr().cast()),
                        (data.len() * 2) as u32,
                    )
                };
                if status.0 != 0 {
                    return Err(format!("RegSetKeyValueW failed with error {}", status.0));
                }
            } else {
                // SAFETY: NUL-terminated UTF-16 strings alive for this call.
                let status = unsafe {
                    RegDeleteKeyValueW(
                        HKEY_CURRENT_USER,
                        PCWSTR(subkey.as_ptr()),
                        PCWSTR(value_name.as_ptr()),
                    )
                };
                if status.0 != 0 && status != ERROR_FILE_NOT_FOUND {
                    return Err(format!("RegDeleteKeyValueW failed with error {}", status.0));
                }
            }
            Ok(())
        }
    }

    /// Keeps the registry entry pointing at the current executable when autostart is enabled.
    pub(in crate::desktop) fn sync_launch_at_startup(enabled: bool) {
        if enabled && let Err(error) = set_launch_at_startup(true) {
            crate::journal::warn("tray", format!("could not refresh Windows startup entry: {error}"));
        }
    }

    fn attach(hwnd: HWND, initial: TrayState) {
        // SAFETY: static NUL-terminated message name.
        let created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        TASKBAR_CREATED.store(created, Ordering::Relaxed);
        let mut backend = Backend::new(hwnd, initial);
        backend.add_icon();
        BACKEND.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                *slot = Some(backend);
            }
        });
        // SAFETY: `hwnd` is this thread's live main window; removed on `WM_NCDESTROY`.
        if !unsafe { SetWindowSubclass(hwnd, Some(procedure), SUBCLASS_ID, 0) }.as_bool() {
            crate::journal::warn("tray", "system tray unavailable: could not subclass window");
        }
    }

    fn create_tray_icon() -> (HICON, bool) {
        if let Some(icon) = build_app_icon() {
            return (icon, true);
        }
        // SAFETY: standard system icon fallback; shared icons are not destroyed.
        match unsafe { LoadIconW(None, IDI_APPLICATION) } {
            Ok(icon) => (icon, false),
            Err(_) => (HICON::default(), false),
        }
    }

    fn build_app_icon() -> Option<HICON> {
        let (rgba, width, height) = crate::desktop::window_icon()?;
        let source = image::RgbaImage::from_raw(width, height, rgba)?;
        // SAFETY: plain metric queries.
        let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
        let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.clamp(16, 64) as u32;
        let resized =
            image::imageops::resize(&source, cx, cy, image::imageops::FilterType::Lanczos3);
        let pixels = rgba_to_bgra_u32(resized.as_raw());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cx as i32,
                biHeight: -(cy as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: describes a `cx`×`cy` 32-bit DIB; `bits` receives its pixel buffer.
        let color =
            unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
        if bits.is_null() {
            // SAFETY: `color` was just created and is not owned elsewhere.
            let _ = unsafe { DeleteObject(color.into()) };
            return None;
        }
        // SAFETY: `bits` holds exactly `cx * cy` 32-bit pixels.
        unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), pixels.len()) };
        let stride = cx.div_ceil(16) as usize * 2;
        let zeros = vec![0u8; stride * cy as usize];
        // SAFETY: `zeros` contains `cy` WORD-aligned rows of `cx` bits.
        let mask =
            unsafe { CreateBitmap(cx as i32, cy as i32, 1, 1, Some(zeros.as_ptr().cast())) };
        let icon = (!mask.is_invalid()).then(|| {
            let icon_info = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: color,
            };
            // SAFETY: both bitmaps are valid; `CreateIconIndirect` copies them.
            unsafe { CreateIconIndirect(&icon_info) }.ok()
        });
        // SAFETY: temporary bitmaps are no longer needed once the icon is created.
        unsafe {
            let _ = DeleteObject(color.into());
            if !mask.is_invalid() {
                let _ = DeleteObject(mask.into());
            }
        }
        icon.flatten()
    }

    fn show_context_menu(hwnd: HWND, mut state: TrayState) {
        // Cross-check actual window visibility so the menu label is always accurate.
        // SAFETY: `hwnd` is our live window on its owning thread.
        state.window_hidden = !unsafe { IsWindowVisible(hwnd).as_bool() };
        let items = build_menu_items(&state);

        // SAFETY: Win32 popup menu created, shown via `TrackPopupMenu`, and destroyed before return.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            for item in &items {
                match item {
                    MenuItem::Separator => {
                        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                    }
                    MenuItem::Action {
                        id,
                        label,
                        enabled,
                        checked,
                        ..
                    } => {
                        let mut flags = MF_STRING;
                        if !*enabled {
                            flags |= MF_GRAYED;
                        }
                        if *checked {
                            flags |= MF_CHECKED;
                        }
                        let wide: Vec<u16> = label.encode_utf16().chain([0]).collect();
                        let _ = AppendMenuW(menu, flags, *id as usize, PCWSTR(wide.as_ptr()));
                    }
                }
            }

            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            // Required by Windows (KB135788) so clicking outside dismisses the tray popup menu.
            let _ = SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);

            if chosen.0 > 0
                && let Some(command) = TrayCommand::from_menu_id(chosen.0 as u32)
            {
                send(command);
            }
        }
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if message == WM_TRAY_ICON {
            let event = (lparam.0 as u32) & 0xffff;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    // Activate immediately while still inside the user-input event so Windows
                    // grants foreground focus reliably, then sync Dioxus/Blitz visibility state.
                    // SAFETY: `hwnd` is our live window on its owning thread.
                    unsafe {
                        let _ = ShowWindow(
                            hwnd,
                            if IsIconic(hwnd).as_bool() {
                                SW_RESTORE
                            } else {
                                SW_SHOW
                            },
                        );
                        let _ = SetForegroundWindow(hwnd);
                    }
                    send(TrayCommand::ShowAndFocus);
                    return LRESULT(0);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    // Snapshot and release the `RefCell` borrow before entering the modal menu loop.
                    let snapshot = BACKEND.with(|slot| {
                        slot.try_borrow()
                            .ok()
                            .and_then(|backend| backend.as_ref().map(|b| b.state.clone()))
                    });
                    if let Some(snapshot) = snapshot {
                        show_context_menu(hwnd, snapshot);
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }

        let created = TASKBAR_CREATED.load(Ordering::Relaxed);
        if created != 0 && message == created {
            BACKEND.with(|slot| {
                if let Ok(mut slot) = slot.try_borrow_mut()
                    && let Some(backend) = slot.as_mut()
                {
                    backend.added = false;
                    backend.add_icon();
                }
            });
        }

        if message == WM_NCDESTROY {
            // SAFETY: removes this procedure from the window it was installed on.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(procedure), SUBCLASS_ID) };
            BACKEND.with(|slot| {
                if let Ok(mut slot) = slot.try_borrow_mut() {
                    slot.take();
                }
            });
        }

        // SAFETY: forwards unhandled messages to the next subclass in the chain.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    struct Backend {
        hwnd: HWND,
        icon: HICON,
        owned_icon: bool,
        added: bool,
        state: TrayState,
    }

    impl Backend {
        fn new(hwnd: HWND, state: TrayState) -> Self {
            let (icon, owned_icon) = create_tray_icon();
            Self {
                hwnd,
                icon,
                owned_icon,
                added: false,
                state,
            }
        }

        fn notify_data(&self) -> NOTIFYICONDATAW {
            NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ICON_ID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: self.icon,
                szTip: encode_tooltip_utf16(&self.state.tooltip),
                ..Default::default()
            }
        }

        fn add_icon(&mut self) {
            if self.added || self.icon.is_invalid() {
                return;
            }
            let data = self.notify_data();
            // SAFETY: `data` has `cbSize` set and references our live window and icon.
            self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool();
            if !self.added {
                crate::journal::warn("tray", "Shell_NotifyIconW(NIM_ADD) failed");
            }
        }

        fn update_tooltip(&mut self) {
            if !self.added {
                self.add_icon();
                return;
            }
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ICON_ID,
                uFlags: NIF_TIP,
                szTip: encode_tooltip_utf16(&self.state.tooltip),
                ..Default::default()
            };
            // SAFETY: `data` has `cbSize` set and identifies the registered tray icon.
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }

        fn apply_state(&mut self, next: TrayState) {
            let tooltip_changed = self.state.tooltip != next.tooltip;
            self.state = next;
            if tooltip_changed {
                self.update_tooltip();
            }
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            if self.added {
                let data = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: TRAY_ICON_ID,
                    ..Default::default()
                };
                // SAFETY: deletes the tray icon previously added for `(hwnd, TRAY_ICON_ID)`.
                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
                self.added = false;
            }
            if self.owned_icon && !self.icon.is_invalid() {
                // SAFETY: `icon` was created via `CreateIconIndirect` and is destroyed once.
                let _ = unsafe { DestroyIcon(self.icon) };
                self.owned_icon = false;
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use crate::desktop::{Ui, player::Player};

    pub(in crate::desktop) fn use_tray(_ui: Ui) {}

    pub(in crate::desktop) fn update(_player: &Player, _window_hidden: bool) {}

    pub(in crate::desktop) fn update_player(_player: &Player) {}

    pub(in crate::desktop) fn shutdown() {}

    pub(in crate::desktop) fn set_launch_at_startup(_enabled: bool) -> Result<(), String> {
        Ok(())
    }

    pub(in crate::desktop) fn sync_launch_at_startup(_enabled: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_names_the_song_and_fits_the_tray() {
        assert_eq!(format_tooltip(false, Some("Song"), Some("Artist")), "Juniper Music");
        assert_eq!(format_tooltip(true, Some("Song"), Some("Artist")), "Juniper Music — Song · Artist");
        let long = encode_tooltip_utf16(&"a".repeat(300));
        assert_eq!(long[127], 0);
        assert_eq!(long[126], '…' as u16);
    }

    #[test]
    fn startup_command_quotes_the_path() {
        assert_eq!(startup_command(Path::new(r"C:\Program Files\Juniper\juniper.exe")).unwrap(), r#""C:\Program Files\Juniper\juniper.exe""#);
        assert!(startup_command(Path::new("")).is_none());
    }
}
