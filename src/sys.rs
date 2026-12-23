//! Small pieces of Windows: elevation, the "start with Windows" entry, the
//! program's own resource use, opening links and folders, window helpers.

use crate::util::wide;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL,
};

static DEMO: AtomicBool = AtomicBool::new(false);

/// In demo mode nothing is written outside the screenshot file and nothing on
/// the machine is touched.
pub fn set_demo(on: bool) {
    DEMO.store(on, Ordering::SeqCst);
}

pub fn is_demo() -> bool {
    DEMO.load(Ordering::SeqCst)
}

/// `%LOCALAPPDATA%\DiskForge`.
pub fn app_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("DiskForge")
}

/// True when the program runs with administrator rights.
pub fn is_elevated() -> bool {
    // SAFETY: the token handle is opened and closed here; the buffer is a local.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

fn shell_execute(verb: &str, file: &str, params: &str) -> Result<(), String> {
    let (v, f, p) = (wide(verb), wide(file), wide(params));
    // SAFETY: all strings are NUL-terminated and outlive the call.
    let r = unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR(v.as_ptr()),
            PCWSTR(f.as_ptr()),
            if params.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(p.as_ptr())
            },
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as usize > 32 {
        Ok(())
    } else {
        Err("Windows could not open it.".to_string())
    }
}

/// Starts a second, elevated copy of the program (Windows asks for consent).
/// The caller closes this copy when the call succeeds.
pub fn restart_as_admin() -> Result<(), String> {
    if is_demo() {
        return Err("Demo mode: nothing on this PC is changed.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // This copy is still running while the elevated one starts: tell the new
    // one to wait for it instead of handing over to it.
    shell_execute("runas", &exe.to_string_lossy(), TAKE_OVER_FLAG)
}

// ----------------------------------------------------------------------------------
// One copy at a time
// ----------------------------------------------------------------------------------

/// Command-line switch that starts a second copy on purpose.
pub const NEW_INSTANCE_FLAG: &str = "--new-instance";
/// Internal switch of "Restart as administrator": wait for the copy that is
/// closing, then become the one running copy.
pub const TAKE_OVER_FLAG: &str = "--take-over";
const ONE_COPY: &str = "Local\\DiskForge.OneCopy";
/// Posted to the tray thread's window to bring the main window up.
pub const WM_SHOW_MAIN: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 6;

/// What a starting copy should do about a copy that may already be running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    /// No other copy: carry on.
    Run,
    /// Another copy is running and has been told what it needs to know: exit.
    HandOver,
}

/// The decision behind [`claim_instance`], separated from the Windows calls.
/// `exists`: another copy holds the name. `quiet`: this start was the silent
/// start with Windows. `shown`: the other copy accepted the request to show
/// its window.
pub fn startup_decision(exists: bool, quiet: bool, shown: bool) -> Startup {
    if !exists {
        Startup::Run
    } else if quiet || shown {
        Startup::HandOver
    } else {
        // The other copy cannot be reached (it is still starting, is closing,
        // or runs with higher rights): better two windows than none.
        Startup::Run
    }
}

/// Claims the name that marks a running copy. The bool says whether another
/// copy holds it already.
fn claim_name(name: &str) -> (Option<HANDLE>, bool) {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let name = wide(name);
    // SAFETY: a NUL-terminated name that outlives the call.
    unsafe {
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(handle) => (Some(handle), GetLastError() == ERROR_ALREADY_EXISTS),
            // The copy that holds it runs as administrator and this one does
            // not: Windows refuses even to open the name.
            Err(e) => (None, e.code().0 as u32 == 0x8007_0005),
        }
    }
}

/// Waits (a few seconds at most) until the copy that started this one has
/// closed, then holds the name for the life of this process.
pub fn take_over() {
    take_name(ONE_COPY, std::time::Duration::from_secs(15));
}

fn take_name(name: &str, patience: std::time::Duration) -> bool {
    let until = std::time::Instant::now() + patience;
    loop {
        let (handle, exists) = claim_name(name);
        // When waiting is over, holding the name together is good enough.
        let last = std::time::Instant::now() >= until;
        if !exists || last {
            return !exists;
        }
        if let Some(handle) = handle {
            // SAFETY: the handle was just created and is closed once.
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Makes this the one running copy, or asks the copy that already runs to
/// show its window. `quiet` is the start with Windows (`--tray`), which must
/// never pop a window up.
pub fn claim_instance(quiet: bool) -> Startup {
    use windows::core::w;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
    };
    // SAFETY: plain calls. The mutex handle is kept for the life of the
    // process on purpose: it is what marks this copy as running.
    unsafe {
        let (mutex, exists) = claim_name(ONE_COPY);
        let mut shown = false;
        if exists && !quiet {
            if let Ok(window) = FindWindowW(w!("DiskForgeTrayWindow"), PCWSTR::null()) {
                let mut pid = 0u32;
                GetWindowThreadProcessId(window, Some(&mut pid));
                if pid != 0 {
                    let _ = AllowSetForegroundWindow(pid);
                }
                shown = PostMessageW(window, WM_SHOW_MAIN, WPARAM(0), LPARAM(0)).is_ok();
            }
        }
        let decision = startup_decision(exists, quiet, shown);
        if decision == Startup::HandOver {
            if let Some(handle) = mutex {
                let _ = CloseHandle(handle);
            }
        }
        decision
    }
}

/// Opens a web link in the default browser. Only http(s) links are accepted.
pub fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.contains('"') {
        return Err("Not a web link.".into());
    }
    shell_execute("open", url, "")
}

/// Opens Windows' own "Optimize Drives" window, where the user can check
/// and run TRIM / defragmentation. Nothing is started automatically.
pub fn open_optimizer() -> Result<(), String> {
    if is_demo() {
        return Err("Demo mode: nothing on this PC is opened or changed.".into());
    }
    shell_execute("open", "dfrgui.exe", "")
}

/// Opens Windows' Disk Management (to look at partitions; DiskForge
/// itself never changes them).
pub fn open_disk_management() -> Result<(), String> {
    if is_demo() {
        return Err("Demo mode: nothing on this PC is opened or changed.".into());
    }
    shell_execute("open", "diskmgmt.msc", "")
}

/// Opens the Properties window of a volume ("C:") on its Tools page, where
/// Windows offers error checking. DiskForge never starts a check itself.
pub fn open_volume_tools(mount: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::{SHObjectProperties, SHOP_FILEPATH};
    if is_demo() {
        return Err("Demo mode: nothing on this PC is opened or changed.".into());
    }
    let ok_mount = mount.len() == 2 && mount.ends_with(':') && mount.as_bytes()[0].is_ascii_alphabetic();
    if !ok_mount {
        return Err("Not a drive letter.".into());
    }
    let path = wide(&format!("{mount}\\"));
    let page = wide("Tools");
    // SAFETY: NUL-terminated strings that outlive the call.
    let ok = unsafe {
        SHObjectProperties(HWND::default(), SHOP_FILEPATH, PCWSTR(path.as_ptr()), PCWSTR(page.as_ptr()))
    };
    if ok.as_bool() {
        Ok(())
    } else {
        Err("Windows could not open the properties of that drive.".into())
    }
}

/// Opens a file with the program Windows associates with it.
pub fn open_file(path: &std::path::Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("The file does not exist.".into());
    }
    shell_execute("open", &path.to_string_lossy(), "")
}

/// Opens a folder in File Explorer.
pub fn open_folder(path: &std::path::Path) -> Result<(), String> {
    if !path.is_dir() {
        return Err("The folder does not exist yet.".into());
    }
    shell_execute("open", &path.to_string_lossy(), "")
}

// ----------------------------------------------------------------------------------
// Start with Windows
// ----------------------------------------------------------------------------------

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "DiskForge";

/// The command line stored in the Run key for this executable.
pub fn startup_command(exe: &std::path::Path) -> String {
    format!("\"{}\" --tray", exe.display())
}

/// True when the per-user "start with Windows" entry exists.
pub fn startup_enabled() -> bool {
    if is_demo() {
        return false;
    }
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_VALUE))
        .is_ok()
}

/// Adds or removes the per-user "start with Windows" entry (HKCU Run key;
/// no administrator rights needed, nothing machine-wide is touched).
pub fn set_startup(on: bool) -> Result<(), String> {
    if is_demo() {
        return Err("Demo mode: nothing on this PC is changed.".into());
    }
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(RUN_KEY)
        .map_err(|e| format!("Could not open the startup key: {e}"))?;
    if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        key.set_value(RUN_VALUE, &startup_command(&exe))
            .map_err(|e| format!("Could not add the startup entry: {e}"))
    } else {
        match key.delete_value(RUN_VALUE) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Could not remove the startup entry: {e}")),
        }
    }
}

// ----------------------------------------------------------------------------------
// Window helpers (the main window, by raw handle)
// ----------------------------------------------------------------------------------

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

static HIDDEN: AtomicBool = AtomicBool::new(false);

/// Adds or removes the window's taskbar button.
fn taskbar_button(window: HWND, show: bool) {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
    // SAFETY: standard COM use; the interface is released when it goes out
    // of scope, before the matching CoUninitialize.
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        {
            let list: windows::core::Result<ITaskbarList> =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER);
            if let Ok(list) = list {
                if list.HrInit().is_ok() {
                    let _ = if show {
                        list.AddTab(window)
                    } else {
                        list.DeleteTab(window)
                    };
                }
            }
        }
        if init.is_ok() {
            CoUninitialize();
        }
    }
}

fn cloak(window: HWND, on: bool) {
    use windows::Win32::Foundation::BOOL;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    let value = BOOL::from(on);
    // SAFETY: the attribute is a BOOL of the size passed.
    unsafe {
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_CLOAK,
            &value as *const BOOL as *const c_void,
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

/// Makes the window invisible before it is first shown (for a start in the
/// tray, so that it never flashes up). Follow with [`hide_window`].
pub fn cloak_window(raw: isize) {
    if raw != 0 {
        cloak(hwnd(raw), true);
        HIDDEN.store(true, Ordering::SeqCst);
    }
}

/// Sends the window to the tray: it disappears from the screen, the taskbar
/// and the task switcher.
///
/// The window is minimised, cloaked and its taskbar button removed rather
/// than hidden with `SW_HIDE`: a truly hidden window never receives paint
/// messages, and the window toolkit then spins a processor core waiting to
/// deliver any repaint that is still pending.
pub fn hide_window(raw: isize) {
    if raw != 0 {
        let window = hwnd(raw);
        HIDDEN.store(true, Ordering::SeqCst);
        // SAFETY: a window handle of this process; a stale handle just fails.
        unsafe {
            let _ = ShowWindow(window, SW_MINIMIZE);
        }
        cloak(window, true);
        taskbar_button(window, false);
    }
}

/// Shows the window again, restores it if minimised and brings it to the front.
pub fn show_window(raw: isize) {
    if raw != 0 {
        let window = hwnd(raw);
        let was_hidden = HIDDEN.swap(false, Ordering::SeqCst);
        cloak(window, false);
        // SAFETY: as above.
        unsafe {
            if was_hidden {
                taskbar_button(window, true);
            }
            if IsIconic(window).as_bool() {
                let _ = ShowWindow(window, SW_RESTORE);
            } else {
                let _ = ShowWindow(window, SW_SHOW);
            }
            let _ = SetForegroundWindow(window);
        }
    }
}

/// Puts `text` on the clipboard as plain text.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    if is_demo() {
        return Err("Demo mode: nothing is copied.".into());
    }
    const CF_UNICODETEXT: u32 = 13;
    let data = wide(text);
    let failed = || "Windows did not accept the text for the clipboard.".to_string();
    // SAFETY: the block is allocated with room for the whole NUL-terminated
    // string and filled while locked. Once SetClipboardData succeeds the
    // clipboard owns it; on any earlier failure it is freed here.
    unsafe {
        let block =
            GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(&data[..])).map_err(|_| failed())?;
        let target = GlobalLock(block) as *mut u16;
        if target.is_null() {
            let _ = GlobalFree(block);
            return Err(failed());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
        let _ = GlobalUnlock(block);
        if OpenClipboard(HWND::default()).is_err() {
            let _ = GlobalFree(block);
            return Err("The clipboard is in use by another program. Try again.".into());
        }
        let _ = EmptyClipboard();
        let set = SetClipboardData(CF_UNICODETEXT, HANDLE(block.0));
        let _ = CloseClipboard();
        if set.is_err() {
            let _ = GlobalFree(block);
            return Err(failed());
        }
    }
    Ok(())
}

/// The whole desktop (all displays together) as left, top, width and height
/// in pixels.
pub fn desktop_rect() -> (i32, i32, i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    // SAFETY: plain queries without side effects.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// True while the window has been sent to the tray with [`hide_window`].
pub fn window_hidden() -> bool {
    HIDDEN.load(Ordering::SeqCst)
}

/// True when the window is neither in the tray nor minimised.
pub fn window_on_screen(raw: isize) -> bool {
    if raw == 0 {
        return true;
    }
    if window_hidden() {
        return false;
    }
    // SAFETY: as above.
    unsafe { IsWindowVisible(hwnd(raw)).as_bool() && !IsIconic(hwnd(raw)).as_bool() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_command_is_quoted() {
        let cmd = startup_command(std::path::Path::new(
            "C:\\Program Files\\DiskForge\\DiskForge.exe",
        ));
        assert_eq!(
            cmd,
            "\"C:\\Program Files\\DiskForge\\DiskForge.exe\" --tray"
        );
    }

    /// Writes the real per-user Run value and removes it again. Not part of
    /// the normal run: `cargo test --lib sys::tests::startup_entry -- --ignored`.
    #[test]
    #[ignore = "touches the real HKCU Run key (and cleans up)"]
    fn startup_entry_round_trip() {
        let before = startup_enabled();
        if before {
            // An entry of an installed copy exists: leave it alone.
            return;
        }
        set_startup(true).unwrap();
        assert!(startup_enabled());
        set_startup(false).unwrap();
        assert!(!startup_enabled());
        // Removing a missing entry is not an error.
        set_startup(false).unwrap();
    }

    #[test]
    fn a_second_copy_hands_over_only_when_the_first_can_be_reached() {
        assert_eq!(startup_decision(false, false, false), Startup::Run);
        assert_eq!(startup_decision(false, true, false), Startup::Run);
        // A normal second start shows the running window and exits.
        assert_eq!(startup_decision(true, false, true), Startup::HandOver);
        // The start with Windows never opens a window: it just exits.
        assert_eq!(startup_decision(true, true, false), Startup::HandOver);
        // The running copy could not be told: start anyway.
        assert_eq!(startup_decision(true, false, false), Startup::Run);
    }

    #[test]
    fn the_name_of_the_running_copy_is_taken_over() {
        let name = format!("Local\\DiskForge.Test.{}", std::process::id());
        let (first, exists) = claim_name(&name);
        assert!(first.is_some() && !exists);
        assert!(!take_name(&name, std::time::Duration::from_millis(250)), "still held");
        // That gave up holding a handle of its own, like a real late start.
        let other = format!("{name}.b");
        let held = claim_name(&other).0.unwrap().0 as usize;
        let closer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            // SAFETY: the handle made above, closed once.
            unsafe { CloseHandle(HANDLE(held as *mut c_void)).unwrap() };
        });
        assert!(take_name(&other, std::time::Duration::from_secs(20)));
        closer.join().unwrap();
        assert!(claim_name(&other).1, "held from now on");
    }

    #[test]
    fn urls_are_filtered() {
        assert!(open_url("file:///C:/Windows").is_err());
        assert!(open_url("https://zheer.dev\" & calc").is_err());
        assert!(open_url("calc.exe").is_err());
    }

    #[test]
    fn the_desktop_has_a_size() {
        let (_, _, width, height) = desktop_rect();
        assert!(width > 0 && height > 0);
    }

}
