use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::{NonNull, null, null_mut};
use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::core::{PCSTR, PCWSTR};

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_BUSY: c_int = 5;
const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
#[cfg(any(test, feature = "test-helpers"))]
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
#[cfg(any(test, feature = "test-helpers"))]
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const BUSY_TIMEOUT_MS: c_int = 50;
const RESULT_MASK: c_int = 0xff;

type Destructor = unsafe extern "C" fn(*mut c_void);
type OpenV2 = unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int;
type CloseV2 = unsafe extern "C" fn(*mut c_void) -> c_int;
type BusyTimeout = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type PrepareV2 = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    c_int,
    *mut *mut c_void,
    *mut *const c_char,
) -> c_int;
type BindText =
    unsafe extern "C" fn(*mut c_void, c_int, *const c_char, c_int, Option<Destructor>) -> c_int;
type Reset = unsafe extern "C" fn(*mut c_void) -> c_int;
type Step = unsafe extern "C" fn(*mut c_void) -> c_int;
type Finalize = unsafe extern "C" fn(*mut c_void) -> c_int;
type ColumnText = unsafe extern "C" fn(*mut c_void, c_int) -> *const u8;
type ColumnInt64 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
type LibVersion = unsafe extern "C" fn() -> *const c_char;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqliteError {
    LibraryUnavailable,
    MissingSymbol,
    PathEncoding,
    InteriorNul,
    Open(c_int),
    Prepare(c_int),
    Bind(c_int),
    Step(c_int),
}

impl SqliteError {
    pub fn is_busy(&self) -> bool {
        let code = match self {
            Self::Open(code) | Self::Prepare(code) | Self::Bind(code) | Self::Step(code) => *code,
            _ => return false,
        };
        code & RESULT_MASK == SQLITE_BUSY
    }

    pub fn category(&self) -> &'static str {
        if self.is_busy() {
            return "sqlite-busy";
        }
        match self {
            Self::LibraryUnavailable | Self::MissingSymbol => "sqlite-unavailable",
            Self::Open(_) => "sqlite-open-failed",
            Self::Prepare(_) => "sqlite-prepare-failed",
            Self::Bind(_) | Self::Step(_) => "sqlite-query-failed",
            Self::PathEncoding | Self::InteriorNul => "sqlite-usage",
        }
    }
}

#[derive(Debug)]
pub struct Api {
    open_v2: OpenV2,
    close_v2: CloseV2,
    busy_timeout: BusyTimeout,
    prepare_v2: PrepareV2,
    bind_text: BindText,
    reset: Reset,
    step: Step,
    finalize: Finalize,
    column_text: ColumnText,
    column_int64: ColumnInt64,
    lib_version: LibVersion,
}

impl Api {
    pub fn version(&self) -> String {
        let version = unsafe { CStr::from_ptr((self.lib_version)()) };
        version.to_string_lossy().into_owned()
    }
}

static API: OnceLock<Result<Api, SqliteError>> = OnceLock::new();

fn symbol<T>(module: HMODULE, name: &str) -> Result<T, SqliteError> {
    let name = CString::new(name).map_err(|_| SqliteError::InteriorNul)?;
    let proc = unsafe { GetProcAddress(module, PCSTR(name.as_ptr().cast())) };
    if proc.is_none() {
        return Err(SqliteError::MissingSymbol);
    }
    Ok(unsafe { std::mem::transmute_copy(&proc) })
}

fn system_library_path() -> Result<String, SqliteError> {
    let mut buffer = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(SqliteError::LibraryUnavailable);
    }
    let directory =
        String::from_utf16(&buffer[..len]).map_err(|_| SqliteError::LibraryUnavailable)?;
    Ok(format!("{directory}\\winsqlite3.dll"))
}

fn load() -> Result<Api, SqliteError> {
    let path = system_library_path()?;
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let module = unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) }
        .map_err(|_| SqliteError::LibraryUnavailable)?;
    Ok(Api {
        open_v2: symbol(module, "sqlite3_open_v2")?,
        close_v2: symbol(module, "sqlite3_close_v2")?,
        busy_timeout: symbol(module, "sqlite3_busy_timeout")?,
        prepare_v2: symbol(module, "sqlite3_prepare_v2")?,
        bind_text: symbol(module, "sqlite3_bind_text")?,
        reset: symbol(module, "sqlite3_reset")?,
        step: symbol(module, "sqlite3_step")?,
        finalize: symbol(module, "sqlite3_finalize")?,
        column_text: symbol(module, "sqlite3_column_text")?,
        column_int64: symbol(module, "sqlite3_column_int64")?,
        lib_version: symbol(module, "sqlite3_libversion")?,
    })
}

pub fn api() -> Result<&'static Api, SqliteError> {
    match API.get_or_init(load) {
        Ok(api) => Ok(api),
        Err(error) => Err(error.clone()),
    }
}

pub fn libversion() -> Result<String, SqliteError> {
    Ok(api()?.version())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    ReadOnly,
    #[cfg(any(test, feature = "test-helpers"))]
    ReadWriteCreate,
}

#[derive(Debug)]
pub struct Connection {
    handle: NonNull<c_void>,
    api: &'static Api,
}

impl Connection {
    pub fn open(path: &Path, mode: OpenMode) -> Result<Self, SqliteError> {
        let api = api()?;
        let text = path.to_str().ok_or(SqliteError::PathEncoding)?;
        let path = CString::new(text).map_err(|_| SqliteError::InteriorNul)?;
        let flags = match mode {
            OpenMode::ReadOnly => SQLITE_OPEN_READONLY,
            #[cfg(any(test, feature = "test-helpers"))]
            OpenMode::ReadWriteCreate => SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
        };
        let mut handle: *mut c_void = null_mut();
        let code = unsafe { (api.open_v2)(path.as_ptr(), &mut handle, flags, null()) };
        if code != SQLITE_OK {
            if !handle.is_null() {
                unsafe { (api.close_v2)(handle) };
            }
            return Err(SqliteError::Open(code));
        }
        unsafe { (api.busy_timeout)(handle, BUSY_TIMEOUT_MS) };
        Ok(Self {
            handle: NonNull::new(handle).ok_or(SqliteError::Open(code))?,
            api,
        })
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>, SqliteError> {
        let sql = CString::new(sql).map_err(|_| SqliteError::InteriorNul)?;
        let mut handle: *mut c_void = null_mut();
        let code = unsafe {
            (self.api.prepare_v2)(
                self.handle.as_ptr(),
                sql.as_ptr(),
                -1,
                &mut handle,
                null_mut(),
            )
        };
        if code != SQLITE_OK {
            if !handle.is_null() {
                unsafe { (self.api.finalize)(handle) };
            }
            return Err(SqliteError::Prepare(code));
        }
        Ok(Statement {
            handle: NonNull::new(handle).ok_or(SqliteError::Prepare(code))?,
            api: self.api,
            owner: PhantomData,
            bound: RefCell::new(Vec::new()),
        })
    }

    pub fn execute(&self, sql: &str) -> Result<(), SqliteError> {
        let statement = self.prepare(sql)?;
        loop {
            if !statement.step()? {
                return Ok(());
            }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe { (self.api.close_v2)(self.handle.as_ptr()) };
    }
}

#[derive(Debug)]
pub struct Statement<'a> {
    handle: NonNull<c_void>,
    api: &'static Api,
    owner: PhantomData<&'a Connection>,
    bound: RefCell<Vec<CString>>,
}

impl Statement<'_> {
    pub fn bind_text(&self, index: c_int, value: &str) -> Result<(), SqliteError> {
        let value = CString::new(value).map_err(|_| SqliteError::InteriorNul)?;
        let mut bound = self.bound.borrow_mut();
        bound.push(value);
        let pointer = bound.last().map_or(null(), |value| value.as_ptr());
        let code = unsafe { (self.api.bind_text)(self.handle.as_ptr(), index, pointer, -1, None) };
        if code == SQLITE_OK {
            Ok(())
        } else {
            bound.pop();
            Err(SqliteError::Bind(code))
        }
    }

    pub fn step(&self) -> Result<bool, SqliteError> {
        match unsafe { (self.api.step)(self.handle.as_ptr()) } {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            code => Err(SqliteError::Step(code)),
        }
    }

    pub fn reset(&self) {
        unsafe { (self.api.reset)(self.handle.as_ptr()) };
    }

    pub fn column_text(&self, column: c_int) -> Option<String> {
        let pointer = unsafe { (self.api.column_text)(self.handle.as_ptr(), column) };
        if pointer.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(pointer.cast()) };
        Some(String::from_utf8_lossy(text.to_bytes()).into_owned())
    }

    pub fn column_int64(&self, column: c_int) -> i64 {
        unsafe { (self.api.column_int64)(self.handle.as_ptr(), column) }
    }
}

impl Drop for Statement<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.finalize)(self.handle.as_ptr()) };
    }
}
