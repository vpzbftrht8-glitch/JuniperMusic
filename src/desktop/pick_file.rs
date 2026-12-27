//! Windows' own "Open file" window.

/// Runs a window that waits for the person on a thread of its own. Closing the app waits for
/// every `spawn_blocking` task, so a dialog left open there would keep the process alive.
/// Only one such window at a time.
pub(super) async fn modal<T: Send + 'static>(show: impl FnOnce() -> T + Send + 'static) -> std::io::Result<T> {
    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = SLOT.try_acquire().map_err(|_| std::io::ErrorKind::WouldBlock)?;
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new().name("native-dialog".into()).spawn(move || {
        let result = show();
        drop(permit);
        let _ = send.send(result);
    })?;
    receive.await.map_err(std::io::Error::other)
}

/// Asks for a TTML file. Blocks while the window is open: call it off the interface's thread.
#[cfg(windows)]
pub(super) fn ttml(owner: Option<isize>) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::{
        Win32::{
            Foundation::HWND,
            UI::Controls::Dialogs::{
                GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
            },
        },
        core::{PCWSTR, PWSTR},
    };

    let filter: Vec<u16> = "TTML\0*.ttml;*.xml\0*.*\0*.*\0\0".encode_utf16().collect();
    let mut file = vec![0u16; 32_768];
    let mut request = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: HWND(owner.unwrap_or_default() as *mut _),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: the buffers the request points to live until the call returns.
    if !unsafe { GetOpenFileNameW(&mut request) }.as_bool() {
        return None;
    }
    let length = file.iter().position(|&unit| unit == 0)?;
    Some(std::ffi::OsString::from_wide(&file[..length]).into())
}

#[cfg(not(windows))]
pub(super) fn ttml(_owner: Option<isize>) -> Option<std::path::PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn an_open_dialog_does_not_hold_the_runtime_on_exit() {
        let (ready, opened) = tokio::sync::oneshot::channel();
        let (release, closed) = mpsc::channel::<()>();
        let (done, shutdown) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            runtime.block_on(async {
                let task = tokio::spawn(super::modal(move || {
                    ready.send(()).unwrap();
                    let _ = closed.recv();
                }));
                opened.await.unwrap();
                task.abort();
            });
            drop(runtime);
            done.send(()).unwrap();
        });
        let exited = shutdown.recv_timeout(Duration::from_secs(3));
        release.send(()).unwrap();
        thread.join().unwrap();
        exited.unwrap();
    }
}
