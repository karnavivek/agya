//! Thin, safe wrappers around the Windows APIs Agya uses.
//! Everything `unsafe` lives in this file.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::{Interface, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, MapVirtualKeyW, VkKeyScanW, MAPVK_VK_TO_VSC, VK_CAPITAL,
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, MOUSE_EVENT_FLAGS,
    VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU,
    VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW, SetCursorPos, SetForegroundWindow,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, GW_OWNER, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WM_CLOSE, WS_EX_TOOLWINDOW,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Initialise COM for the current thread (safe to call more than once).
pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// A `Command` that never flashes a console window.
pub fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Open a file, shortcut, URL or `shell:` path the way double-clicking would.
pub fn shell_open(target: &str) -> Result<(), String> {
    let file = HSTRING::from(target);
    let verb = HSTRING::from("open");
    let result = unsafe { ShellExecuteW(None, &verb, &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // ShellExecute returns a value > 32 on success.
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("Windows couldn't open {target} (code {})", result.0 as isize))
    }
}

/// The .exe a .lnk shortcut points to, if it points to one.
pub fn resolve_shortcut(lnk: &Path) -> Option<PathBuf> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(lnk.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")).then_some(path)
    }
}

// ---------------------------------------------------------------- windows

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub exe: PathBuf,
}

impl WindowInfo {
    pub fn exe_stem(&self) -> String {
        self.exe.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
    fn handle(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }
}

fn process_exe(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size).is_ok();
        let _ = CloseHandle(handle);
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buf[..size as usize])))
    }
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<WindowInfo>);
    // Only real, visible app windows: no tool windows, no owned popups, not cloaked (hidden UWP frames).
    if !IsWindowVisible(hwnd).as_bool() {
        return true.into();
    }
    if GetWindow(hwnd, GW_OWNER).is_ok_and(|h| !h.is_invalid()) {
        return true.into();
    }
    if (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW.0 != 0 {
        return true.into();
    }
    let mut cloaked: u32 = 0;
    let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
    if cloaked != 0 {
        return true.into();
    }
    let len = GetWindowTextLengthW(hwnd);
    if len == 0 {
        return true.into();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf);
    let title = String::from_utf16_lossy(&buf[..n as usize]);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if let Some(exe) = process_exe(pid) {
        out.push(WindowInfo { hwnd: hwnd.0 as isize, title, exe });
    }
    true.into()
}

/// All visible top-level app windows.
pub fn list_windows() -> Vec<WindowInfo> {
    let mut out: Vec<WindowInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect_window), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Bring a window to the front (restoring it if minimised).
pub fn focus_window(w: &WindowInfo) {
    let hwnd = w.handle();
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        // Windows only lets the foreground thread change focus; borrow its input queue briefly.
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = BringWindowToTop(hwnd);
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}

/// Info about one window handle (None if it's gone or not a normal app window).
pub fn window_info(hwnd: isize) -> Option<WindowInfo> {
    let h = HWND(hwnd as *mut _);
    unsafe {
        if hwnd == 0 || !IsWindow(Some(h)).as_bool() {
            return None;
        }
        let len = GetWindowTextLengthW(h);
        let mut buf = vec![0u16; len.max(0) as usize + 1];
        let n = GetWindowTextW(h, &mut buf);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let exe = process_exe(pid)?;
        Some(WindowInfo { hwnd, title: String::from_utf16_lossy(&buf[..n.max(0) as usize]), exe })
    }
}

pub fn is_minimized(hwnd: isize) -> bool {
    unsafe { IsIconic(HWND(hwnd as *mut _)).as_bool() }
}

pub fn foreground_window() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

// ---------------------------------------------------------------- keyboard & mouse (Phase 3)

fn key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn send(inputs: &[INPUT]) {
    // Small batches with a pause: some apps drop keys when they arrive too fast.
    for chunk in inputs.chunks(40) {
        unsafe {
            SendInput(chunk, std::mem::size_of::<INPUT>() as i32);
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
}

/// Wait (up to 3 s) until the user has let go of Ctrl/Alt/Shift/Win, so typed letters
/// don't turn into shortcuts (e.g. right after the push-to-talk hotkey).
fn wait_for_modifiers_released() {
    for _ in 0..60 {
        let held = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN]
            .iter()
            .any(|vk| unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000 != 0);
        if !held {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Type text into whatever has keyboard focus.
///
/// Characters on the keyboard layout are sent as real key presses (with Shift when
/// needed) — the way a person types. Modern apps (Windows 11 Notepad) garble the
/// "Unicode packet" kind of input: in testing "milk" came out as "kkkk". Unicode
/// packets are used only for characters that have no key (emoji, other scripts), slowly.
pub fn type_text(text: &str) {
    wait_for_modifiers_released();
    let caps_on = unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 != 0;
    for ch in text.replace("\r\n", "\n").chars() {
        let mut inputs: Vec<INPUT> = Vec::with_capacity(4);
        let mut slow = false;
        match ch {
            '\n' => inputs.extend([key_input(VK_RETURN, 0, KEYBD_EVENT_FLAGS(0)), key_input(VK_RETURN, 0, KEYEVENTF_KEYUP)]),
            '\t' => inputs.extend([key_input(VK_TAB, 0, KEYBD_EVENT_FLAGS(0)), key_input(VK_TAB, 0, KEYEVENTF_KEYUP)]),
            _ => {
                let mut buf = [0u16; 2];
                let units = ch.encode_utf16(&mut buf);
                let scan = if units.len() == 1 { unsafe { VkKeyScanW(units[0]) } } else { -1 };
                let (vk, mods) = ((scan & 0xff) as u16, ((scan >> 8) & 0xff) as u8);
                // Only plain or Shift-ed keys; AltGr/Ctrl combos go through Unicode instead.
                if scan != -1 && mods & !1 == 0 {
                    let mut shift = mods & 1 != 0;
                    if caps_on && ch.is_alphabetic() {
                        shift = !shift; // Caps Lock flips letters
                    }
                    let vk = VIRTUAL_KEY(vk);
                    let sc = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
                    if shift {
                        inputs.push(key_input(VK_SHIFT, 0, KEYBD_EVENT_FLAGS(0)));
                    }
                    inputs.push(key_input(vk, sc, KEYBD_EVENT_FLAGS(0)));
                    inputs.push(key_input(vk, sc, KEYEVENTF_KEYUP));
                    if shift {
                        inputs.push(key_input(VK_SHIFT, 0, KEYEVENTF_KEYUP));
                    }
                } else {
                    slow = true;
                    for &u in units.iter() {
                        inputs.push(key_input(VIRTUAL_KEY(0), u, KEYEVENTF_UNICODE));
                        inputs.push(key_input(VIRTUAL_KEY(0), u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                    }
                }
            }
        }
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
        std::thread::sleep(std::time::Duration::from_millis(if slow { 40 } else { 4 }));
    }
}

fn named_key(name: &str) -> Option<(VIRTUAL_KEY, bool)> {
    // (key, is "extended" key)
    let k = match name {
        "enter" | "return" => (VK_RETURN, false),
        "tab" => (VK_TAB, false),
        "esc" | "escape" => (VK_ESCAPE, false),
        "space" => (VK_SPACE, false),
        "backspace" => (VK_BACK, false),
        "delete" | "del" => (VK_DELETE, true),
        "up" => (VK_UP, true),
        "down" => (VK_DOWN, true),
        "left" => (VK_LEFT, true),
        "right" => (VK_RIGHT, true),
        "home" => (VK_HOME, true),
        "end" => (VK_END, true),
        "pageup" | "pgup" => (VK_PRIOR, true),
        "pagedown" | "pgdn" => (VK_NEXT, true),
        _ => {
            if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=12).contains(n)) {
                return Some((VIRTUAL_KEY(VK_F1.0 + n - 1), false));
            }
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => (VIRTUAL_KEY(c.to_ascii_uppercase() as u16), false),
                _ => return None,
            }
        }
    };
    Some(k)
}

/// Press a key combination like "ctrl+s", "alt+tab", "enter", "ctrl+shift+n".
pub fn press_combo(combo: &str) -> Result<(), String> {
    let parts: Vec<String> = combo.to_lowercase().split('+').map(|p| p.trim().to_string()).collect();
    let (key_name, mods) = parts.split_last().ok_or("empty key combination")?;
    let mut mod_keys = Vec::new();
    for m in mods {
        mod_keys.push(match m.as_str() {
            "ctrl" | "control" => VK_CONTROL,
            "alt" => VK_MENU,
            "shift" => VK_SHIFT,
            "win" | "windows" | "meta" => VK_LWIN,
            other => return Err(format!("unknown modifier '{other}'")),
        });
    }
    let (key, extended) = named_key(key_name).ok_or_else(|| format!("unknown key '{key_name}'"))?;
    let ext = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let mut inputs: Vec<INPUT> = mod_keys.iter().map(|&m| key_input(m, 0, KEYBD_EVENT_FLAGS(0))).collect();
    inputs.push(key_input(key, 0, ext));
    inputs.push(key_input(key, 0, ext | KEYEVENTF_KEYUP));
    inputs.extend(mod_keys.iter().rev().map(|&m| key_input(m, 0, KEYEVENTF_KEYUP)));
    send(&inputs);
    Ok(())
}

/// Left-click at a screen position (physical pixels).
pub fn click_at(x: i32, y: i32) {
    let mouse = |flags: MOUSE_EVENT_FLAGS| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    unsafe {
        let _ = SetCursorPos(x, y);
    }
    std::thread::sleep(std::time::Duration::from_millis(30));
    send(&[mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)]);
}

/// Show a window on top WITHOUT activating it (the user's app keeps keyboard focus).
pub fn show_no_activate(hwnd: isize) {
    let h = HWND(hwnd as *mut _);
    unsafe {
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Hide a window for real. (Tauri doesn't know about `show_no_activate`, so its own
/// `hide()` can think the window is already hidden and do nothing — that left an empty
/// bubble window on screen after "Hey Agya".)
pub fn hide_window(hwnd: isize) {
    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut _), SW_HIDE);
    }
}

/// Is the window actually on screen (asks Windows, not a cached flag)?
pub fn is_visible(hwnd: isize) -> bool {
    unsafe { IsWindowVisible(HWND(hwnd as *mut _)).as_bool() }
}

/// Politely ask a window to close (like clicking its X — the app can still ask to save).
pub fn close_window(w: &WindowInfo) {
    unsafe {
        let _ = PostMessageW(Some(w.handle()), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

// ---------------------------------------------------------------- audio, media, lock

fn endpoint_volume() -> Result<IAudioEndpointVolume, String> {
    com_init();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|e| e.to_string())?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).map_err(|e| e.to_string())
    }
}

/// Watches how loud the PC's speakers are (what's playing, before the volume knob).
pub struct OutputMeter {
    meter: IAudioMeterInformation,
    volume: IAudioEndpointVolume,
}

impl OutputMeter {
    pub fn new() -> Result<Self, String> {
        com_init();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|e| e.to_string())?;
            let meter = device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
            let volume = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
            Ok(Self { meter, volume })
        }
    }

    /// Peak level 0.0–1.0 actually reaching the speakers (0 when muted or volume is 0).
    pub fn level(&self) -> Result<f32, String> {
        unsafe {
            let peak = self.meter.GetPeakValue().map_err(|e| e.to_string())?;
            let muted = self.volume.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            let vol = self.volume.GetMasterVolumeLevelScalar().unwrap_or(1.0);
            Ok(if muted { 0.0 } else { peak * vol })
        }
    }
}

/// Current master volume, 0–100.
pub fn get_volume() -> Result<u32, String> {
    let v = endpoint_volume()?;
    unsafe { v.GetMasterVolumeLevelScalar().map(|x| (x * 100.0).round() as u32).map_err(|e| e.to_string()) }
}

pub fn set_volume(percent: u32) -> Result<(), String> {
    let v = endpoint_volume()?;
    let level = percent.min(100) as f32 / 100.0;
    unsafe {
        v.SetMasterVolumeLevelScalar(level, std::ptr::null()).map_err(|e| e.to_string())?;
        if percent > 0 {
            let _ = v.SetMute(false, std::ptr::null());
        }
    }
    Ok(())
}

pub fn set_mute(mute: bool) -> Result<(), String> {
    let v = endpoint_volume()?;
    unsafe { v.SetMute(mute, std::ptr::null()).map_err(|e| e.to_string()) }
}

fn tap_key(vk: VIRTUAL_KEY) {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub enum Media {
    PlayPause,
    Next,
    Previous,
}

pub fn media(m: Media) {
    tap_key(match m {
        Media::PlayPause => VK_MEDIA_PLAY_PAUSE,
        Media::Next => VK_MEDIA_NEXT_TRACK,
        Media::Previous => VK_MEDIA_PREV_TRACK,
    });
}

pub fn lock_pc() -> Result<(), String> {
    unsafe { LockWorkStation().map_err(|e| e.to_string()) }
}
