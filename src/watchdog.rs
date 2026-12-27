//! Restarts Juniper when its window has stopped answering, at once on Ctrl+R. It runs on its own
//! thread, so it works while the interface is frozen. A window that still answers handles
//! Ctrl+R itself, without closing (desktop/shell).

/// Checks in a row, one every [`PERIOD_MS`], without an answer before a restart: 30 seconds.
#[cfg(any(windows, test))]
const HUNG_CHECKS: u32 = 120;
#[cfg(windows)]
const PERIOD_MS: u64 = 250;
/// A restart while memory is exhausted would only make things worse.
#[cfg(any(windows, test))]
const NEEDED_MEMORY: u64 = 1 << 30;
/// How a restarted copy is told which process to wait for.
#[cfg(windows)]
const RESTART: &str = "--restart-after";

#[cfg(any(windows, test))]
#[derive(Default)]
struct Hang {
    checks: u32,
}

#[cfg(any(windows, test))]
impl Hang {
    /// True when the window has been silent long enough and there is memory to start again.
    fn should_restart(&mut self, answered: bool, free_memory: u64) -> bool {
        self.checks = if answered { 0 } else { self.checks.saturating_add(1) };
        self.checks >= HUNG_CHECKS && free_memory >= NEEDED_MEMORY
    }
}

#[cfg(windows)]
pub use windows_watchdog::{start, wait_for_previous};

#[cfg(windows)]
mod windows_watchdog {
    use super::{Hang, PERIOD_MS, RESTART};
    use std::{thread, time::Duration};
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HWND, LPARAM, WPARAM},
            System::{
                SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
                Threading::{GetCurrentProcess, OpenProcess, PROCESS_SYNCHRONIZE, TerminateProcess, WaitForSingleObject},
            },
            UI::{
                Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_R, VK_SHIFT},
                WindowsAndMessaging::{
                    EnumWindows, GW_OWNER, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowThreadProcessId,
                    IsWindowVisible, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL,
                },
            },
        },
        core::BOOL,
    };

    /// A restarted copy waits for the old one to be gone, or it would only bring it forward.
    pub fn wait_for_previous() {
        let mut args = std::env::args().skip(1);
        if args.next().as_deref() != Some(RESTART) {
            return;
        }
        let Some(pid) = args.next().and_then(|pid| pid.parse().ok()) else { return };
        // SAFETY: the handle is only waited on and closed. A process already gone fails to open.
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                WaitForSingleObject(process, 10_000);
                let _ = CloseHandle(process);
            }
        }
    }

    pub fn start() {
        let spawned = thread::Builder::new().name("watchdog".into()).spawn(watch);
        if let Err(error) = spawned {
            crate::journal::warn("watchdog", format!("not started: {error}"));
        }
    }

    fn watch() {
        let mut hang = Hang::default();
        let mut pressed = false;
        loop {
            thread::sleep(Duration::from_millis(PERIOD_MS));
            let Some(window) = main_window() else { continue };
            let answered = answers(window);
            // Ctrl+R alone: AltGr reads as Ctrl+Alt.
            let keys = down(VK_CONTROL) && down(VK_R) && !down(VK_MENU) && !down(VK_SHIFT);
            if keys && !pressed && !answered && ours_in_front(answered) {
                restart("Ctrl+R");
            }
            pressed = keys;
            if hang.should_restart(answered, free_memory()) {
                restart("the window stopped answering");
            }
        }
    }

    fn restart(why: &str) {
        crate::journal::warn("watchdog", format!("restarting: {why}"));
        let started = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe).arg(RESTART).arg(std::process::id().to_string()).spawn()
        });
        match started {
            // SAFETY: ends this process without running code that a frozen thread could block.
            Ok(_) => unsafe {
                let _ = TerminateProcess(GetCurrentProcess(), 0);
            },
            Err(error) => crate::journal::error("watchdog", format!("could not restart: {error}")),
        }
    }

    fn down(key: VIRTUAL_KEY) -> bool {
        // SAFETY: reads the keyboard state.
        unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
    }

    fn process_of(window: HWND) -> u32 {
        let mut pid = 0;
        // SAFETY: the pointer is valid for the call.
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        pid
    }

    /// Juniper's window is in front, or the stand-in Windows shows for a frozen one.
    fn ours_in_front(answered: bool) -> bool {
        // SAFETY: reads which window is in front, and its class into a buffer of the given size.
        let front = unsafe { GetForegroundWindow() };
        if process_of(front) == std::process::id() {
            return true;
        }
        let mut class = [0u16; 16];
        let length = unsafe { GetClassNameW(front, &mut class) };
        !answered && String::from_utf16_lossy(&class[..length.max(0) as usize]) == "Ghost"
    }

    fn main_window() -> Option<HWND> {
        unsafe extern "system" fn visit(window: HWND, found: LPARAM) -> BOOL {
            // SAFETY: `found` is the `Option<HWND>` below, alive while EnumWindows runs.
            unsafe {
                let ours = process_of(window) == std::process::id()
                    && IsWindowVisible(window).as_bool()
                    && GetWindow(window, GW_OWNER).map_or(true, |owner| owner.is_invalid());
                if ours {
                    *(found.0 as *mut Option<HWND>) = Some(window);
                }
                BOOL::from(!ours)
            }
        }
        let mut found: Option<HWND> = None;
        // SAFETY: the callback only writes through the pointer to `found`.
        // Stopping early is reported as an error, so the result says nothing.
        let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut found as *mut _ as isize)) };
        found
    }

    fn answers(window: HWND) -> bool {
        // SAFETY: WM_NULL carries nothing and changes nothing.
        let result = unsafe { SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 200, None) };
        result.0 != 0
    }

    fn free_memory() -> u64 {
        let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: the length is set as the call requires.
        match unsafe { GlobalMemoryStatusEx(&mut status) } {
            Ok(()) => status.ullAvailPhys,
            // Unknown: do not hold the restart back.
            Err(_) => u64::MAX,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_only_after_a_long_silence_with_memory_free() {
        let mut hang = Hang::default();
        for _ in 1..HUNG_CHECKS {
            assert!(!hang.should_restart(false, NEEDED_MEMORY));
        }
        assert!(!hang.should_restart(false, NEEDED_MEMORY - 1), "no memory: wait");
        assert!(hang.should_restart(false, NEEDED_MEMORY));
        assert!(!hang.should_restart(true, NEEDED_MEMORY), "it came back");
        assert!(!hang.should_restart(false, NEEDED_MEMORY), "the count starts over");
    }
}
