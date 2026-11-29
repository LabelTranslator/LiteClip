use std::path::Path;
use std::process::Child;

/// Builds an in-memory 44.1 kHz 16-bit mono WAV containing short sine tones with smooth fades.
fn build_tone_wav(freqs: &[f64], ms_each: usize) -> Vec<u8> {
    const RATE: usize = 44_100;
    let per = RATE * ms_each / 1000;
    let total = per * freqs.len();
    let data_len = total * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32 + data_len as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&(RATE as u32).to_le_bytes());
    out.extend_from_slice(&((RATE * 2) as u32).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());

    let fade_samples = RATE as f64 * 0.008;
    for &freq in freqs {
        for i in 0..per {
            let env = (i.min(per - i) as f64 / fade_samples).min(1.0);
            let s = (2.0 * std::f64::consts::PI * freq * i as f64 / RATE as f64).sin() * env * 6000.0;
            out.extend_from_slice(&(s as i16).to_le_bytes());
        }
    }
    out
}

/// Parses a hotkey string like `"F8"`, `"Shift+F8"`, `"Ctrl+Alt+F10"` into `(win32_mods, win32_vk)`.
/// Modifiers: Alt=1, Ctrl=2, Shift=4, Win=8.
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut vk = 0u32;
    for part in s.split('+') {
        let p = part.trim().to_ascii_lowercase();
        match p.as_str() {
            "ctrl" | "control" => mods |= 2,
            "alt" => mods |= 1,
            "shift" => mods |= 4,
            "win" => mods |= 8,
            "" => return None,
            other => {
                if vk != 0 {
                    return None;
                }
                vk = parse_vk(other)?;
            }
        }
    }
    if vk != 0 { Some((mods, vk)) } else { None }
}

fn parse_vk(k: &str) -> Option<u32> {
    if let Some(num) = k.strip_prefix('f')
        && let Ok(n) = num.parse::<u32>()
        && (1..=24).contains(&n)
    {
        return Some(0x70 + (n - 1)); // VK_F1..VK_F24
    }
    if k.len() == 1 {
        let b = k.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some(b.to_ascii_uppercase() as u32); // 'A'..'Z' = 0x41..0x5A
        }
        return None; // Matches C#: raw digits without D/NumPad rejected
    }
    if let Some(rest) = k.strip_prefix('d')
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_digit()
    {
        return Some(rest.as_bytes()[0] as u32); // '0'..'9' = 0x30..0x39
    }
    if let Some(rest) = k.strip_prefix("numpad")
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_digit()
    {
        return Some(0x60 + (rest.as_bytes()[0] - b'0') as u32);
    }
    let code = match k {
        "backspace" | "back" => 0x08,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "pause" => 0x13,
        "capslock" | "capital" => 0x14,
        "escape" | "esc" => 0x1B,
        "space" => 0x20,
        "pageup" | "prior" => 0x21,
        "pagedown" | "next" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "printscreen" | "snapshot" => 0x2C,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "multiply" => 0x6A,
        "add" => 0x6B,
        "subtract" => 0x6D,
        "decimal" => 0x6E,
        "divide" => 0x6F,
        "numlock" => 0x90,
        "scroll" | "scrolllock" => 0x91,
        "oem1" | "oemsemicolon" => 0xBA,
        "oemplus" => 0xBB,
        "oemcomma" => 0xBC,
        "oemminus" => 0xBD,
        "oemperiod" => 0xBE,
        "oem2" | "oemquestion" => 0xBF,
        "oem3" | "oemtilde" => 0xC0,
        "oem4" | "oemopenbrackets" => 0xDB,
        "oem5" | "oempipe" => 0xDC,
        "oem6" | "oemclosebrackets" => 0xDD,
        "oem7" | "oemquotes" => 0xDE,
        _ => return None,
    };
    Some(code)
}

#[cfg(windows)]
mod imp {
    use super::build_tone_wav;
    use anyhow::{Context, Result, anyhow};
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{CloseHandle, FALSE, GlobalFree, HANDLE, HWND, POINT, TRUE};
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW,
    };
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_SZ,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, OpenProcess, PROCESS_TERMINATE,
        SetPriorityClass, TerminateProcess,
    };
    use windows::Win32::UI::Shell::DROPFILES;
    use windows::core::{PCSTR, PCWSTR, w};

    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x1;
    const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x4;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn utf16_slice_to_string(slice: &[u16]) -> String {
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        String::from_utf16_lossy(&slice[..end])
    }

    /// Assigns `child` to a global Job Object configured with `KILL_ON_JOB_CLOSE`
    /// so Windows terminates FFmpeg automatically if LiteClip crashes or exits.
    pub fn kill_with_me(child: &Child) {
        static JOB: OnceLock<isize> = OnceLock::new();
        let job_raw = *JOB.get_or_init(|| unsafe {
            let Ok(h) = CreateJobObjectW(None, None) else {
                return 0;
            };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            h.0 as isize
        });
        if job_raw == 0 {
            return;
        }
        unsafe {
            let _ = AssignProcessToJobObject(
                HANDLE(job_raw as *mut _),
                HANDLE(child.as_raw_handle()),
            );
        }
    }

    /// Lowers a child process's priority class to `BELOW_NORMAL_PRIORITY_CLASS`.
    pub fn set_below_normal_priority(child: &Child) {
        unsafe {
            let _ = SetPriorityClass(HANDLE(child.as_raw_handle()), BELOW_NORMAL_PRIORITY_CLASS);
        }
    }

    /// Force-terminates a child process by PID (useful for watchdog / cancellation).
    pub fn terminate_pid(pid: u32) {
        if pid == 0 {
            return;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }

    /// Sets the Windows hidden attribute on a directory or file (e.g. `.liteclip`).
    pub fn set_hidden_attr(path: &Path) {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, GetFileAttributesW, INVALID_FILE_ATTRIBUTES, SetFileAttributesW,
        };
        let wide = to_wide_null(path.as_os_str());
        unsafe {
            let cur = GetFileAttributesW(PCWSTR(wide.as_ptr()));
            if cur != INVALID_FILE_ATTRIBUTES {
                let _ = SetFileAttributesW(
                    PCWSTR(wide.as_ptr()),
                    windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(
                        cur | FILE_ATTRIBUTE_HIDDEN.0,
                    ),
                );
            }
        }
    }

    #[repr(C)]
    struct OsVersionInfoExW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
        w_service_pack_major: u16,
        w_service_pack_minor: u16,
        w_suite_mask: u16,
        w_product_type: u8,
        w_reserved: u8,
    }

    /// Returns the real Windows build number via `ntdll!RtlGetVersion` (unaffected by manifest shims).
    pub fn windows_build() -> u32 {
        static BUILD: OnceLock<u32> = OnceLock::new();
        *BUILD.get_or_init(|| unsafe {
            let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else {
                return 0;
            };
            let Some(proc_fn) = GetProcAddress(ntdll, PCSTR(c"RtlGetVersion".as_ptr() as *const u8))
            else {
                return 0;
            };
            let rtl_get_version: unsafe extern "system" fn(*mut OsVersionInfoExW) -> i32 =
                std::mem::transmute(proc_fn);
            let mut info = std::mem::zeroed::<OsVersionInfoExW>();
            info.dw_os_version_info_size = size_of::<OsVersionInfoExW>() as u32;
            if rtl_get_version(&mut info) == 0 {
                info.dw_build_number
            } else {
                0
            }
        })
    }

    fn active_displays() -> Vec<(Vec<u16>, bool)> {
        let mut out = Vec::new();
        unsafe {
            for i in 0..32u32 {
                let mut dd = DISPLAY_DEVICEW {
                    cb: size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !EnumDisplayDevicesW(PCWSTR::null(), i, &mut dd, 0).as_bool() {
                    break;
                }
                if (dd.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) != 0 {
                    let is_primary = (dd.StateFlags.0 & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0;
                    let end = dd
                        .DeviceName
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(dd.DeviceName.len());
                    let mut name = dd.DeviceName[..end].to_vec();
                    name.push(0);
                    out.push((name, is_primary));
                }
            }
        }
        out
    }

    fn display_mode(device_name_w: &[u16]) -> Option<DEVMODEW> {
        unsafe {
            let mut dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if EnumDisplaySettingsW(PCWSTR(device_name_w.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm)
                .as_bool()
            {
                Some(dm)
            } else {
                None
            }
        }
    }

    pub fn max_refresh_rate() -> i32 {
        let mut best = 60i32;
        for (name, _) in active_displays() {
            if let Some(dm) = display_mode(&name) {
                let hz = dm.dmDisplayFrequency as i32;
                if hz > best {
                    best = hz;
                }
            }
        }
        best.min(500)
    }

    /// Refresh rate of the recorded screen (Hz).
    pub fn refresh_rate_for(monitor: i32) -> i32 {
        if monitor != 0 {
            return max_refresh_rate();
        }
        let displays = active_displays();
        if let Some((name, _)) = displays.iter().find(|(_, p)| *p).or(displays.first())
            && let Some(dm) = display_mode(name)
            && dm.dmDisplayFrequency > 1
        {
            return (dm.dmDisplayFrequency as i32).min(500);
        }
        max_refresh_rate()
    }

    /// Physical pixel height of the recorded screen (0 if unknown).
    pub fn display_height_for(monitor: i32) -> i32 {
        let displays = active_displays();
        let chosen = if monitor == 0 {
            displays.iter().find(|(_, p)| *p).or(displays.first())
        } else if monitor > 0 && (monitor as usize) < displays.len() {
            displays.get(monitor as usize)
        } else {
            displays.iter().find(|(_, p)| *p).or(displays.first())
        };
        if let Some((name, _)) = chosen
            && let Some(dm) = display_mode(name)
            && dm.dmPelsHeight > 0
        {
            return dm.dmPelsHeight as i32;
        }
        0
    }

    /// Enumerates GPU vendors from display adapters (`nvenc`, `amf`, `qsv`), primary display GPU first,
    /// returning `(vendors, signature_string)` matching C# `Encoders.GpuSignature`.
    pub fn enum_gpu_vendors() -> (Vec<String>, String) {
        let mut vendors: Vec<String> = Vec::new();
        let mut primary: Option<String> = None;
        let mut all: Vec<String> = Vec::new();

        unsafe {
            for i in 0..16u32 {
                let mut dd = DISPLAY_DEVICEW {
                    cb: size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !EnumDisplayDevicesW(PCWSTR::null(), i, &mut dd, 0).as_bool() {
                    break;
                }
                let id = utf16_slice_to_string(&dd.DeviceID).to_ascii_uppercase();
                let vendor = if id.contains("VEN_10DE") {
                    Some("nvenc")
                } else if id.contains("VEN_1002") || id.contains("VEN_1022") {
                    Some("amf")
                } else if id.contains("VEN_8086") {
                    Some("qsv")
                } else {
                    None
                };
                let Some(v) = vendor else { continue };
                all.push(utf16_slice_to_string(&dd.DeviceString));
                if (dd.StateFlags.0 & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0 && primary.is_none() {
                    primary = Some(v.to_string());
                }
                if !vendors.iter().any(|x| x == v) {
                    vendors.push(v.to_string());
                }
            }
        }
        if let Some(ref p) = primary {
            vendors.retain(|x| x != p);
            vendors.insert(0, p.clone());
        }
        if vendors.is_empty() {
            vendors.extend(["nvenc".into(), "amf".into(), "qsv".into()]);
        }
        all.sort();
        let sig = format!("{} | {}", all.join(", "), primary.as_deref().unwrap_or("?"));
        (vendors, sig)
    }

    /// Finds the root process ID of the first matching executable name (for WASAPI process-tree loopback).
    pub fn find_process_tree_root(exe_names: &[&str]) -> u32 {
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return 0;
            };
            let mut matched: HashMap<u32, u32> = HashMap::new();
            let mut ranks: HashMap<u32, usize> = HashMap::new();
            let mut pe = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut pe).is_ok() {
                loop {
                    let exe = utf16_slice_to_string(&pe.szExeFile);
                    for (rank, target) in exe_names.iter().enumerate() {
                        if exe.eq_ignore_ascii_case(target) {
                            matched.insert(pe.th32ProcessID, pe.th32ParentProcessID);
                            ranks.insert(pe.th32ProcessID, rank);
                            break;
                        }
                    }
                    if Process32NextW(snap, &mut pe).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);

            let mut best_pid = 0u32;
            let mut best_rank = usize::MAX;
            for (&pid, &parent_pid) in &matched {
                if matched.contains_key(&parent_pid) {
                    continue;
                }
                let rank = ranks[&pid];
                if best_pid == 0 || rank < best_rank || (rank == best_rank && pid < best_pid) {
                    best_pid = pid;
                    best_rank = rank;
                }
            }
            best_pid
        }
    }

    /// Enables dark mode title bar on Windows 10 20H1+ / Windows 11.
    pub fn dark_title_bar(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        unsafe {
            let on: i32 = 1;
            let _ = DwmSetWindowAttribute(
                HWND(hwnd as *mut _),
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &on as *const i32 as *const _,
                size_of::<i32>() as u32,
            );
        }
    }

    fn open_clipboard_retry() -> Result<()> {
        for _ in 0..10 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err(anyhow!("Couldn't open the Windows clipboard (busy in another app)"))
    }

    /// Places a file path on the clipboard as `CF_HDROP` so it can be pasted directly into Discord / Explorer.
    pub fn copy_file_to_clipboard(path: &Path) -> Result<()> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain([0u16, 0u16]) // double-null terminated file list
            .collect();
        let header_size = size_of::<DROPFILES>();
        let total_bytes = header_size + wide.len() * 2;

        open_clipboard_retry()?;
        let res = unsafe {
            let _ = EmptyClipboard();
            let hmem = GlobalAlloc(GHND, total_bytes).context("GlobalAlloc failed")?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(anyhow!("GlobalLock returned null"));
            }
            let dropfiles = DROPFILES {
                pFiles: header_size as u32,
                pt: POINT { x: 0, y: 0 },
                fNC: FALSE,
                fWide: TRUE,
            };
            std::ptr::copy_nonoverlapping(
                &dropfiles as *const DROPFILES as *const u8,
                ptr,
                header_size,
            );
            std::ptr::copy_nonoverlapping(
                wide.as_ptr() as *const u8,
                ptr.add(header_size),
                wide.len() * 2,
            );
            let _ = GlobalUnlock(hmem);
            match SetClipboardData(CF_HDROP, Some(HANDLE(hmem.0))) {
                Ok(_) => Ok(()),
                Err(e) => {
                    let _ = GlobalFree(Some(hmem));
                    Err(anyhow!("SetClipboardData(CF_HDROP) failed: {e}"))
                }
            }
        };
        unsafe {
            let _ = CloseClipboard();
        }
        res
    }

    /// Copies UTF-16 text to the Windows clipboard (`CF_UNICODETEXT`).
    pub fn copy_text_to_clipboard(text: &str) -> Result<()> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let total_bytes = wide.len() * 2;

        open_clipboard_retry()?;
        let res = unsafe {
            let _ = EmptyClipboard();
            let hmem = GlobalAlloc(GHND, total_bytes).context("GlobalAlloc failed")?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(anyhow!("GlobalLock returned null"));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr, total_bytes);
            let _ = GlobalUnlock(hmem);
            match SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) {
                Ok(_) => Ok(()),
                Err(e) => {
                    let _ = GlobalFree(Some(hmem));
                    Err(anyhow!("SetClipboardData(CF_UNICODETEXT) failed: {e}"))
                }
            }
        };
        unsafe {
            let _ = CloseClipboard();
        }
        res
    }

    /// Opens Windows Explorer with `path` selected.
    pub fn show_in_folder(path: &Path) {
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }

    /// Enables or disables LiteClip autostart in HKCU `Run` (and unblocks `StartupApproved\Run`).
    pub fn set_autostart(enabled: bool, exe_path: &Path) -> Result<()> {
        unsafe {
            let mut hkey = HKEY::default();
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                None,
                None,
                Default::default(),
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
            .ok()
            .context("Failed to open HKCU Run key")?;

            let res = if enabled {
                let cmd = format!("\"{}\" --autostart", exe_path.display());
                let wide = to_wide_null(OsStr::new(&cmd));
                let bytes =
                    std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                RegSetValueExW(hkey, w!("LiteClip"), None, REG_SZ, Some(bytes))
                    .ok()
                    .context("Failed to set LiteClip Run value")
            } else {
                let _ = RegDeleteValueW(hkey, w!("LiteClip"));
                Ok(())
            };
            let _ = RegCloseKey(hkey);
            res?;

            if enabled {
                let mut ap = HKEY::default();
                if RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run"),
                    None,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    &mut ap,
                )
                .is_ok()
                {
                    let mut val_type = REG_VALUE_TYPE::default();
                    let mut buf = [0u8; 32];
                    let mut len = buf.len() as u32;
                    if RegQueryValueExW(
                        ap,
                        w!("LiteClip"),
                        None,
                        Some(&mut val_type),
                        Some(buf.as_mut_ptr()),
                        Some(&mut len),
                    )
                    .is_ok()
                        && (len == 0 || buf[0] != 2)
                    {
                        let enabled_blob = [2u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                        let _ = RegSetValueExW(
                            ap,
                            w!("LiteClip"),
                            None,
                            REG_BINARY,
                            Some(&enabled_blob),
                        );
                    }
                    let _ = RegCloseKey(ap);
                }
            }
            Ok(())
        }
    }

    /// Reads Medal's `ClipFolders` registry values (if installed).
    pub fn read_medal_clip_folders() -> Vec<String> {
        use windows::Win32::System::Registry::RegEnumValueW;
        let mut out = Vec::new();
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Medal\\ClipFolders"),
                None,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
            .is_err()
            {
                return out;
            }
            for idx in 0..64u32 {
                let mut name_buf = [0u16; 256];
                let mut name_len = name_buf.len() as u32;
                let mut val_type = 0u32;
                let mut data = [0u8; 2048];
                let mut data_len = data.len() as u32;
                let st = RegEnumValueW(
                    hkey,
                    idx,
                    Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut val_type),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                );
                if st.is_err() {
                    break;
                }
                if val_type == REG_SZ.0 && data_len >= 2 {
                    let wide = std::slice::from_raw_parts(
                        data.as_ptr() as *const u16,
                        (data_len as usize) / 2,
                    );
                    let s = utf16_slice_to_string(wide);
                    if !s.is_empty() {
                        out.push(s);
                    }
                }
            }
            let _ = RegCloseKey(hkey);
        }
        out
    }

    /// Plays the crisp ascending two-tone chime when a clip is saved.
    pub fn play_clipped_sound() {
        static WAV: OnceLock<Vec<u8>> = OnceLock::new();
        let wav = WAV.get_or_init(|| build_tone_wav(&[880.0, 1320.0], 70));
        unsafe {
            let _ = PlaySoundW(
                PCWSTR(wav.as_ptr() as *const u16),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            );
        }
    }

    /// Plays the descending two-tone sound when an error occurs.
    pub fn play_error_sound() {
        static WAV: OnceLock<Vec<u8>> = OnceLock::new();
        let wav = WAV.get_or_init(|| build_tone_wav(&[330.0, 247.0], 140));
        unsafe {
            let _ = PlaySoundW(
                PCWSTR(wav.as_ptr() as *const u16),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            );
        }
    }

    /// Returns the current process's Working Set memory usage in megabytes.
    pub fn process_memory_mb() -> f64 {
        unsafe {
            let mut pmc = PROCESS_MEMORY_COUNTERS {
                cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                ..Default::default()
            };
            if K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut pmc,
                size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
            .as_bool()
            {
                pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
            } else {
                0.0
            }
        }
    }

    /// Returns true if the given Windows virtual key code is currently pressed down (global, works in games).
    pub fn is_vk_down(vk: u32) -> bool {
        if vk == 0 {
            return false;
        }
        unsafe {
            (windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32) as u16)
                & 0x8000
                != 0
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::Result;
    use std::path::Path;
    use std::process::Child;

    pub fn kill_with_me(_child: &Child) {}
    pub fn set_below_normal_priority(_child: &Child) {}
    pub fn terminate_pid(_pid: u32) {}
    pub fn set_hidden_attr(_path: &Path) {}
    pub fn windows_build() -> u32 {
        0
    }
    pub fn max_refresh_rate() -> i32 {
        60
    }
    pub fn refresh_rate_for(_monitor: i32) -> i32 {
        60
    }
    pub fn display_height_for(_monitor: i32) -> i32 {
        1080
    }
    pub fn enum_gpu_vendors() -> (Vec<String>, String) {
        (
            vec!["nvenc".into(), "amf".into(), "qsv".into()],
            " | ?".into(),
        )
    }
    pub fn find_process_tree_root(_exe_names: &[&str]) -> u32 {
        0
    }
    pub fn dark_title_bar(_hwnd: isize) {}
    pub fn copy_file_to_clipboard(_path: &Path) -> Result<()> {
        Ok(())
    }
    pub fn copy_text_to_clipboard(_text: &str) -> Result<()> {
        Ok(())
    }
    pub fn show_in_folder(_path: &Path) {}
    pub fn set_autostart(_enabled: bool, _exe_path: &Path) -> Result<()> {
        Ok(())
    }
    pub fn read_medal_clip_folders() -> Vec<String> {
        Vec::new()
    }
    pub fn play_clipped_sound() {}
    pub fn play_error_sound() {}
    pub fn process_memory_mb() -> f64 {
        0.0
    }
    pub fn is_vk_down(_vk: u32) -> bool {
        false
    }
}

pub use imp::{
    copy_file_to_clipboard, copy_text_to_clipboard, dark_title_bar, display_height_for,
    enum_gpu_vendors, find_process_tree_root, is_vk_down, kill_with_me, max_refresh_rate,
    play_clipped_sound, play_error_sound, process_memory_mb, read_medal_clip_folders,
    refresh_rate_for, set_autostart, set_below_normal_priority, set_hidden_attr, show_in_folder,
    terminate_pid, windows_build,
};

/// Re-export helper for tests checking tone generation.
#[cfg(test)]
pub(crate) fn test_tone_wav_len() -> usize {
    build_tone_wav(&[880.0, 1320.0], 70).len()
}

/// Ensures `Child` parameter type is referenced consistently across targets.
#[allow(dead_code)]
fn _check_child_sig(_: &Child, _: &Path) {}
