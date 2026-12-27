//! Windows' own "Open file" window.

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
