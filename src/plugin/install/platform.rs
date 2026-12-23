//! Platform boundary for the plugin installer worker.
//!
//! Everything here that touches Windows (process snapshot, registry, version info,
//! WM_CLOSE / relaunch, UAC helper launch) sits behind the [`Platform`] trait and the
//! [`FileSystem`] trait so the installer state machine, discovery and apply/rollback
//! transactions can be unit-tested against temp directories and mocks without touching
//! the real OBS install, ProgramData or UAC.

use std::ffi::{c_void, OsStr};
use std::io;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_CANCELLED, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, HWND,
    LPARAM,
};
use windows::Win32::Storage::FileSystem::{
    GetFileAttributesW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    FILE_ATTRIBUTE_REPARSE_POINT, INVALID_FILE_ATTRIBUTES, VS_FIXEDFILEINFO,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW,
    WaitForSingleObject, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret_len: *mut u32,
    ) -> i32;
}

// ---------------------------------------------------------------------------
// Filesystem abstraction
// ---------------------------------------------------------------------------

/// Filesystem operations used by discovery, payload validation, apply/rollback and the helper.
/// `RealFs` is the production implementation; tests wrap it to inject failures or fake reparse
/// points.
pub(crate) trait FileSystem: Send + Sync {
    fn exists(&self, path: &Path) -> bool;
    fn is_file(&self, path: &Path) -> bool;
    fn is_dir(&self, path: &Path) -> bool;
    fn is_reparse(&self, path: &Path) -> bool;
    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn copy_file(&self, src: &Path, dst: &Path) -> io::Result<()>;
    fn rename(&self, src: &Path, dst: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
    fn file_len(&self, path: &Path) -> io::Result<u64>;
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RealFs;

pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

pub(crate) fn is_reparse_attr(path: &Path) -> bool {
    let wide = wide_os(path.as_os_str());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

impl FileSystem for RealFs {
    fn exists(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }

    fn is_file(&self, path: &Path) -> bool {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => meta.file_type().is_file() && !is_reparse_attr(path),
            Err(_) => false,
        }
    }

    fn is_dir(&self, path: &Path) -> bool {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => meta.file_type().is_dir() && !is_reparse_attr(path),
            Err(_) => false,
        }
    }

    fn is_reparse(&self, path: &Path) -> bool {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return true;
            }
        }
        is_reparse_attr(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            entries.push(entry?.path());
        }
        entries.sort();
        Ok(entries)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn copy_file(&self, src: &Path, dst: &Path) -> io::Result<()> {
        let mut input = std::fs::File::open(src)?;
        let mut output = std::fs::File::create(dst)?;
        io::copy(&mut input, &mut output)?;
        output.flush()?;
        output.sync_all()?;
        Ok(())
    }

    fn rename(&self, src: &Path, dst: &Path) -> io::Result<()> {
        std::fs::rename(src, dst)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                if meta.file_type().is_dir() {
                    std::fs::remove_dir(path)
                } else {
                    std::fs::remove_file(path)
                }
            }
            Ok(_) => std::fs::remove_dir_all(path),
            Err(err) => Err(err),
        }
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path).map(strip_verbatim_prefix)
    }

    fn file_len(&self, path: &Path) -> io::Result<u64> {
        Ok(std::fs::metadata(path)?.len())
    }
}

// ---------------------------------------------------------------------------
// Small wide-string helpers
// ---------------------------------------------------------------------------

pub(crate) fn wide_os(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_nul(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

// ---------------------------------------------------------------------------
// Version info
// ---------------------------------------------------------------------------

/// Reads the fixed file version of an exe (`major.minor.patch[.build]`) via the Windows
/// version APIs. Returns `None` when the file has no version resource or cannot be read.
pub(crate) fn read_exe_version(exe: &Path) -> Option<String> {
    let wide = wide_os(exe.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            None,
            size,
            data.as_mut_ptr() as *mut c_void,
        )
        .ok()?;
        let mut block: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let sub = wide_str("\\");
        if !VerQueryValueW(
            data.as_ptr() as *const c_void,
            PCWSTR(sub.as_ptr()),
            &mut block,
            &mut len,
        )
        .as_bool()
            || block.is_null()
            || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let info = *(block as *const VS_FIXEDFILEINFO);
        let ms = info.dwFileVersionMS;
        let ls = info.dwFileVersionLS;
        let major = (ms >> 16) & 0xFFFF;
        let minor = ms & 0xFFFF;
        let patch = (ls >> 16) & 0xFFFF;
        let build = ls & 0xFFFF;
        Some(if build != 0 {
            format!("{major}.{minor}.{patch}.{build}")
        } else {
            format!("{major}.{minor}.{patch}")
        })
    }
}

// ---------------------------------------------------------------------------
// Process discovery
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RunningObs {
    pub pid: u32,
    /// Full image path when readable; `None` when the process cannot be opened/queried
    /// (for example an elevated OBS process). The PID is still tracked so running guards and
    /// exit waits stay correct.
    pub exe_path: Option<PathBuf>,
    pub command_line: Option<String>,
}

/// True when `pid` is present in a running-process snapshot (independent of whether its image
/// path was readable). Pure helper used by the wait fallback and unit tests.
pub(crate) fn process_pid_present(processes: &[RunningObs], pid: u32) -> bool {
    processes.iter().any(|p| p.pid == pid)
}

fn query_command_line(handle: HANDLE) -> Option<String> {
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    unsafe {
        let mut len: u32 = 0;
        let _ = NtQueryInformationProcess(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut len,
        );
        if len == 0 || len > 256 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let status = NtQueryInformationProcess(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr() as *mut c_void,
            len,
            &mut len,
        );
        if status < 0 || buf.len() < 16 {
            return None;
        }
        // UNICODE_STRING on x64: Length u16, MaximumLength u16, pad u32, Buffer *mut u16.
        let us_len = u16::from_ne_bytes([buf[0], buf[1]]) as usize;
        let ptr = usize::from_ne_bytes(buf[8..16].try_into().ok()?);
        if ptr == 0 || us_len == 0 || us_len > 32 * 1024 || !us_len.is_multiple_of(2) {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr as *const u16, us_len / 2);
        Some(String::from_utf16_lossy(slice))
    }
}

fn process_details(pid: u32) -> (Option<PathBuf>, Option<String>) {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (None, None);
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let image = QueryFullProcessImageNameW(
            handle,
            windows::Win32::System::Threading::PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()
        .map(|_| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
        let cmd = query_command_line(handle);
        let _ = CloseHandle(handle);
        (image, cmd)
    }
}

/// Snapshot of every running `obs64.exe` process. PIDs are always kept even when the image path
/// or command line cannot be read (elevated/other-token processes); only readable paths feed
/// discovered install entries. Read-only: never opens the process for write or terminates it.
pub(crate) fn running_obs_processes() -> Vec<RunningObs> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name = from_wide_nul(&entry.szExeFile);
                if name.eq_ignore_ascii_case("obs64.exe") {
                    let pid = entry.th32ProcessID;
                    let (exe_path, command_line) = process_details(pid);
                    out.push(RunningObs {
                        pid,
                        exe_path,
                        command_line,
                    });
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    // Readable entries first (sorted by path/pid), then unreadable PIDs sorted by pid.
    out.sort_by(|a, b| {
        (
            a.exe_path.is_none(),
            a.exe_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default(),
            a.pid,
        )
            .cmp(&(
                b.exe_path.is_none(),
                b.exe_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default(),
                b.pid,
            ))
    });
    out
}

// ---------------------------------------------------------------------------
// Uninstall registry discovery
// ---------------------------------------------------------------------------

fn strip_quotes(text: &str) -> &str {
    let trimmed = text.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed)
        .trim()
}

/// Derives candidate paths (files or folders) from one uninstall registry entry. Only entries
/// that look like OBS Studio are considered. Pure so it can be unit-tested.
pub(crate) fn registry_candidates_from_values(
    display_name: &str,
    publisher: &str,
    install_location: &str,
    display_icon: &str,
    uninstall_string: &str,
) -> Vec<PathBuf> {
    let name_matches = display_name.to_ascii_lowercase().contains("obs studio");
    let publisher_matches = publisher.trim().eq_ignore_ascii_case("obs project");
    if !name_matches && !publisher_matches {
        return Vec::new();
    }
    let mut out = Vec::new();

    let location = strip_quotes(install_location);
    if !location.is_empty() {
        out.push(PathBuf::from(location));
    }

    let icon = strip_quotes(display_icon);
    if !icon.is_empty() {
        // DisplayIcon is often `C:\...\obs64.exe,0`.
        let icon_path = match icon.rsplit_once(',') {
            Some((head, tail))
                if !head.is_empty()
                    && tail.trim().chars().all(|c| c.is_ascii_digit() || c == '-') =>
            {
                strip_quotes(head)
            }
            _ => icon,
        };
        if !icon_path.is_empty() {
            out.push(PathBuf::from(icon_path));
        }
    }

    let uninstall = uninstall_string.trim();
    if !uninstall.is_empty() {
        if let Some(rest) = uninstall.strip_prefix('"') {
            if let Some((head, _)) = rest.split_once('"') {
                if !head.is_empty() {
                    out.push(PathBuf::from(head));
                }
            }
        } else if let Some(token) = uninstall.split_whitespace().next() {
            out.push(PathBuf::from(token));
        }
        // An uninstaller (unins000.exe / uninstall.exe) lives inside the install folder, so
        // also try its parent folders as OBS roots.
        let first_token = if let Some(rest) = uninstall.strip_prefix('"') {
            rest.split_once('"').map(|(head, _)| head.to_string())
        } else {
            uninstall.split_whitespace().next().map(str::to_string)
        };
        if let Some(token) = first_token {
            let mut cursor = PathBuf::from(token);
            for _ in 0..4 {
                match cursor.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => {
                        cursor = parent.to_path_buf();
                        out.push(cursor.clone());
                    }
                    _ => break,
                }
            }
        }
    }
    out
}

fn reg_read_string(key: HKEY, value_name: &str) -> Option<String> {
    let name = wide_str(value_name);
    unsafe {
        let mut kind = REG_VALUE_TYPE(0);
        let mut size: u32 = 0;
        let status = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        );
        if status != ERROR_SUCCESS || size == 0 {
            return None;
        }
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return None;
        }
        let mut bytes = vec![0u8; size as usize];
        let status = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(bytes.as_mut_ptr()),
            Some(&mut size),
        );
        if status != ERROR_SUCCESS {
            return None;
        }
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let text = String::from_utf16_lossy(&units);
        let text = text.trim_end_matches('\0').trim();
        if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        }
    }
}

fn collect_uninstall_key(
    root: HKEY,
    subkey: &str,
    sam: windows::Win32::System::Registry::REG_SAM_FLAGS,
    out: &mut Vec<PathBuf>,
) {
    let sub = wide_str(subkey);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(sub.as_ptr()), None, sam, &mut key) != ERROR_SUCCESS {
            return;
        }
        let mut index: u32 = 0;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let status = RegEnumKeyExW(
                key,
                index,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            );
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status != ERROR_SUCCESS {
                break;
            }
            index += 1;
            let name = from_wide_nul(&name_buf[..name_len as usize]);
            let child_name = wide_str(&name);
            let mut child = HKEY::default();
            if RegOpenKeyExW(key, PCWSTR(child_name.as_ptr()), None, sam, &mut child)
                != ERROR_SUCCESS
            {
                continue;
            }
            let display_name = reg_read_string(child, "DisplayName").unwrap_or_default();
            let publisher = reg_read_string(child, "Publisher").unwrap_or_default();
            let install_location = reg_read_string(child, "InstallLocation").unwrap_or_default();
            let display_icon = reg_read_string(child, "DisplayIcon").unwrap_or_default();
            let uninstall_string = reg_read_string(child, "UninstallString").unwrap_or_default();
            out.extend(registry_candidates_from_values(
                &display_name,
                &publisher,
                &install_location,
                &display_icon,
                &uninstall_string,
            ));
            let _ = RegCloseKey(child);
        }
        let _ = RegCloseKey(key);
    }
}

/// Reads OBS Studio uninstall registry entries (HKLM 64-bit, HKLM WOW6432Node, HKCU).
pub(crate) fn registry_obs_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_uninstall_key(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        KEY_READ | KEY_WOW64_64KEY,
        &mut out,
    );
    collect_uninstall_key(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        KEY_READ | KEY_WOW64_64KEY,
        &mut out,
    );
    collect_uninstall_key(
        HKEY_CURRENT_USER,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        KEY_READ,
        &mut out,
    );
    out.sort();
    out.dedup();
    out
}

// ---------------------------------------------------------------------------
// Environment helpers
// ---------------------------------------------------------------------------

fn env_nonempty(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn program_data_dir() -> PathBuf {
    env_nonempty("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

pub(crate) fn program_files_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let primary =
        env_nonempty("ProgramFiles").unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    dirs.push(primary);
    if let Some(x86) =
        env_nonempty("ProgramFiles(x86)").or_else(|| Some(PathBuf::from(r"C:\Program Files (x86)")))
    {
        if !dirs.iter().any(|d| same_path(d, &x86)) {
            dirs.push(x86);
        }
    }
    dirs
}

/// Makes a config directory absolute (relative paths joined to the current directory) and
/// removes `.` / `..` components lexically, so it can be passed to the elevated helper, staged
/// under, and used for backups/logs without normalized-path rejections.
pub(crate) fn absolutize_config_dir(config_dir: PathBuf) -> PathBuf {
    let absolute = if config_dir.is_absolute() {
        config_dir
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(config_dir),
            Err(_) => return config_dir,
        }
    };
    let mut out = PathBuf::new();
    for comp in absolute.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        absolute
    } else {
        out
    }
}

pub(crate) fn default_config_dir(app_exe: &Path) -> PathBuf {
    let dir = if let Some(dir) = env_nonempty("OMM_CONFIG_DIR") {
        dir
    } else {
        app_exe
            .parent()
            .map(|p| p.join("config"))
            .unwrap_or_else(|| PathBuf::from("config"))
    };
    absolutize_config_dir(dir)
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

// ---------------------------------------------------------------------------
// Window close / relaunch / elevated helper
// ---------------------------------------------------------------------------

struct EnumState {
    pid: u32,
    preferred: Vec<HWND>,
    fallback: Vec<HWND>,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let state = &mut *(lparam.0 as *mut EnumState);
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == state.pid && IsWindowVisible(hwnd).as_bool() {
        let mut title = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut title);
        if len > 0 {
            let text = String::from_utf16_lossy(&title[..len as usize]);
            if text.to_ascii_lowercase().contains("obs") {
                state.preferred.push(hwnd);
            } else {
                state.fallback.push(hwnd);
            }
        }
    }
    windows::core::BOOL(1)
}

/// Posts `WM_CLOSE` to the main visible top-level window(s) of `pid`. Never terminates the
/// process. Returns true when at least one window received the message.
pub(crate) fn post_close_to_process_windows(pid: u32) -> bool {
    let mut state = EnumState {
        pid,
        preferred: Vec::new(),
        fallback: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut state as *mut EnumState as isize),
        );
        let targets = if !state.preferred.is_empty() {
            state.preferred
        } else {
            state.fallback
        };
        let mut posted = false;
        for hwnd in targets {
            if PostMessageW(
                Some(hwnd),
                WM_CLOSE,
                windows::Win32::Foundation::WPARAM(0),
                LPARAM(0),
            )
            .is_ok()
            {
                posted = true;
            }
        }
        posted
    }
}

fn wait_pid_exit(pid: u32, timeout_ms: u32) -> bool {
    unsafe {
        // SYNCHRONIZE access right.
        let Ok(handle) = OpenProcess(
            windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(0x0010_0000),
            false,
            pid,
        ) else {
            // Process is already gone (or cannot be opened; treat as gone only if it no longer
            // exists in the process snapshot, which keeps unreadable obs64.exe PIDs too).
            return !process_pid_present(&running_obs_processes(), pid);
        };
        let waited = WaitForSingleObject(handle, timeout_ms);
        let _ = CloseHandle(handle);
        waited == windows::Win32::Foundation::WAIT_OBJECT_0
    }
}

/// Like [`wait_pid_exit`], but polls in short slices so a worker shutdown can stop waiting.
fn wait_pid_exit_interruptible(pid: u32, timeout_ms: u32, stop: &AtomicBool) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(
            windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(0x0010_0000),
            false,
            pid,
        ) else {
            return !process_pid_present(&running_obs_processes(), pid);
        };
        let started = Instant::now();
        let mut exited = false;
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let elapsed = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
            if elapsed >= timeout_ms {
                break;
            }
            let slice = (timeout_ms - elapsed).min(100);
            let waited = WaitForSingleObject(handle, slice);
            if waited == windows::Win32::Foundation::WAIT_OBJECT_0 {
                exited = true;
                break;
            }
        }
        let _ = CloseHandle(handle);
        exited
    }
}

fn launch_process(exe: &Path, command_line: Option<&str>) -> Result<(), String> {
    let exe_wide = wide_os(exe.as_os_str());
    let cmd_text = match command_line {
        Some(cmd) if !cmd.trim().is_empty() => cmd.to_string(),
        _ => format!("\"{}\"", exe.display()),
    };
    let mut cmd_wide = wide_str(&cmd_text);
    let cwd = exe.parent().map(|p| wide_os(p.as_os_str()));
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    unsafe {
        let result = CreateProcessW(
            PCWSTR(exe_wide.as_ptr()),
            Some(windows::core::PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            false,
            PROC_FLAGS,
            None,
            cwd.as_ref()
                .map(|w| PCWSTR(w.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            &startup,
            &mut info,
        );
        match result {
            Ok(()) => {
                let _ = CloseHandle(info.hThread);
                let _ = CloseHandle(info.hProcess);
                Ok(())
            }
            Err(err) => Err(format!("{err}")),
        }
    }
}

const PROC_FLAGS: PROCESS_CREATION_FLAGS = PROCESS_CREATION_FLAGS(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ElevateError {
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone)]
pub(crate) struct ElevateResult {
    pub code: u32,
}

fn quote_helper_arg(path: &Path) -> String {
    let text = path.display().to_string();
    // CommandLineToArgvW rule: backslashes immediately before the closing quote must be
    // doubled so they are not interpreted as escaping the quote (e.g. `C:\cfg\` or `C:\`).
    let trailing = text.chars().rev().take_while(|c| *c == '\\').count();
    let mut out = String::with_capacity(text.len() + trailing + 2);
    out.push('"');
    out.push_str(&text);
    for _ in 0..trailing {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Builds the `--plugin-helper <op> <obs-folder> <payload-dir> <config-dir>` parameter string
/// (config dir passed explicitly because the elevated helper may not inherit `OMM_CONFIG_DIR`).
pub(crate) fn format_helper_params(
    op: &str,
    obs_folder: &Path,
    payload_dir: &Path,
    config_dir: &Path,
) -> String {
    format!(
        "--plugin-helper {} {} {} {}",
        op,
        quote_helper_arg(obs_folder),
        quote_helper_arg(payload_dir),
        quote_helper_arg(config_dir)
    )
}

fn runas_helper(
    app_exe: &Path,
    op: &str,
    obs_folder: &Path,
    payload_dir: &Path,
    config_dir: &Path,
) -> Result<ElevateResult, ElevateError> {
    let params = format_helper_params(op, obs_folder, payload_dir, config_dir);
    let exe_wide = wide_os(app_exe.as_os_str());
    let verb = wide_str("runas");
    let params_wide = wide_str(&params);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(exe_wide.as_ptr()),
        lpParameters: PCWSTR(params_wide.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    unsafe {
        if let Err(err) = ShellExecuteExW(&mut info) {
            let raw = GetLastError();
            let code = err.code().0 as u32;
            if raw == ERROR_CANCELLED || code == 0x8007_04C7 || (code & 0xFFFF) == ERROR_CANCELLED.0
            {
                return Err(ElevateError::Cancelled);
            }
            return Err(ElevateError::Failed(format!(
                "could not start the elevated helper (error {})",
                raw.0
            )));
        }
        if info.hProcess.is_invalid() {
            return Err(ElevateError::Failed(
                "the elevated helper did not return a process handle".into(),
            ));
        }
        let waited = WaitForSingleObject(info.hProcess, 120_000);
        if waited != windows::Win32::Foundation::WAIT_OBJECT_0 {
            let _ = CloseHandle(info.hProcess);
            return Err(ElevateError::Failed(
                "the elevated helper did not finish in time".into(),
            ));
        }
        let mut code: u32 = 0;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        Ok(ElevateResult { code })
    }
}

// ---------------------------------------------------------------------------
// Platform trait
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct LayoutEnv {
    pub program_data: PathBuf,
    pub program_files: Vec<PathBuf>,
    pub installed_exes: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DiscoveryEnv {
    pub running: Vec<RunningObs>,
    pub registry_candidates: Vec<PathBuf>,
    pub default_exe: Option<PathBuf>,
    pub layout: LayoutEnv,
}

pub(crate) trait Platform: Send + Sync {
    /// Full discovery: process snapshot + registry + version resources + environment layout.
    fn discovery_env(&self) -> DiscoveryEnv;
    /// Cheap process-snapshot-only check used by the pending poll (no registry/version/file scan).
    fn any_obs_running(&self) -> bool;
    fn exe_version(&self, exe: &Path) -> Option<String>;
    /// Posts `WM_CLOSE` to the process's main window; never terminates it.
    fn close_obs(&self, pid: u32) -> bool;
    /// Waits up to `timeout_ms` for `pid` to exit. `true` = exited, `false` = still running.
    fn wait_obs_exit(&self, pid: u32, timeout_ms: u32) -> bool;
    /// Interruptible variant used by the worker's graceful close flow; returns `false` when the
    /// stop flag is set before the process exits.
    fn wait_obs_exit_interruptible(&self, pid: u32, timeout_ms: u32, stop: &AtomicBool) -> bool {
        let _ = stop;
        self.wait_obs_exit(pid, timeout_ms)
    }
    /// Starts the same OBS exe again (preserving `command_line` when available).
    fn launch_obs(&self, exe: &Path, command_line: Option<&str>) -> Result<(), String>;
    /// Launches `obs-music-manager.exe --plugin-helper <op> <obs-folder> <payload-dir>
    /// <config-dir>` elevated via the UAC `runas` verb.
    fn run_helper_elevated(
        &self,
        op: &str,
        obs_folder: &Path,
        payload_dir: &Path,
        config_dir: &Path,
    ) -> Result<ElevateResult, ElevateError>;
    fn now_millis(&self) -> u64;
}

pub(crate) struct RealPlatform {
    app_exe: PathBuf,
}

impl RealPlatform {
    pub(crate) fn new(app_exe: PathBuf) -> Self {
        Self { app_exe }
    }
}

impl Platform for RealPlatform {
    fn discovery_env(&self) -> DiscoveryEnv {
        let running = running_obs_processes();
        let registry_candidates = registry_obs_candidates();
        let program_files = program_files_dirs();
        let program_data = program_data_dir();
        let default_exe = program_files.first().map(|pf| {
            pf.join("obs-studio")
                .join("bin")
                .join("64bit")
                .join("obs64.exe")
        });
        DiscoveryEnv {
            running,
            registry_candidates,
            default_exe,
            layout: LayoutEnv {
                program_data,
                program_files,
                installed_exes: Vec::new(),
            },
        }
    }

    fn any_obs_running(&self) -> bool {
        !running_obs_processes().is_empty()
    }

    fn exe_version(&self, exe: &Path) -> Option<String> {
        read_exe_version(exe)
    }

    fn close_obs(&self, pid: u32) -> bool {
        post_close_to_process_windows(pid)
    }

    fn wait_obs_exit(&self, pid: u32, timeout_ms: u32) -> bool {
        wait_pid_exit(pid, timeout_ms)
    }

    fn wait_obs_exit_interruptible(&self, pid: u32, timeout_ms: u32, stop: &AtomicBool) -> bool {
        wait_pid_exit_interruptible(pid, timeout_ms, stop)
    }

    fn launch_obs(&self, exe: &Path, command_line: Option<&str>) -> Result<(), String> {
        launch_process(exe, command_line)
    }

    fn run_helper_elevated(
        &self,
        op: &str,
        obs_folder: &Path,
        payload_dir: &Path,
        config_dir: &Path,
    ) -> Result<ElevateResult, ElevateError> {
        let app_exe = if self.app_exe.is_file() {
            self.app_exe.clone()
        } else {
            std::env::current_exe().unwrap_or_else(|_| self.app_exe.clone())
        };
        runas_helper(&app_exe, op, obs_folder, payload_dir, config_dir)
    }

    fn now_millis(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// Test-only / harness configuration: a small mutex-protected override used to keep
/// `spawn` deterministic in worker tests is intentionally avoided; production uses
/// `RealPlatform` directly.
pub(crate) fn real_fs() -> std::sync::Arc<dyn FileSystem> {
    std::sync::Arc::new(RealFs)
}

/// Best-effort helper log append (`<config>/plugin-helper.log`).
pub(crate) fn append_helper_log(config_dir: &Path, line: &str) {
    let _ = std::fs::create_dir_all(config_dir);
    let path = config_dir.join("plugin-helper.log");
    let entry = format!(
        "[{}] {line}\n",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(entry.as_bytes()));
}

/// Serializes tests that touch process-global cwd/env; not used in production.
#[allow(dead_code)]
pub(crate) fn serialize_test_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

#[allow(dead_code)]
fn _duration_smoke() -> Duration {
    Duration::from_millis(0)
}
