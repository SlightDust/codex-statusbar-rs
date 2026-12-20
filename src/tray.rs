use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    GetForegroundWindow, GetSystemMetrics, HICON, ICONINFO, IsWindow, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
};
use windows::core::PCWSTR;

use crate::overlay::window::post_message;

pub const TRAY_CALLBACK_MESSAGE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 0x40;
const TRAY_ICON_ID: u32 = 1;
const TOOLTIP_LIMIT: usize = 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleVisibility = 1,
    PinCurrent = 2,
    Unpin = 3,
    ResetPosition = 4,
    Quit = 5,
}

impl TrayCommand {
    pub fn from_id(id: usize) -> Option<Self> {
        match id as u32 {
            1 => Some(Self::ToggleVisibility),
            2 => Some(Self::PinCurrent),
            3 => Some(Self::Unpin),
            4 => Some(Self::ResetPosition),
            5 => Some(Self::Quit),
            _ => None,
        }
    }
}

pub fn tray_tooltip(short_id: Option<&str>) -> String {
    let text = match short_id.filter(|id| !id.is_empty()) {
        Some(id) => format!("Codex {id} · Token 状态条"),
        None => String::from("Codex Token 状态条"),
    };
    let mut units: Vec<u16> = text.encode_utf16().take(TOOLTIP_LIMIT).collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn wide_z(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn icon_pixel(x: f32, y: f32, scale: f32) -> [u8; 4] {
    let coverage = |distance: f32| (0.5 - distance * scale).clamp(0.0, 1.0);
    let dx = ((x - 8.0).abs() - 3.5).max(0.0);
    let dy = ((y - 8.0).abs() - 3.5).max(0.0);
    let alpha = coverage(dx.hypot(dy) - 4.0);

    let dx = 7.0 - x;
    let dy = (y - 8.0).abs();
    let t = ((dx + dy) * 0.5).clamp(0.0, 3.0);
    let prompt = (dx - t).hypot(dy - t);
    let bar = (x - x.clamp(9.5, 12.0)).hypot(y - 11.0);
    let ink = coverage(prompt.min(bar) - 1.0);

    let gradient = (x + 2.0 * y) / 48.0;
    let channel = |start: f32, end: f32, dark: f32| {
        let light = start + (end - start) * gradient;
        ((light + (dark - light) * ink) * alpha).round() as u8
    };
    [
        channel(175.0, 255.0, 52.0),
        channel(255.0, 172.0, 32.0),
        channel(113.0, 70.0, 10.0),
        (255.0 * alpha).round() as u8,
    ]
}

fn create_icon() -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let height = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);
    let screen = unsafe { GetDC(None) };
    if screen.0.is_null() {
        return None;
    }
    let dc = unsafe { CreateCompatibleDC(Some(screen)) };
    unsafe { ReleaseDC(None, screen) };
    if dc.0.is_null() {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        bmiColors: Default::default(),
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(color) =
        (unsafe { CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) })
    else {
        unsafe {
            let _ = DeleteDC(dc);
        }
        return None;
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteDC(dc);
        }
        return None;
    }
    let pixels = unsafe {
        std::slice::from_raw_parts_mut(bits as *mut u8, (size as usize) * (height as usize) * 4)
    };
    let scale = size.min(height) as f32 / 16.0;
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index % size as usize) as f32 + 0.5;
        let y = (index / size as usize) as f32 + 0.5;
        *pixel = icon_pixel(x / scale, y / scale, scale);
    }
    let mask_bits = vec![0u8; ((size as usize) * (height as usize)).div_ceil(8) * 2];
    let mask = unsafe {
        CreateBitmap(
            size,
            height,
            1,
            1,
            Some(mask_bits.as_ptr().cast::<c_void>()),
        )
    };
    let icon = unsafe {
        CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: HBITMAP(color.0),
        })
    };
    unsafe {
        let _ = DeleteObject(HGDIOBJ(mask.0));
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteDC(dc);
    }
    icon.ok()
}

fn notify_data(handle: usize, icon: HICON, tooltip: &str) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: HWND(handle as *mut c_void),
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY_CALLBACK_MESSAGE,
        hIcon: icon,
        ..Default::default()
    };
    let tooltip = wide(tooltip);
    let count = tooltip.len().min(data.szTip.len() - 1);
    data.szTip[..count].copy_from_slice(&tooltip[..count]);
    data
}

pub struct TrayIcon {
    handle: usize,
    icon: HICON,
    tooltip: String,
    added: bool,
    taskbar_created_message: u32,
}

impl TrayIcon {
    pub fn add(handle: usize, tooltip: &str) -> Option<Self> {
        let icon = create_icon()?;
        let data = notify_data(handle, icon, tooltip);
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            unsafe {
                let _ = DestroyIcon(icon);
            }
            return None;
        }
        let created = wide_z("TaskbarCreated");
        let taskbar_created_message = unsafe {
            windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(PCWSTR(
                created.as_ptr(),
            ))
        };
        Some(Self {
            handle,
            icon,
            tooltip: tooltip.to_owned(),
            added: true,
            taskbar_created_message,
        })
    }

    pub fn handle(&self) -> usize {
        self.handle
    }

    pub fn taskbar_created_message(&self) -> u32 {
        self.taskbar_created_message
    }

    pub fn set_tooltip(&mut self, tooltip: &str) {
        if tooltip == self.tooltip {
            return;
        }
        self.tooltip = tooltip.to_owned();
        let data = notify_data(self.handle, self.icon, &self.tooltip);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    pub fn re_add(&mut self) {
        let data = notify_data(self.handle, self.icon, &self.tooltip);
        if unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            self.added = true;
        }
    }

    pub fn remove(&mut self) {
        if self.added {
            let data = notify_data(self.handle, self.icon, &self.tooltip);
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
            self.added = false;
        }
    }
}

pub fn show_menu(handle: usize, pinned: bool, pin_enabled: bool) -> Option<TrayCommand> {
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    let add =
        |flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS, id: usize, text: &str| {
            let text = wide_z(text);
            let _ = unsafe { AppendMenuW(menu, flags, id, PCWSTR(text.as_ptr())) };
        };
    add(
        MF_STRING,
        TrayCommand::ToggleVisibility as usize,
        "显示 / 隐藏",
    );
    add(MF_SEPARATOR, 0, "");
    let pin_flags = if pin_enabled {
        if pinned {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        }
    } else {
        MF_STRING | MF_GRAYED
    };
    add(pin_flags, TrayCommand::PinCurrent as usize, "固定当前会话");
    let unpin_flags = if pinned {
        MF_STRING
    } else {
        MF_STRING | MF_GRAYED
    };
    add(unpin_flags, TrayCommand::Unpin as usize, "取消固定");
    add(MF_SEPARATOR, 0, "");
    add(MF_STRING, TrayCommand::ResetPosition as usize, "重置位置");
    add(MF_SEPARATOR, 0, "");
    add(MF_STRING, TrayCommand::Quit as usize, "退出");

    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    let window = HWND(handle as *mut c_void);
    let previous = unsafe { GetForegroundWindow() };
    unsafe {
        let _ = SetForegroundWindow(window);
    }
    crate::overlay::window::set_menu_open(true);
    let command = unsafe {
        TrackPopupMenuEx(
            menu,
            TPM_RETURNCMD.0 | TPM_NONOTIFY.0 | TPM_RIGHTBUTTON.0,
            point.x,
            point.y,
            window,
            None,
        )
    };
    crate::overlay::window::set_menu_open(false);
    unsafe {
        let _ = PostMessageW(
            Some(window),
            windows::Win32::UI::WindowsAndMessaging::WM_NULL,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
        if !previous.0.is_null()
            && previous != window
            && IsWindow(Some(previous)).as_bool()
            && GetForegroundWindow() == window
        {
            let _ = SetForegroundWindow(previous);
        }
        let _ = DestroyMenu(menu);
    }
    TrayCommand::from_id(command.0 as usize)
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
        unsafe {
            let _ = DestroyIcon(self.icon);
        }
    }
}

pub fn post_command(handle: usize, command: TrayCommand) {
    post_message(
        handle,
        windows::Win32::UI::WindowsAndMessaging::WM_COMMAND,
        windows::Win32::Foundation::WPARAM(command as usize),
        windows::Win32::Foundation::LPARAM(0),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_prompt_points_right() {
        for size in [16, 20, 24, 32] {
            let scale = size as f32 / 16.0;
            let green = |x: f32, y: f32| {
                let center = |v: f32| ((v * scale).floor() + 0.5) / scale;
                icon_pixel(center(x), center(y), scale)[1]
            };
            assert!(green(7.0, 8.0) < green(4.0, 8.0));
            for y in [5.0, 11.0] {
                assert!(green(4.0, y) < green(7.0, y));
            }
        }
    }

    #[test]
    fn tooltip_is_bounded_and_uses_short_ids_only() {
        let tip = tray_tooltip(Some("01a29397"));
        assert!(tip.contains("01a29397"));
        assert!(tip.encode_utf16().count() <= TOOLTIP_LIMIT);
        let waiting = tray_tooltip(None);
        assert!(waiting.contains("Codex"));
        assert!(waiting.encode_utf16().count() <= TOOLTIP_LIMIT);
        let long = tray_tooltip(Some(&"x".repeat(200)));
        assert!(long.encode_utf16().count() <= TOOLTIP_LIMIT);
        let empty = tray_tooltip(Some(""));
        assert_eq!(empty, waiting);
    }

    #[test]
    fn command_ids_round_trip() {
        for command in [
            TrayCommand::ToggleVisibility,
            TrayCommand::PinCurrent,
            TrayCommand::Unpin,
            TrayCommand::ResetPosition,
            TrayCommand::Quit,
        ] {
            assert_eq!(TrayCommand::from_id(command as usize), Some(command));
        }
        assert_eq!(TrayCommand::from_id(0), None);
        assert_eq!(TrayCommand::from_id(99), None);
    }
}
