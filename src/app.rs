use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

use crate::host::windows::{
    collect_candidates, foreground_root, is_codex_process, is_minimized, monitor_work_area,
    owns_visible_popup, window_dpi, window_process, window_rect,
};
use crate::host::{PixelRect, WindowFacts, select_host};
use crate::locator::model::{AnchorRects, resolve_anchor};
use crate::locator::uia::{LocatorOutcome, LocatorResult, UiaLocator};
use crate::metrics::{MetricsSnapshot, short_id};
use crate::overlay::layout::{LayoutDecision, LayoutRequest, ResponsiveState, compute_layout};
use crate::overlay::render::{Colors, PixelSurface, measure_variants, render_capsule};
use crate::overlay::window::{
    FollowHooks, OverlayWindow, TrayWindow, WM_APP_HOST, WM_APP_LOCATE, WM_APP_UPDATE,
    post_message, run_message_loop, set_overlay_handler, set_tray_handler, take_hook_flags,
};
use crate::route::Layout;
use crate::session::SessionTracker;
use crate::settings::{self, Loaded, Settings};
use crate::theme::{self, ThemeKind};
use crate::tray::{TRAY_CALLBACK_MESSAGE, TrayCommand, TrayIcon, tray_tooltip};

const TRACK_INTERVAL_ACTIVE: Duration = Duration::from_millis(500);
const TRACK_INTERVAL_HIDDEN: Duration = Duration::from_millis(1500);
const TICK_MS: u32 = 250;
const HOST_REFRESH_MS: u32 = 2000;
const RESYNC_INTERVAL: Duration = Duration::from_secs(20);
const LOCATE_POLL_INTERVAL: Duration = Duration::from_millis(250);
const CANDIDATE_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const THREAD_JOIN_TIMEOUT: Duration = Duration::from_secs(2);
const THEME_REFRESH_TICKS: u32 = 40;
const MUTEX_NAME: &str = "Local\\CodexStatusbarRs.SingleInstance";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinRequest {
    PinCurrent,
    Unpin,
}

pub struct Control {
    pub pin_request: Option<PinRequest>,
    pub pinned: Option<String>,
}

pub struct Shared {
    latest: Mutex<Option<MetricsSnapshot>>,
    version: AtomicU64,
    foreground: AtomicBool,
    stop: AtomicBool,
    control: Mutex<Control>,
    notify_handle: AtomicIsize,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            latest: Mutex::new(None),
            version: AtomicU64::new(0),
            foreground: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            control: Mutex::new(Control {
                pin_request: None,
                pinned: None,
            }),
            notify_handle: AtomicIsize::new(0),
        }
    }

    pub fn set_notify_handle(&self, handle: usize) {
        self.notify_handle.store(handle as isize, Ordering::SeqCst);
    }

    pub fn publish(&self, snapshot: MetricsSnapshot) {
        if let Ok(mut slot) = self.latest.lock() {
            *slot = Some(snapshot);
            self.version.fetch_add(1, Ordering::SeqCst);
        }
        let handle = self.notify_handle.load(Ordering::SeqCst);
        if handle != 0 {
            post_message(handle as usize, WM_APP_UPDATE, WPARAM(0), LPARAM(0));
        }
    }

    pub fn take_latest(&self, seen: &mut u64) -> Option<MetricsSnapshot> {
        let version = self.version.load(Ordering::SeqCst);
        if version == *seen {
            return None;
        }
        let snapshot = self.latest.lock().ok()?.clone();
        *seen = version;
        snapshot
    }

    pub fn set_foreground(&self, foreground: bool) {
        self.foreground.store(foreground, Ordering::SeqCst);
    }

    pub fn foreground(&self) -> bool {
        self.foreground.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn request_pin(&self) {
        if let Ok(mut control) = self.control.lock() {
            control.pin_request = Some(PinRequest::PinCurrent);
        }
    }

    pub fn request_unpin(&self) {
        if let Ok(mut control) = self.control.lock() {
            control.pin_request = Some(PinRequest::Unpin);
        }
    }

    pub fn pinned(&self) -> Option<String> {
        self.control
            .lock()
            .ok()
            .and_then(|control| control.pinned.clone())
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Job {
    pub host_handle: usize,
    pub visible_host: PixelRect,
    pub full_walk: bool,
    pub generation: u64,
}

pub struct LocatorChannel {
    job: Mutex<Option<Job>>,
    result: Mutex<Option<(u64, LocatorResult)>>,
    signal: Condvar,
    stop: AtomicBool,
}

impl LocatorChannel {
    pub fn new() -> Self {
        Self {
            job: Mutex::new(None),
            result: Mutex::new(None),
            signal: Condvar::new(),
            stop: AtomicBool::new(false),
        }
    }

    pub fn submit(&self, job: Job) {
        if let Ok(mut slot) = self.job.lock() {
            *slot = Some(job);
            self.signal.notify_all();
        }
    }

    pub fn take_result(&self) -> Option<(u64, LocatorResult)> {
        self.result.lock().ok()?.take()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.signal.notify_all();
    }

    fn next_job(&self) -> Option<Job> {
        let mut slot = self.job.lock().ok()?;
        while slot.is_none() && !self.stop.load(Ordering::SeqCst) {
            let (guard, _) = self
                .signal
                .wait_timeout(slot, Duration::from_millis(500))
                .ok()?;
            slot = guard;
        }
        slot.take()
    }
}

impl Default for LocatorChannel {
    fn default() -> Self {
        Self::new()
    }
}

pub fn spawn_tracker(
    shared: Arc<Shared>,
    layout: Layout,
    forced: Option<String>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut tracker =
            SessionTracker::new(layout, forced, crate::route::PollIntervals::default());
        while !shared.stopped() {
            let mut pin = None;
            if let Ok(mut control) = shared.control.lock() {
                pin = control.pin_request.take();
            }
            let foreground = shared.foreground();
            tracker.set_foreground(foreground);
            let changed = tracker.tick();
            if let Some(request) = pin {
                let ok = match request {
                    PinRequest::PinCurrent => tracker.pin_current(),
                    PinRequest::Unpin => {
                        tracker.set_pinned_thread(None);
                        true
                    }
                };
                if ok && let Ok(mut control) = shared.control.lock() {
                    control.pinned = tracker.pinned_thread().map(str::to_owned);
                }
            }
            if let Some(snapshot) = changed {
                shared.publish(snapshot);
            }
            let interval = if foreground {
                TRACK_INTERVAL_ACTIVE
            } else {
                TRACK_INTERVAL_HIDDEN
            };
            sleep_interruptible(&shared, interval);
        }
    })
}

fn sleep_interruptible(shared: &Shared, duration: Duration) {
    let step = Duration::from_millis(50);
    let deadline = Instant::now() + duration;
    while !shared.stopped() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        std::thread::sleep(step.min(remaining));
    }
}

pub fn spawn_locator(
    channel: Arc<LocatorChannel>,
    overlay_handle: usize,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut locator = UiaLocator::new().ok();
        while let Some(job) = channel.next_job() {
            if channel.stop.load(Ordering::SeqCst) {
                break;
            }
            let result = match locator.as_mut() {
                Some(locator) if job.full_walk || !locator.has_reference() => {
                    locator.locate(job.host_handle, job.visible_host)
                }
                Some(locator) => {
                    let result = locator.revalidate(job.visible_host);
                    if result.outcome == LocatorOutcome::Lost {
                        locator.locate(job.host_handle, job.visible_host)
                    } else {
                        result
                    }
                }
                None => LocatorResult {
                    rects: AnchorRects::default(),
                    outcome: LocatorOutcome::Failed("uia-init"),
                    moved: false,
                },
            };
            if let Ok(mut slot) = channel.result.lock() {
                *slot = Some((job.generation, result));
            }
            post_message(overlay_handle, WM_APP_LOCATE, WPARAM(0), LPARAM(0));
        }
    })
}

struct SingleInstance {
    handle: windows::Win32::Foundation::HANDLE,
}

impl SingleInstance {
    fn acquire() -> Option<Self> {
        let name: Vec<u16> = MUTEX_NAME.encode_utf16().chain(Some(0)).collect();
        let handle = unsafe {
            windows::Win32::System::Threading::CreateMutexW(
                None,
                true,
                windows::core::PCWSTR(name.as_ptr()),
            )
        }
        .ok()?;
        let already = unsafe { windows::Win32::Foundation::GetLastError() }
            == windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
        if already {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            return None;
        }
        Some(Self { handle })
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(self.handle);
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

fn wait_for_threads(tracker: std::thread::JoinHandle<()>, locator: std::thread::JoinHandle<()>) {
    let deadline = Instant::now() + THREAD_JOIN_TIMEOUT;
    while !(tracker.is_finished() && locator.is_finished()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if tracker.is_finished() {
        let _ = tracker.join();
    }
    if locator.is_finished() {
        let _ = locator.join();
    }
}

pub struct AppOptions {
    pub thread: Option<String>,
    pub codex_home: Option<std::path::PathBuf>,
    pub offset_y: i32,
}

struct Palette {
    colors: Colors,
}

impl Palette {
    fn for_kind(kind: ThemeKind) -> Self {
        let colors = match kind {
            ThemeKind::Dark => Colors::from_rgb(223, 223, 223),
            ThemeKind::Light => Colors::from_rgb(26, 28, 31),
        };
        Self { colors }
    }
}

struct HostState {
    handle: usize,
    process_id: u32,
    bounds: PixelRect,
    dpi: u32,
    working_area: PixelRect,
}

struct LocateState {
    generation: u64,
    rects: Option<AnchorRects>,
    last_walk: Option<Instant>,
    last_submit: Option<Instant>,
    in_flight: bool,
    pending_walks: u32,
}

struct App {
    overlay: OverlayWindow,
    tray_window: TrayWindow,
    tray: TrayIcon,
    settings: Settings,
    settings_path: Option<std::path::PathBuf>,
    settings_writable: bool,
    settings_dirty: bool,
    shared: Arc<Shared>,
    channel: Arc<LocatorChannel>,
    host: Option<HostState>,
    hooks: Option<(u32, FollowHooks)>,
    locate: LocateState,
    responsive: ResponsiveState,
    surface: PixelSurface,
    rendered: Option<Rendered>,
    visible: bool,
    user_hidden: bool,
    palette: Palette,
    codex_root: std::path::PathBuf,
    theme_ticks: u32,
    last_snapshot: Option<MetricsSnapshot>,
    snapshot_version: u64,
    offset_y: i32,
    forced_thread: bool,
    foreground_handle: usize,
    foreground_pid: u32,
    identity_cache: (u32, bool),
    candidates: Vec<WindowFacts>,
    last_candidates: Option<Instant>,
    measure_key: Option<(String, u32)>,
    widths: [i32; 4],
    dimensions: Option<(i32, i32, u32)>,
    pending_menu: bool,
}

struct Rendered {
    variant: usize,
    text: String,
    rect: PixelRect,
    dpi: u32,
}

impl App {
    fn run(options: AppOptions) -> i32 {
        let Some(_instance) = SingleInstance::acquire() else {
            return 0;
        };
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        let layout = Layout::resolve(options.codex_home.as_deref());
        let codex_root = layout.root.clone();
        let settings_path = settings::default_path();
        let Loaded { settings, writable } = settings_path.as_deref().map_or_else(
            || Loaded {
                settings: Settings::default(),
                writable: false,
            },
            settings::load,
        );
        let settings = if writable {
            settings
        } else {
            Settings::default()
        };
        let theme_kind = theme::current(&codex_root);
        let Some(overlay) = OverlayWindow::create() else {
            return 1;
        };
        let Some(tray_window) = TrayWindow::create() else {
            drop(overlay);
            return 1;
        };
        let Some(tray) = TrayIcon::add(tray_window.handle(), &tray_tooltip(None)) else {
            drop(overlay);
            drop(tray_window);
            return 1;
        };
        let shared = Arc::new(Shared::new());
        shared.set_notify_handle(overlay.handle());
        let channel = Arc::new(LocatorChannel::new());
        let tracker = spawn_tracker(shared.clone(), layout, options.thread.clone());
        let locator = spawn_locator(channel.clone(), overlay.handle());
        let app = Box::new(Self {
            overlay,
            tray_window,
            tray,
            settings: settings.clone(),
            settings_path,
            settings_writable: writable,
            settings_dirty: false,
            shared,
            channel,
            host: None,
            hooks: None,
            locate: LocateState {
                generation: 0,
                rects: None,
                last_walk: None,
                last_submit: None,
                in_flight: false,
                pending_walks: 0,
            },
            responsive: ResponsiveState::default(),
            surface: PixelSurface::new(1, 1),
            rendered: None,
            visible: false,
            user_hidden: false,
            palette: Palette::for_kind(theme_kind),
            codex_root,
            theme_ticks: 0,
            last_snapshot: None,
            snapshot_version: 0,
            offset_y: options.offset_y,
            forced_thread: options.thread.is_some(),
            foreground_handle: 0,
            foreground_pid: 0,
            identity_cache: (0, false),
            candidates: Vec::new(),
            last_candidates: None,
            measure_key: None,
            widths: [0; 4],
            dimensions: None,
            pending_menu: false,
        });
        let app_ptr = Box::into_raw(app);
        let overlay_handle = unsafe { (*app_ptr).overlay.handle() };
        let tray_handle = unsafe { (*app_ptr).tray_window.handle() };
        unsafe {
            install_handlers(app_ptr, overlay_handle, tray_handle);
            (*app_ptr).start_timers();
            let hooks = FollowHooks::install(0, overlay_handle);
            (*app_ptr).hooks = Some((0, hooks));
        }
        let mut app_ptr_copy = app_ptr as usize;
        run_message_loop(move || {
            let app = unsafe { &mut *(app_ptr_copy as *mut App) };
            app.after_dispatch();
        });
        let _ = &mut app_ptr_copy;
        unsafe {
            crate::overlay::window::set_overlay_handler(None);
            crate::overlay::window::set_tray_handler(None);
            let mut app = Box::from_raw(app_ptr);
            app.shutdown();
        }
        wait_for_threads(tracker, locator);
        0
    }

    fn start_timers(&self) {
        let handle = HWND(self.overlay.handle() as *mut std::ffi::c_void);
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(handle), 1, TICK_MS, None);
            windows::Win32::UI::WindowsAndMessaging::SetTimer(
                Some(handle),
                2,
                HOST_REFRESH_MS,
                None,
            );
        }
    }

    fn shutdown(&mut self) {
        self.shared.set_notify_handle(0);
        self.shared.stop();
        self.channel.stop();
        self.hooks = None;
        crate::overlay::window::set_hook_target(0);
        self.tray.remove();
        let overlay = HWND(self.overlay.handle() as *mut std::ffi::c_void);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(overlay), 1);
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(overlay), 2);
        }
        self.overlay.hide();
        if self.settings_dirty
            && self.settings_writable
            && let Some(path) = &self.settings_path
        {
            let _ = settings::save_atomic(path, &self.settings);
        }
        self.visible = false;
    }

    fn handle_overlay_message(&mut self, message: u32, wparam: usize) -> Option<isize> {
        match message {
            WM_APP_UPDATE | WM_APP_LOCATE | WM_APP_HOST => {
                self.tick();
                Some(0)
            }
            windows::Win32::UI::WindowsAndMessaging::WM_TIMER => {
                if wparam == 1 || wparam == 2 {
                    self.tick();
                }
                Some(0)
            }
            _ => None,
        }
    }

    fn handle_tray_message(&mut self, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
        if message == TRAY_CALLBACK_MESSAGE {
            let event = (lparam as u32) & 0xFFFF;
            if self.is_menu_click(event) {
                self.pending_menu = true;
            }
            return Some(0);
        }
        if message == self.tray.taskbar_created_message() {
            self.tray.re_add();
            return Some(0);
        }
        if message == windows::Win32::UI::WindowsAndMessaging::WM_COMMAND
            && let Some(command) = TrayCommand::from_id(wparam)
        {
            self.execute(command);
            return Some(0);
        }
        None
    }

    fn is_menu_click(&self, event: u32) -> bool {
        event == windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP
            || event == windows::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU
            || event == windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP
    }

    fn after_dispatch(&mut self) {
        if !self.pending_menu {
            return;
        }
        self.pending_menu = false;
        let pinned = self.shared.pinned().is_some();
        let pin_enabled = !self.forced_thread
            && self
                .last_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread_id.is_some());
        if let Some(command) = crate::tray::show_menu(self.tray.handle(), pinned, pin_enabled) {
            self.execute(command);
        }
    }

    fn execute(&mut self, command: TrayCommand) {
        match command {
            TrayCommand::ToggleVisibility => {
                self.user_hidden = !self.user_hidden;
                if self.user_hidden {
                    self.hide_strip();
                } else {
                    self.tick();
                }
            }
            TrayCommand::PinCurrent => self.shared.request_pin(),
            TrayCommand::Unpin => self.shared.request_unpin(),
            TrayCommand::ResetPosition => {
                self.settings = Settings::default();
                self.responsive.reset();
                self.locate.rects = None;
                self.locate.last_walk = None;
                self.locate.generation = self.locate.generation.wrapping_add(1);
                self.rendered = None;
                self.offset_y = 0;
                self.settings_dirty = true;
                if self.settings_writable
                    && let Some(path) = &self.settings_path
                    && settings::save_atomic(path, &self.settings).is_ok()
                {
                    self.settings_dirty = false;
                }
                self.tick();
            }
            TrayCommand::Quit => unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            },
        }
    }

    fn hide_strip(&mut self) {
        if self.visible {
            self.overlay.hide();
            self.visible = false;
            self.rendered = None;
        }
    }

    fn tick(&mut self) {
        let _ = take_hook_flags();
        let foreground = foreground_root().unwrap_or(0);
        if foreground == self.tray_window.handle() {
            return;
        }
        let pid = if foreground != 0 {
            window_process(foreground).unwrap_or(0)
        } else {
            0
        };
        let foreground_changed = foreground != self.foreground_handle || pid != self.foreground_pid;
        self.foreground_handle = foreground;
        self.foreground_pid = pid;
        if foreground_changed {
            self.locate.rects = None;
            self.locate.last_walk = None;
            self.locate.generation = self.locate.generation.wrapping_add(1);
            self.responsive.reset();
            self.dimensions = None;
        }
        let is_codex = self.codex_identity(pid);
        if foreground == 0 || pid == 0 || !is_codex {
            self.drop_host();
            self.shared.set_foreground(false);
            self.hide_strip();
            return;
        }
        let now = Instant::now();
        let refresh_candidates = self.host.is_none()
            || foreground_changed
            || self
                .last_candidates
                .is_none_or(|last| now.duration_since(last) >= CANDIDATE_REFRESH_INTERVAL);
        if refresh_candidates {
            self.last_candidates = Some(now);
            self.candidates = collect_candidates();
        }
        let Some(selected) = select_host(&self.candidates, foreground) else {
            self.drop_host();
            self.shared.set_foreground(false);
            self.hide_strip();
            return;
        };
        self.update_host(selected);
        let Some(host) = self.host.as_ref() else {
            return;
        };
        let handle = host.handle;
        let process_id = host.process_id;
        let bounds = host.bounds;
        let dpi = host.dpi;
        let working_area = host.working_area;
        self.shared.set_foreground(true);
        self.install_hooks(process_id);
        if self.user_hidden {
            self.hide_strip();
            return;
        }
        if is_minimized(handle) || !bounds.is_usable() {
            self.hide_strip();
            return;
        }
        let visible_host = bounds.intersect(working_area);
        if !visible_host.is_usable() {
            self.hide_strip();
            return;
        }
        self.refresh_snapshot();
        self.poll_locator(handle, bounds, dpi, visible_host);
        let snapshot = match self.last_snapshot.clone() {
            Some(snapshot) => snapshot,
            None => MetricsSnapshot::waiting("none"),
        };
        let rects = self.locate.rects.unwrap_or(AnchorRects {
            visible_host,
            ..Default::default()
        });
        let Some(geometry) = resolve_anchor(rects, self.settings.context_gap_dip, dpi) else {
            self.hide_strip();
            return;
        };
        let variants = capsule_variants(&snapshot);
        let widths = self.measure(&variants, dpi);
        let request = LayoutRequest {
            widths_px: &widths,
            geometry: &geometry,
            working_area,
            dpi,
            offset_y_px: self.offset_y,
        };
        let decision = compute_layout(&request, &mut self.responsive);
        match decision {
            LayoutDecision::Hide(_) => self.hide_strip(),
            LayoutDecision::Show { variant, rect } => {
                if owns_visible_popup(&self.candidates, process_id, handle, rect) {
                    self.hide_strip();
                } else {
                    self.present(variant, rect, dpi, &variants);
                }
            }
        }
        self.theme_ticks += 1;
        if self.theme_ticks >= THEME_REFRESH_TICKS {
            self.theme_ticks = 0;
            let kind = theme::current(&self.codex_root);
            let palette = Palette::for_kind(kind);
            if palette.colors != self.palette.colors {
                self.palette = palette;
                self.rendered = None;
                self.tick();
            }
        }
    }

    fn codex_identity(&mut self, pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        if self.identity_cache.0 == pid {
            return self.identity_cache.1;
        }
        let result = is_codex_process(pid);
        self.identity_cache = (pid, result);
        result
    }

    fn measure(&mut self, variants: &[String; 4], dpi: u32) -> [i32; 4] {
        let key = (variants.join("\u{1f}"), dpi);
        if self.measure_key.as_ref() != Some(&key) {
            self.widths = measure_variants(variants, dpi);
            self.measure_key = Some(key);
        }
        self.widths
    }

    fn poll_locator(
        &mut self,
        handle: usize,
        bounds: PixelRect,
        dpi: u32,
        visible_host: PixelRect,
    ) {
        let now = Instant::now();
        let dimensions_changed = self.dimensions != Some((bounds.width(), bounds.height(), dpi));
        if dimensions_changed {
            self.dimensions = Some((bounds.width(), bounds.height(), dpi));
            self.locate.rects = None;
            self.locate.last_walk = None;
            self.locate.generation = self.locate.generation.wrapping_add(1);
            self.responsive.reset();
        }
        if let Some((generation, result)) = self.channel.take_result() {
            self.locate.in_flight = false;
            if generation == self.locate.generation {
                match result.outcome {
                    LocatorOutcome::Located => {
                        if result.moved {
                            self.locate.pending_walks = self.locate.pending_walks.max(2);
                        }
                        self.locate.rects = Some(result.rects);
                    }
                    LocatorOutcome::Lost => {
                        self.locate.pending_walks = 1;
                    }
                    LocatorOutcome::Failed(_) => {
                        self.locate.pending_walks = 1;
                    }
                }
            }
        }
        if self.locate.in_flight {
            return;
        }
        if self
            .locate
            .last_submit
            .is_some_and(|last| now.duration_since(last) < LOCATE_POLL_INTERVAL)
        {
            return;
        }
        let resync_due = self
            .locate
            .last_walk
            .is_none_or(|last| now.duration_since(last) >= RESYNC_INTERVAL);
        let full_walk = self.locate.pending_walks > 0
            || resync_due
            || self.locate.last_walk.is_none()
            || self.locate.rects.is_none();
        if full_walk {
            if self.locate.pending_walks > 0 {
                self.locate.pending_walks -= 1;
            }
            self.locate.last_walk = Some(now);
        }
        self.locate.last_submit = Some(now);
        self.locate.generation = self.locate.generation.wrapping_add(1);
        self.locate.in_flight = true;
        self.channel.submit(Job {
            host_handle: handle,
            visible_host,
            full_walk,
            generation: self.locate.generation,
        });
    }

    fn present(&mut self, variant: usize, rect: PixelRect, dpi: u32, variants: &[String; 4]) {
        let text = variants[variant].clone();
        let content_changed = self.rendered.as_ref().is_none_or(|rendered| {
            rendered.variant != variant || rendered.dpi != dpi || rendered.text != text
        });
        let size_changed = self.rendered.as_ref().is_none_or(|rendered| {
            rendered.rect.width() != rect.width() || rendered.rect.height() != rect.height()
        });
        if content_changed || size_changed {
            self.surface = PixelSurface::new(rect.width(), rect.height());
            render_capsule(&mut self.surface, &text, self.palette.colors, dpi);
            let applied = self.overlay.apply(rect, &self.surface, true);
            if !applied {
                self.rendered = None;
                return;
            }
            if !self.visible {
                self.overlay.show_without_activation();
            }
            self.visible = true;
            self.rendered = Some(Rendered {
                variant,
                text,
                rect,
                dpi,
            });
            return;
        }
        let rect_changed = self
            .rendered
            .as_ref()
            .is_some_and(|rendered| rendered.rect != rect);
        if rect_changed {
            self.overlay.move_only(rect.left, rect.top);
            if let Some(rendered) = self.rendered.as_mut() {
                rendered.rect = rect;
            }
        }
    }

    fn refresh_snapshot(&mut self) {
        if let Some(snapshot) = self.shared.take_latest(&mut self.snapshot_version) {
            let short = short_id(snapshot.thread_id.as_deref(), 8);
            let tooltip = tray_tooltip(if snapshot.thread_id.is_some() {
                Some(&short)
            } else {
                None
            });
            self.tray.set_tooltip(&tooltip);
            self.last_snapshot = Some(snapshot);
        }
    }

    fn update_host(&mut self, selected: WindowFacts) {
        let dpi = window_dpi(selected.handle);
        let working_area = monitor_work_area(selected.handle);
        let bounds = window_rect(selected.handle).unwrap_or(selected.bounds);
        let changed = self.host.as_ref().is_none_or(|host| {
            host.handle != selected.handle
                || host.bounds != bounds
                || host.dpi != dpi
                || host.working_area != working_area
        });
        if changed {
            self.host = Some(HostState {
                handle: selected.handle,
                process_id: selected.process_id,
                bounds,
                dpi,
                working_area,
            });
        }
    }

    fn drop_host(&mut self) {
        if self.host.take().is_some() {
            self.hooks = None;
            self.locate.rects = None;
            self.locate.last_walk = None;
            self.locate.generation = self.locate.generation.wrapping_add(1);
            self.dimensions = None;
            self.responsive.reset();
            self.candidates.clear();
        }
    }

    fn install_hooks(&mut self, process_id: u32) {
        let need = self
            .hooks
            .as_ref()
            .is_none_or(|(pid, _)| *pid != process_id);
        if need {
            let hooks = FollowHooks::install(process_id, self.overlay.handle());
            self.hooks = Some((process_id, hooks));
        }
    }
}

fn capsule_variants(snapshot: &MetricsSnapshot) -> [String; 4] {
    let variants = snapshot.capsule_variants();
    match snapshot.status_text() {
        Some(status) => [
            status,
            variants[1].clone(),
            variants[2].clone(),
            variants[3].clone(),
        ],
        None => variants,
    }
}

fn install_handlers(app: *mut App, _overlay_handle: usize, _tray_handle: usize) {
    let overlay_ptr = app as usize;
    set_overlay_handler(Some(Box::new(move |message, wparam, _lparam| {
        let app = unsafe { &mut *(overlay_ptr as *mut App) };
        app.handle_overlay_message(message, wparam.0).map(LRESULT)
    })));
    let tray_ptr = app as usize;
    set_tray_handler(Some(Box::new(move |message, wparam, lparam| {
        let app = unsafe { &mut *(tray_ptr as *mut App) };
        app.handle_tray_message(message, wparam.0, lparam.0)
            .map(LRESULT)
    })));
}

pub fn run(options: AppOptions) -> i32 {
    App::run(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_slot_publishes_and_takes_once() {
        let shared = Shared::new();
        let mut seen = 0;
        assert!(shared.take_latest(&mut seen).is_none());
        shared.publish(MetricsSnapshot::waiting("none"));
        assert!(shared.take_latest(&mut seen).is_some());
        assert!(shared.take_latest(&mut seen).is_none());
        shared.publish(MetricsSnapshot::waiting("desktop-route"));
        assert_eq!(
            shared
                .take_latest(&mut seen)
                .map(|snapshot| snapshot.source),
            Some("desktop-route")
        );
    }

    #[test]
    fn pin_requests_are_recorded_and_cleared() {
        let shared = Shared::new();
        assert!(shared.pinned().is_none());
        shared.request_pin();
        assert_eq!(
            shared.control.lock().unwrap().pin_request,
            Some(PinRequest::PinCurrent)
        );
        shared.request_unpin();
        assert_eq!(
            shared.control.lock().unwrap().pin_request,
            Some(PinRequest::Unpin)
        );
    }

    #[test]
    fn locator_channel_delivers_jobs_in_order() {
        let channel = LocatorChannel::new();
        channel.submit(Job {
            host_handle: 1,
            visible_host: PixelRect::new(0, 0, 10, 10),
            full_walk: true,
            generation: 7,
        });
        let job = channel.next_job().unwrap();
        assert_eq!(job.generation, 7);
        assert!(job.full_walk);
        channel.stop();
    }

    #[test]
    fn waiting_snapshot_shows_status_text_first() {
        let snapshot = MetricsSnapshot::waiting("none");
        let variants = capsule_variants(&snapshot);
        assert_eq!(variants[0], "正在寻找当前 Codex 会话…");
        let mut ready = snapshot.clone();
        ready.waiting = false;
        ready.source = "desktop-route";
        ready.thread_id = Some("aaaaaaaa-1111-7111-8111-111111111111".to_owned());
        ready.total_tokens = 1_000;
        ready.input_tokens = 1_000;
        ready.cached_input_tokens = 500;
        ready.output_tokens = 0;
        assert!(capsule_variants(&ready)[0].starts_with("⚡"));
    }
}
