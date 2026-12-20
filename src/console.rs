use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::core::PCWSTR;

fn wide_z(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn handle_is_valid(handle: Result<HANDLE, windows::core::Error>) -> bool {
    match handle {
        Ok(handle) => !handle.0.is_null() && handle.0 as isize != -1,
        Err(_) => false,
    }
}

fn ensure_handle(standard: STD_HANDLE, device: &str, write: bool) {
    if handle_is_valid(unsafe { GetStdHandle(standard) }) {
        return;
    }
    let device = wide_z(device);
    let access = if write {
        GENERIC_WRITE.0
    } else {
        GENERIC_READ.0
    };
    let opened = unsafe {
        CreateFileW(
            PCWSTR(device.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    if let Ok(handle) = opened {
        unsafe {
            let _ = SetStdHandle(standard, handle);
        }
    }
}

pub fn attach_parent_console() {
    let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok();
    if attached {
        ensure_handle(STD_OUTPUT_HANDLE, "CONOUT$", true);
        ensure_handle(STD_ERROR_HANDLE, "CONOUT$", true);
        ensure_handle(STD_INPUT_HANDLE, "CONIN$", false);
    } else {
        ensure_handle(STD_OUTPUT_HANDLE, "CONOUT$", true);
        ensure_handle(STD_ERROR_HANDLE, "CONOUT$", true);
    }
}
