use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent, WINEVENTPROC,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_LOCATIONCHANGE,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, GWL_EXSTYLE, GetMessageW, HTTRANSPARENT,
    IDC_ARROW, LoadCursorW, MA_NOACTIVATE, MSG, PostMessageW, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOREDRAW, SWP_NOSENDCHANGING,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA,
    UpdateLayeredWindow, WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_QUIT, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::host::PixelRect;
use crate::overlay::render::PixelSurface;

pub const WM_APP_UPDATE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
pub const WM_APP_HOST: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;
pub const WM_APP_LOCATE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 3;
pub const WM_APP_TRAY: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 4;
pub const WM_APP_QUIT: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 5;

pub const FLAG_FOREGROUND: u32 = 1;
pub const FLAG_LOCATION: u32 = 2;

const OVERLAY_CLASS: &str = "CodexStatusbarRsOverlay";
const TRAY_CLASS: &str = "CodexStatusbarRsTray";

static HOOK_TARGET: AtomicIsize = AtomicIsize::new(0);
static HOOK_FLAGS: AtomicU32 = AtomicU32::new(0);
static MENU_OPEN: AtomicBool = AtomicBool::new(false);

type WindowHandler = Box<dyn FnMut(u32, WPARAM, LPARAM) -> Option<LRESULT>>;

thread_local! {
    static OVERLAY_HANDLER: RefCell<Option<WindowHandler>> = RefCell::new(None);
    static TRAY_HANDLER: RefCell<Option<WindowHandler>> = RefCell::new(None);
}

pub fn take_hook_flags() -> u32 {
    HOOK_FLAGS.swap(0, Ordering::SeqCst)
}

fn hwnd(handle: usize) -> HWND {
    HWND(handle as *mut c_void)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn register_class(name: &str, proc: windows::Win32::UI::WindowsAndMessaging::WNDPROC) -> bool {
    let class_name = wide(name);
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: proc,
        hInstance: unsafe { GetModuleHandleW(None) }.unwrap_or_default().into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe { RegisterClassExW(&class) != 0 }
}

fn dispatch_handler(
    slot: &'static std::thread::LocalKey<RefCell<Option<WindowHandler>>>,
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if MENU_OPEN.load(Ordering::SeqCst) {
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    }
    let handler = slot.with(|cell| cell.borrow_mut().take());
    let Some(mut callback) = handler else {
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    let result = callback(message, wparam, lparam);
    slot.with(|cell| {
        let mut borrowed = cell.borrow_mut();
        if borrowed.is_none() {
            *borrowed = Some(callback);
        }
    });
    match result {
        Some(value) => value,
        None => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

pub fn set_menu_open(open: bool) {
    MENU_OPEN.store(open, Ordering::SeqCst);
}

unsafe extern "system" fn overlay_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => dispatch_handler(&OVERLAY_HANDLER, window, message, wparam, lparam),
    }
}

unsafe extern "system" fn tray_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    dispatch_handler(&TRAY_HANDLER, window, message, wparam, lparam)
}

pub fn set_overlay_handler(handler: Option<WindowHandler>) {
    OVERLAY_HANDLER.with(|slot| *slot.borrow_mut() = handler);
}

pub fn set_tray_handler(handler: Option<WindowHandler>) {
    TRAY_HANDLER.with(|slot| *slot.borrow_mut() = handler);
}

pub fn post_message(handle: usize, message: u32, wparam: WPARAM, lparam: LPARAM) {
    if handle != 0 {
        let _ = unsafe { PostMessageW(Some(hwnd(handle)), message, wparam, lparam) };
    }
}

pub struct OverlayWindow {
    handle: usize,
    surface: Option<LayeredSurface>,
}

struct LayeredSurface {
    dc: HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    previous: HGDIOBJ,
    bits: *mut c_void,
    width: i32,
    height: i32,
}

impl LayeredSurface {
    fn new(width: i32, height: i32) -> Option<Self> {
        let width = width.max(1);
        let height = height.max(1);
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
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: Default::default(),
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bitmap) =
            (unsafe { CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) })
        else {
            unsafe {
                let _ = DeleteDC(dc);
            }
            return None;
        };
        if bits.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(dc);
            }
            return None;
        }
        let previous = unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) };
        Some(Self {
            dc,
            bitmap,
            previous,
            bits,
            width,
            height,
        })
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

impl OverlayWindow {
    pub fn create() -> Option<Self> {
        if !register_class(OVERLAY_CLASS, Some(overlay_proc)) {
            return None;
        }
        let class_name = wide(OVERLAY_CLASS);
        let title = wide("Codex Statusbar");
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(
                    WS_EX_LAYERED.0
                        | WS_EX_TOOLWINDOW.0
                        | WS_EX_TOPMOST.0
                        | WS_EX_NOACTIVATE.0
                        | WS_EX_TRANSPARENT.0,
                ),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
        }
        .ok()?;
        Some(Self {
            handle: window.0 as usize,
            surface: None,
        })
    }

    pub fn handle(&self) -> usize {
        self.handle
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(hwnd(self.handle), SW_HIDE);
        }
    }

    pub fn move_only(&self, x: i32, y: i32) {
        unsafe {
            let _ = SetWindowPos(
                hwnd(self.handle),
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | SWP_NOOWNERZORDER
                    | SWP_NOREDRAW
                    | SWP_NOSENDCHANGING,
            );
        }
    }

    pub fn apply(&mut self, rect: PixelRect, surface: &PixelSurface, visible: bool) -> bool {
        if !visible {
            self.hide();
            return true;
        }
        let width = rect.width();
        let height = rect.height();
        if width <= 0 || height <= 0 || surface.width != width || surface.height != height {
            return false;
        }
        let needs_surface = self
            .surface
            .as_ref()
            .is_none_or(|existing| existing.width != width || existing.height != height);
        if needs_surface {
            self.surface = LayeredSurface::new(width, height);
        }
        let Some(layered) = self.surface.as_ref() else {
            return false;
        };
        unsafe {
            std::ptr::copy_nonoverlapping(
                surface.pixels.as_ptr(),
                layered.bits as *mut u8,
                surface.pixels.len(),
            );
            let destination = windows::Win32::Foundation::POINT {
                x: rect.left,
                y: rect.top,
            };
            let size = windows::Win32::Foundation::SIZE {
                cx: width,
                cy: height,
            };
            let source = windows::Win32::Foundation::POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: 0,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: 1,
            };
            let _ = SelectObject(layered.dc, HGDIOBJ(layered.bitmap.0));
            let result = UpdateLayeredWindow(
                hwnd(self.handle),
                None,
                Some(&destination),
                Some(&size),
                Some(layered.dc),
                Some(&source),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            result.is_ok()
        }
    }

    pub fn show_without_activation(&self) {
        unsafe {
            let _ = ShowWindow(hwnd(self.handle), SW_SHOWNOACTIVATE);
        }
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(hwnd(self.handle));
        }
    }
}

pub struct TrayWindow {
    handle: usize,
}

impl TrayWindow {
    pub fn create() -> Option<Self> {
        if !register_class(TRAY_CLASS, Some(tray_proc)) {
            return None;
        }
        let class_name = wide(TRAY_CLASS);
        let title = wide("Codex Statusbar Tray");
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .ok()?;
        Some(Self {
            handle: window.0 as usize,
        })
    }

    pub fn handle(&self) -> usize {
        self.handle
    }
}

impl Drop for TrayWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(hwnd(self.handle));
        }
    }
}

unsafe extern "system" fn event_hook_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    _window: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        HOOK_FLAGS.fetch_or(FLAG_FOREGROUND, Ordering::SeqCst);
    } else {
        HOOK_FLAGS.fetch_or(FLAG_LOCATION, Ordering::SeqCst);
    }
    let target = HOOK_TARGET.load(Ordering::SeqCst);
    if target != 0 {
        let _ = unsafe {
            PostMessageW(
                Some(hwnd(target as usize)),
                WM_APP_HOST,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

pub fn set_hook_target(handle: usize) {
    HOOK_TARGET.store(handle as isize, Ordering::SeqCst);
}

pub struct FollowHooks {
    hooks: Vec<HWINEVENTHOOK>,
}

impl FollowHooks {
    pub fn install(process_id: u32, target: usize) -> Self {
        set_hook_target(target);
        HOOK_FLAGS.store(0, Ordering::SeqCst);
        let proc: WINEVENTPROC = Some(event_hook_proc);
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let mut hooks = Vec::new();
        let global = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                proc,
                0,
                0,
                flags,
            )
        };
        if !global.0.is_null() {
            hooks.push(global);
        }
        if process_id != 0 {
            let range = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_MINIMIZEEND,
                    None,
                    proc,
                    process_id,
                    0,
                    flags,
                )
            };
            if !range.0.is_null() {
                hooks.push(range);
            }
            let location = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_LOCATIONCHANGE,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    None,
                    proc,
                    process_id,
                    0,
                    flags,
                )
            };
            if !location.0.is_null() {
                hooks.push(location);
            }
        }
        Self { hooks }
    }
}

impl Drop for FollowHooks {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

pub fn run_message_loop(mut after_dispatch: impl FnMut()) {
    loop {
        let mut message = MSG::default();
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            break;
        }
        if message.message == WM_QUIT {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        after_dispatch();
    }
}

pub fn get_window_ex_style(handle: usize) -> u32 {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd(handle), GWL_EXSTYLE) as u32
    }
}
