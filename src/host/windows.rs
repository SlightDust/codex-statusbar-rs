use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WIN32_ERROR};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::Storage::Packaging::Appx::GetPackageFamilyName;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible,
};
use windows::core::BOOL;
use windows::core::PWSTR;

use crate::host::identity::{
    CHROMIUM_TOP_LEVEL_CLASS, OwnedIdentity, PixelRect, WindowFacts, is_codex_desktop,
};

const MSIX_PATH_FRAGMENT: &str = "\\WindowsApps\\OpenAI.Codex_";

fn from_wide(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

fn rect_from(rect: RECT) -> PixelRect {
    PixelRect::from_edges(rect.left, rect.top, rect.right, rect.bottom)
}

fn hwnd(handle: usize) -> HWND {
    HWND(handle as *mut c_void)
}

pub fn foreground_root() -> Option<usize> {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return None;
    }
    let root = unsafe { GetAncestor(foreground, GA_ROOT) };
    let root = if root.0.is_null() { foreground } else { root };
    Some(root.0 as usize)
}

pub fn window_process(handle: usize) -> Option<u32> {
    let mut process_id = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd(handle), Some(&mut process_id));
    }
    (process_id != 0).then_some(process_id)
}

pub fn is_window(handle: usize) -> bool {
    handle != 0 && unsafe { IsWindow(Some(hwnd(handle))) }.as_bool()
}

pub fn process_identity(process_id: u32) -> OwnedIdentity {
    let empty = OwnedIdentity {
        image_name: None,
        package_family: None,
        image_path_has_msix_fragment: false,
    };
    let Ok(process) =
        (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) })
    else {
        return empty;
    };

    let mut family_length = 0u32;
    let family_status = unsafe { GetPackageFamilyName(process, &mut family_length, None) };
    let package_family = if family_status == WIN32_ERROR(122) && family_length > 0 {
        let mut buffer = vec![0u16; family_length as usize];
        let status = unsafe {
            GetPackageFamilyName(
                process,
                &mut family_length,
                Some(PWSTR(buffer.as_mut_ptr())),
            )
        };
        (status.0 == 0).then(|| from_wide(&buffer))
    } else {
        None
    };

    let mut length = 32768u32;
    let mut buffer = vec![0u16; length as usize];
    let path_status = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let image_path = path_status
        .ok()
        .map(|()| String::from_utf16_lossy(&buffer[..length as usize]));
    unsafe {
        let _ = CloseHandle(process);
    }

    let image_name = image_path.as_deref().and_then(|path| {
        path.rsplit(['\\', '/'])
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    });
    let image_path_has_msix_fragment = image_path.as_deref().is_some_and(|path| {
        path.to_lowercase()
            .contains(&MSIX_PATH_FRAGMENT.to_lowercase())
    });

    OwnedIdentity {
        image_name,
        package_family,
        image_path_has_msix_fragment,
    }
}

pub fn is_codex_process(process_id: u32) -> bool {
    is_codex_desktop(process_identity(process_id).as_identity())
}

pub fn window_rect(handle: usize) -> Option<PixelRect> {
    let window = hwnd(handle);
    let mut rect = RECT::default();
    let dwm = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast::<c_void>(),
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() || rect.right <= rect.left || rect.bottom <= rect.top {
        let mut raw = RECT::default();
        unsafe { GetWindowRect(window, &mut raw) }.ok()?;
        rect = raw;
    }
    Some(rect_from(rect))
}

pub fn window_dpi(handle: usize) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd(handle)) };
    if dpi == 0 { 96 } else { dpi }
}

pub fn monitor_work_area(handle: usize) -> PixelRect {
    let monitor = unsafe { MonitorFromWindow(hwnd(handle), MONITOR_DEFAULTTONEAREST) };
    if monitor.0.is_null() {
        return PixelRect::default();
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return PixelRect::default();
    }
    rect_from(info.rcWork)
}

pub fn is_minimized(handle: usize) -> bool {
    unsafe { IsIconic(hwnd(handle)) }.as_bool()
}

unsafe extern "system" fn enum_proc(window: HWND, lparam: LPARAM) -> BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    list.push(window);
    BOOL(1)
}

fn top_level_windows() -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    let _ = unsafe {
        EnumWindows(
            Some(enum_proc),
            LPARAM((&mut list as *mut Vec<HWND>) as isize),
        )
    };
    list
}

fn class_name(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(window, &mut buffer) };
    if length > 0 {
        String::from_utf16_lossy(&buffer[..length as usize])
    } else {
        String::new()
    }
}

pub fn collect_candidates() -> Vec<WindowFacts> {
    let mut identities: HashMap<u32, bool> = HashMap::new();
    let mut facts = Vec::new();
    for window in top_level_windows() {
        let Some(process_id) = window_process(window.0 as usize) else {
            continue;
        };
        let codex = *identities
            .entry(process_id)
            .or_insert_with(|| is_codex_process(process_id));
        if !codex {
            continue;
        }
        let handle = window.0 as usize;
        let ex_style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
        let owner = unsafe { GetWindow(window, GW_OWNER) }.map_or(0, |owner| owner.0 as usize);
        facts.push(WindowFacts {
            handle,
            process_id,
            is_codex_process: true,
            is_visible: unsafe { IsWindowVisible(window) }.as_bool(),
            is_minimized: unsafe { IsIconic(window) }.as_bool(),
            owner_handle: owner,
            ex_style,
            bounds: window_rect(handle).unwrap_or_default(),
            class_is_chromium: class_name(window) == CHROMIUM_TOP_LEVEL_CLASS,
        });
    }
    facts
}

pub fn owns_visible_popup(
    candidates: &[WindowFacts],
    process_id: u32,
    host_handle: usize,
    strip: PixelRect,
) -> bool {
    candidates.iter().any(|item| {
        item.process_id == process_id
            && item.handle != host_handle
            && item.is_visible
            && !item.is_minimized
            && item.bounds.is_usable()
            && item.bounds.intersects(strip)
    })
}
