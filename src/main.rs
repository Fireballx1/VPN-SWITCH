// 代理切换 Proxy Switch (Rust / Win32, no GUI framework)
// 公司 WiFi -> 127.0.0.1:7879，手机热点 -> 手机 IP:端口，按 SSID 自动切换，托盘常驻。
#![windows_subsystem = "windows"]

use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::NetworkManagement::WiFi::*;
use windows_sys::Win32::Networking::WinInet::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// ---------- IDs ----------
const ID_COMPANY_IP: usize = 101;
const ID_COMPANY_PORT: usize = 102;
const ID_BTN_COMPANY: usize = 103;
const ID_PHONE_IP: usize = 104;
const ID_PHONE_PORT: usize = 105;
const ID_BTN_PHONE: usize = 106;
const ID_BTN_DETECT: usize = 107;
const ID_BTN_TEST: usize = 108;
const ID_BTN_OFF: usize = 109;
const ID_CHK_AUTO: usize = 110;
const ID_CHK_BOOT: usize = 111;
const ID_BTN_SETTINGS: usize = 112;
const ID_BTN_CLOSE_SETTINGS: usize = 113;
const ID_BTN_DETECT_ROUTER: usize = 114;
const ID_STATUS: usize = 120;
const ID_WIFI: usize = 121;
// menu
const IDM_OPEN: usize = 1001;
const IDM_COMPANY: usize = 1002;
const IDM_PHONE: usize = 1003;
const IDM_OFF: usize = 1004;
const IDM_BOOT: usize = 1005;
const IDM_EXIT: usize = 1006;
const IDM_SETTINGS: usize = 1007;

const WM_TRAYICON: u32 = WM_USER + 1;
const WM_WIFI_RESULT: u32 = WM_USER + 2;
const WM_SHOW_MAIN: u32 = WM_USER + 3;
const TIMER_ID: usize = 1;
const TIMER_STARTUP: usize = 2;
const TIMER_RETURN: usize = 3;

const INK: u32 = 0x002F261E; // #1E262F as COLORREF (BGR)
const SLATE: u32 = 0x007C715F; // #5F717C
const ORANGE: u32 = 0x000051FF; // #FF5100

fn wide(s: &str) -> Vec<u16> {
    OsString::from(s).encode_wide().chain([0]).collect()
}
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..end]).to_string_lossy().into_owned()
}

// ---------- Config (same file/format as the PowerShell version) ----------
#[derive(Clone)]
struct Config {
    company_ip: String,
    company_port: String,
    phone_ip: String,
    phone_port: String,
    company_ssid: String,
    phone_ssid: String,
    auto_switch: bool,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            company_ip: "127.0.0.1".into(),
            company_port: "7879".into(),
            phone_ip: String::new(),
            phone_port: String::new(),
            company_ssid: "ams-OSRAM corp.WiFi".into(),
            phone_ssid: "任意门".into(),
            auto_switch: true,
        }
    }
}
fn config_path() -> PathBuf {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    PathBuf::from(appdata).join("ProxySwitch").join("config.json")
}
fn norm_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}
fn eq_norm(a: &str, b: &str) -> bool {
    !a.is_empty() && norm_name(a) == norm_name(b)
}
fn log_line(msg: &str) {
    use std::io::Write;
    let path = config_path().with_file_name("log.txt");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{}] {}", secs, msg);
    }
}
fn json_get(text: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let start = text.find(&pat)? + pat.len();
    let rest = &text[start..];
    let q1 = rest.find('"')? + 1;
    let mut out = String::new();
    let mut chars = rest[q1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                if let Some(n) = chars.next() {
                    out.push(match n {
                        'n' => '\n',
                        't' => '\t',
                        other => other,
                    });
                }
            }
            _ => out.push(c),
        }
    }
    None
}
fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
impl Config {
    fn load() -> Config {
        let mut c = Config::default();
        if let Ok(text) = std::fs::read_to_string(config_path()) {
            let set = |key: &str, dst: &mut String| {
                if let Some(v) = json_get(&text, key) {
                    if !v.is_empty() {
                        *dst = v;
                    }
                }
            };
            set("CompanyIp", &mut c.company_ip);
            set("CompanyPort", &mut c.company_port);
            set("PhoneIp", &mut c.phone_ip);
            set("PhonePort", &mut c.phone_port);
            set("CompanySsid", &mut c.company_ssid);
            set("PhoneSsid", &mut c.phone_ssid);
            if let Some(v) = json_get(&text, "AutoSwitch") {
                c.auto_switch = v == "1";
            }
        }
        c
    }
    fn save(&self) {
        let path = config_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = format!(
            "{{\n  \"CompanyIp\": \"{}\",\n  \"CompanyPort\": \"{}\",\n  \"PhoneIp\": \"{}\",\n  \"PhonePort\": \"{}\",\n  \"CompanySsid\": \"{}\",\n  \"PhoneSsid\": \"{}\",\n  \"AutoSwitch\": \"{}\"\n}}\n",
            json_escape(&self.company_ip),
            json_escape(&self.company_port),
            json_escape(&self.phone_ip),
            json_escape(&self.phone_port),
            json_escape(&self.company_ssid),
            json_escape(&self.phone_ssid),
            if self.auto_switch { "1" } else { "0" }
        );
        let _ = std::fs::write(path, text);
    }
}

// ---------- Registry ----------
const INTERNET_SETTINGS: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

unsafe fn reg_open(path: &str, write: bool) -> HKEY {
    let mut hkey: HKEY = null_mut();
    let access = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
    let r = RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, access, &mut hkey);
    if r == ERROR_SUCCESS {
        hkey
    } else {
        null_mut()
    }
}
unsafe fn reg_get_string(path: &str, name: &str) -> Option<String> {
    let hkey = reg_open(path, false);
    if hkey.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let mut ty = 0u32;
    let r = RegQueryValueExW(
        hkey,
        wide(name).as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr() as *mut u8,
        &mut len,
    );
    RegCloseKey(hkey);
    if r == ERROR_SUCCESS {
        Some(from_wide(&buf))
    } else {
        None
    }
}
unsafe fn reg_get_dword(path: &str, name: &str) -> Option<u32> {
    let hkey = reg_open(path, false);
    if hkey.is_null() {
        return None;
    }
    let mut val = 0u32;
    let mut len = 4u32;
    let mut ty = 0u32;
    let r = RegQueryValueExW(
        hkey,
        wide(name).as_ptr(),
        null_mut(),
        &mut ty,
        &mut val as *mut u32 as *mut u8,
        &mut len,
    );
    RegCloseKey(hkey);
    if r == ERROR_SUCCESS {
        Some(val)
    } else {
        None
    }
}
unsafe fn reg_set_string(path: &str, name: &str, value: &str) {
    let hkey = reg_open(path, true);
    if hkey.is_null() {
        return;
    }
    let w = wide(value);
    RegSetValueExW(
        hkey,
        wide(name).as_ptr(),
        0,
        REG_SZ,
        w.as_ptr() as *const u8,
        (w.len() * 2) as u32,
    );
    RegCloseKey(hkey);
}
unsafe fn reg_set_dword(path: &str, name: &str, value: u32) {
    let hkey = reg_open(path, true);
    if hkey.is_null() {
        return;
    }
    RegSetValueExW(
        hkey,
        wide(name).as_ptr(),
        0,
        REG_DWORD,
        &value as *const u32 as *const u8,
        4,
    );
    RegCloseKey(hkey);
}
unsafe fn reg_delete(path: &str, name: &str) {
    let hkey = reg_open(path, true);
    if hkey.is_null() {
        return;
    }
    RegDeleteValueW(hkey, wide(name).as_ptr());
    RegCloseKey(hkey);
}

unsafe fn notify_proxy_changed() {
    InternetSetOptionW(null_mut(), INTERNET_OPTION_SETTINGS_CHANGED, null_mut(), 0);
    InternetSetOptionW(null_mut(), INTERNET_OPTION_REFRESH, null_mut(), 0);
}
unsafe fn set_proxy(ip: &str, port: u16) {
    reg_set_dword(INTERNET_SETTINGS, "ProxyEnable", 1);
    reg_set_string(INTERNET_SETTINGS, "ProxyServer", &format!("{}:{}", ip, port));
    notify_proxy_changed();
}
unsafe fn disable_proxy() {
    reg_set_dword(INTERNET_SETTINGS, "ProxyEnable", 0);
    notify_proxy_changed();
}
unsafe fn current_proxy() -> (bool, String) {
    (
        reg_get_dword(INTERNET_SETTINGS, "ProxyEnable").unwrap_or(0) != 0,
        reg_get_string(INTERNET_SETTINGS, "ProxyServer").unwrap_or_default(),
    )
}

// ---------- Autostart ----------
fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}
unsafe fn autostart_on() -> bool {
    reg_get_string(RUN_KEY, "ProxySwitch").is_some()
}
unsafe fn set_autostart(on: bool) {
    if on {
        reg_set_string(RUN_KEY, "ProxySwitch", &format!("\"{}\" --minimized", exe_path()));
    } else {
        reg_delete(RUN_KEY, "ProxySwitch");
    }
}

// ---------- Network ----------
unsafe fn current_ssid() -> String {
    let mut negotiated = 0u32;
    let mut handle: HANDLE = null_mut();
    if WlanOpenHandle(2, null_mut(), &mut negotiated, &mut handle) != ERROR_SUCCESS {
        return String::new();
    }
    let mut ssid = String::new();
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(handle, null_mut(), &mut list) == ERROR_SUCCESS && !list.is_null() {
        let count = (*list).dwNumberOfItems as usize;
        for i in 0..count {
            let info = &(*list).InterfaceInfo[i];
            if info.isState != wlan_interface_state_connected {
                continue;
            }
            let mut size = 0u32;
            let mut data: *mut std::ffi::c_void = null_mut();
            let r = WlanQueryInterface(
                handle,
                &info.InterfaceGuid,
                wlan_intf_opcode_current_connection,
                null_mut(),
                &mut size,
                &mut data,
                null_mut(),
            );
            if r == ERROR_SUCCESS && !data.is_null() {
                let attr = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                let dot11 = &attr.wlanAssociationAttributes.dot11Ssid;
                let len = (dot11.uSSIDLength as usize).min(32);
                // 优先用配置文件名（Windows 列表里显示的名字），
                // 广播 SSID 可能与之不同，如 ams-osram vs ams-OSRAM corp. WiFi
                ssid = from_wide(&attr.strProfileName);
                if ssid.is_empty() {
                    ssid = String::from_utf8_lossy(&dot11.ucSSID[..len]).into_owned();
                }
                WlanFreeMemory(data);
                break;
            }
        }
        WlanFreeMemory(list as *mut std::ffi::c_void);
    }
    WlanCloseHandle(handle, null_mut());
    ssid
}

unsafe fn wifi_interface_index() -> Option<u32> {
    let mut negotiated = 0u32;
    let mut handle: HANDLE = null_mut();
    if WlanOpenHandle(2, null_mut(), &mut negotiated, &mut handle) != ERROR_SUCCESS {
        return None;
    }
    let mut result = None;
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(handle, null_mut(), &mut list) == ERROR_SUCCESS && !list.is_null() {
        for i in 0..(*list).dwNumberOfItems as usize {
            let info = &(*list).InterfaceInfo[i];
            if info.isState != wlan_interface_state_connected {
                continue;
            }
            let mut luid: NET_LUID_LH = std::mem::zeroed();
            if ConvertInterfaceGuidToLuid(&info.InterfaceGuid, &mut luid) == ERROR_SUCCESS {
                let mut index = 0u32;
                if ConvertInterfaceLuidToIndex(&luid, &mut index) == ERROR_SUCCESS {
                    result = Some(index);
                }
            }
            break;
        }
        WlanFreeMemory(list as *mut std::ffi::c_void);
    }
    WlanCloseHandle(handle, null_mut());
    result
}

unsafe fn gateway_candidates() -> Vec<String> {
    let mut size = 0u32;
    GetIpForwardTable(null_mut(), &mut size, 0);
    if size == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size as usize];
    let table = buf.as_mut_ptr() as *mut MIB_IPFORWARDTABLE;
    if GetIpForwardTable(table, &mut size, 0) != ERROR_SUCCESS {
        return Vec::new();
    }
    let count = (*table).dwNumEntries as usize;
    let rows = std::slice::from_raw_parts((*table).table.as_ptr(), count);
    let wifi_index = wifi_interface_index();
    let mut routes: Vec<(u32, u32, String)> = rows
        .iter()
        .filter(|r| r.dwForwardDest == 0 && r.dwForwardMask == 0 && r.dwForwardNextHop != 0)
        .map(|r| {
            // WiFi 网卡的网关优先（连手机热点时那就是手机 IP），其次按 metric
            let wifi_rank = if Some(r.dwForwardIfIndex) == wifi_index { 0 } else { 1 };
            (
                wifi_rank,
                r.dwForwardMetric1,
                Ipv4Addr::from(r.dwForwardNextHop.to_le_bytes()).to_string(),
            )
        })
        .collect();
    routes.sort();
    let routes: Vec<(u32, String)> = routes.into_iter().map(|(_, m, ip)| (m, ip)).collect();
    let mut out: Vec<String> = Vec::new();
    for (_, ip) in routes {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

fn parse_ip_port(ip: &str, port: &str) -> Option<(String, u16)> {
    let ip = ip.trim();
    ip.parse::<IpAddr>().ok()?;
    let port: u16 = port.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    Some((ip.to_string(), port))
}
fn test_port(ip: &str, port: u16, timeout_ms: u64) -> bool {
    let addr: SocketAddr = match format!("{}:{}", ip, port).parse() {
        Ok(a) => a,
        Err(_) => return false,
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms)).is_ok()
}

// ---------- App state ----------
struct App {
    hwnd: HWND,
    settings_hwnd: HWND,
    settings_status: HWND,
    sub_company: HWND,
    sub_phone: HWND,
    status: HWND,
    wifi: HWND,
    company_ip: HWND,
    company_port: HWND,
    phone_ip: HWND,
    phone_port: HWND,
    chk_auto: HWND,
    chk_boot: HWND,
    btn_company: HWND,
    btn_phone: HWND,
    switching: bool,
    pending_target: usize,
    prev_ssid: String,
    scale: f32,
    config: Config,
    last_ssid: Option<String>,
    phone_pending: bool,
    silent_return: bool,
    manual_hold: bool,
    gp_was_connected: Option<bool>,
    gp_disconnected_at: Option<Instant>,
    gp_grace_until: Option<Instant>,
    first_auto: bool,
    really_exit: bool,
    tray_hint_shown: bool,
}
static mut APP: Option<App> = None;
fn app() -> &'static mut App {
    unsafe { APP.as_mut().expect("app not initialized") }
}
fn s(v: i32) -> i32 {
    (v as f32 * app().scale).round() as i32
}

unsafe fn get_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    from_wide(&buf)
}
unsafe fn set_text(hwnd: HWND, text: &str) {
    SetWindowTextW(hwnd, wide(text).as_ptr());
}
unsafe fn is_checked(hwnd: HWND) -> bool {
    SendMessageW(hwnd, BM_GETCHECK, 0, 0) == 1
}
unsafe fn set_checked(hwnd: HWND, on: bool) {
    SendMessageW(hwnd, BM_SETCHECK, if on { 1 } else { 0 }, 0);
}
unsafe fn msgbox(text: &str, flags: MESSAGEBOX_STYLE) -> i32 {
    MessageBoxW(app().hwnd, wide(text).as_ptr(), wide("代理切换").as_ptr(), flags)
}

unsafe fn sync_config_from_ui() {
    let a = app();
    a.config.company_ip = get_text(a.company_ip);
    a.config.company_port = get_text(a.company_port);
    a.config.phone_ip = get_text(a.phone_ip);
    a.config.phone_port = get_text(a.phone_port);
    a.config.auto_switch = is_checked(a.chk_auto);
}

unsafe fn refresh_status(note: &str) {
    let ssid = current_ssid();
    let a = app();
    set_text(
        a.wifi,
        &if ssid.is_empty() {
            "当前 WiFi：未连接".to_string()
        } else {
            format!("当前 WiFi：{}", ssid)
        },
    );
    let (enabled, server) = current_proxy();
    let mut text = format!(
        "当前代理：{}\r\n地址：{}",
        if enabled { "已启用" } else { "已关闭" },
        if server.is_empty() { "（未设置）" } else { &server }
    );
    if !note.is_empty() {
        text.push_str("\r\n");
        text.push_str(note);
    }
    set_text(a.status, &text);
    if !a.settings_status.is_null() {
        set_text(a.settings_status, &text);
    }
    if !a.sub_company.is_null() {
        set_text(a.sub_company, &format!("公司代理 {}:{}", get_text(a.company_ip), get_text(a.company_port)));
        let pip = get_text(a.phone_ip);
        let pport = get_text(a.phone_port);
        set_text(
            a.sub_phone,
            &if pip.is_empty() || pport.is_empty() {
                "手机代理（在设置里填 IP 和端口）".to_string()
            } else {
                format!("手机代理 {}:{}", pip, pport)
            },
        );
    }
}

unsafe fn show_settings() {
    let a = app();
    set_checked(a.chk_boot, autostart_on());
    ShowWindow(a.settings_hwnd, SW_SHOW);
    EnableWindow(a.hwnd, 0);
    SetForegroundWindow(a.settings_hwnd);
    refresh_status("");
}
unsafe fn hide_settings() {
    sync_config_from_ui();
    app().config.save();
    ShowWindow(app().settings_hwnd, SW_HIDE);
    EnableWindow(app().hwnd, 1);
    SetForegroundWindow(app().hwnd);
    refresh_status("");
}

// ---------- Tray ----------
unsafe fn tray_data() -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = app().hwnd;
    nid.uID = 1;
    nid
}
unsafe fn tray_add(icon: HICON) {
    let mut nid = tray_data();
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = icon;
    let tip = wide("代理切换 Proxy Switch");
    nid.szTip[..tip.len().min(128)].copy_from_slice(&tip[..tip.len().min(128)]);
    Shell_NotifyIconW(NIM_ADD, &mut nid);
}
unsafe fn tray_remove() {
    let mut nid = tray_data();
    Shell_NotifyIconW(NIM_DELETE, &mut nid);
}
unsafe fn balloon(title: &str, text: &str) {
    let mut nid = tray_data();
    nid.uFlags = NIF_INFO;
    let t = wide(text);
    nid.szInfo[..t.len().min(256)].copy_from_slice(&t[..t.len().min(256)]);
    let ti = wide(title);
    nid.szInfoTitle[..ti.len().min(64)].copy_from_slice(&ti[..ti.len().min(64)]);
    nid.dwInfoFlags = NIIF_INFO;
    Shell_NotifyIconW(NIM_MODIFY, &mut nid);
}
unsafe fn make_icon() -> HICON {
    // 32x32 orange disc with white centre, drawn as BGRA bits.
    let size = 32i32;
    let mut pixels = vec![0u32; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            let dx = x - 15;
            let dy = y - 15;
            let d2 = dx * dx + dy * dy;
            pixels[(y * size + x) as usize] = if d2 <= 36 {
                0xFFFFFFFF
            } else if d2 <= 225 {
                0xFF0051FF // BGRA: A=FF B=00 G=51 R=FF -> orange #FF5100
            } else {
                0
            };
        }
    }
    let color = CreateBitmap(size, size, 1, 32, pixels.as_ptr() as *const std::ffi::c_void);
    let mask = CreateBitmap(size, size, 1, 1, null());
    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&info);
    DeleteObject(color);
    DeleteObject(mask);
    icon
}
unsafe fn show_window() {
    let a = app();
    ShowWindow(a.hwnd, SW_SHOW);
    ShowWindow(a.hwnd, SW_RESTORE);
    SetForegroundWindow(a.hwnd);
    refresh_status("");
}
unsafe fn hide_to_tray() {
    ShowWindow(app().hwnd, SW_HIDE);
    if !app().tray_hint_shown {
        app().tray_hint_shown = true;
        balloon("代理切换", "已收进托盘，还在按 WiFi 自动切换。右键图标可退出。");
    }
}
unsafe fn show_tray_menu() {
    let menu = CreatePopupMenu();
    let add = |id: usize, text: &str, flags: MENU_ITEM_FLAGS| {
        AppendMenuW(menu, flags, id, wide(text).as_ptr());
    };
    add(IDM_OPEN, "打开窗口", MF_STRING);
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    add(IDM_COMPANY, "切到公司代理", MF_STRING);
    add(IDM_PHONE, "切到手机代理", MF_STRING);
    add(IDM_OFF, "公司默认配置", MF_STRING);
    add(IDM_SETTINGS, "设置", MF_STRING);
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    add(
        IDM_BOOT,
        "开机自启",
        if autostart_on() { MF_STRING | MF_CHECKED } else { MF_STRING },
    );
    add(IDM_EXIT, "退出", MF_STRING);
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(app().hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        app().hwnd,
        null(),
    );
    DestroyMenu(menu);
    handle_command(cmd as usize);
}

// ---------- Actions ----------
unsafe fn gp_connected() -> bool {
    // GlobalProtect 连通时，其虚拟网卡（PANGP）处于启用状态并有 IPv4 地址
    let mut size: u32 = 16384;
    let mut buf = vec![0u8; size as usize];
    let mut rc = GetAdaptersAddresses(
        2, // AF_INET
        0,
        null_mut(),
        buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
        &mut size,
    );
    if rc == ERROR_BUFFER_OVERFLOW {
        buf = vec![0u8; size as usize];
        rc = GetAdaptersAddresses(
            2,
            0,
            null_mut(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut size,
        );
    }
    if rc != ERROR_SUCCESS {
        log_line(&format!("gp check: GetAdaptersAddresses rc={}", rc));
        return false;
    }
    let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !cur.is_null() {
        let a = &*cur;
        let name = from_wide_ptr(a.FriendlyName);
        let desc = from_wide_ptr(a.Description);
        let hay = format!("{} {}", name, desc).to_lowercase();
        if hay.contains("pangp") || hay.contains("globalprotect") || hay.contains("palo alto") {
            let up = a.OperStatus == windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
            let has_ip = !a.FirstUnicastAddress.is_null();
            let connected = up && has_ip;
            static mut LAST_GP: Option<bool> = None;
            if LAST_GP != Some(connected) {
                LAST_GP = Some(connected);
                log_line(&format!(
                    "gp adapter name={} desc={} up={} has_ip={}",
                    name, desc, up, has_ip
                ));
            }
            if connected {
                return true;
            }
        }
        cur = a.Next;
    }
    false
}
fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    unsafe {
        while *p.add(len) != 0 && len < 512 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}
unsafe fn arm_return_timer() -> u64 {
    // 以 GlobalProtect 断开时刻为起点，55 分钟后自动切回公司配置
    // （它 60 分钟自动重连，提前 5 分钟回去）。断开时刻未知时从现在算。
    let total = Duration::from_secs(55 * 60);
    let remaining = match app().gp_disconnected_at {
        Some(t) => total.saturating_sub(t.elapsed()),
        None => total,
    };
    let ms = (remaining.as_millis() as u32).max(1000);
    SetTimer(app().hwnd, TIMER_RETURN, ms, None);
    let mins = (remaining.as_secs() + 59) / 60;
    log_line(&format!("return timer armed {}min", mins));
    mins
}
unsafe fn check_gp_transition() {
    // WiFi 切换期间及切换后 10 秒内，GlobalProtect 隧道会抖动，
    // 这期间不做状态判断，避免误报、误记断开时刻
    if app().switching {
        return;
    }
    if let Some(until) = app().gp_grace_until {
        if Instant::now() < until {
            return;
        }
        app().gp_grace_until = None;
        // 宽限期结束，以当前状态为基准重新记录，不算作一次断开/重连
        app().gp_was_connected = Some(gp_connected());
        return;
    }
    let connected = gp_connected();
    let a = app();
    if a.gp_was_connected == Some(true) && !connected {
        a.gp_disconnected_at = Some(Instant::now());
        log_line("gp disconnected, 55min return clock starts");
        // 已经在手机网络上时，断开即开始回切计时
        if eq_norm(&current_ssid(), &a.config.phone_ssid.clone()) {
            arm_return_timer();
        }
    }
    if connected {
        a.gp_disconnected_at = None;
    }
    a.gp_was_connected = Some(connected);
}
unsafe fn cancel_return_timer() {
    KillTimer(app().hwnd, TIMER_RETURN);
}
unsafe fn switch_company() {
    sync_config_from_ui();
    let a = app();
    match parse_ip_port(&a.config.company_ip.clone(), &a.config.company_port.clone()) {
        Some((ip, port)) => {
            a.config.save();
            set_proxy(&ip, port);
            cancel_return_timer();
            refresh_status("已切到公司默认配置。");
        }
        None => {
            show_settings();
        }
    }
}
unsafe fn switch_phone(manual: bool) {
    sync_config_from_ui();
    let a = app();
    let parsed = parse_ip_port(&a.config.phone_ip.clone(), &a.config.phone_port.clone());
    let (ip, port) = match parsed {
        Some(v) => v,
        None => {
            if manual {
                show_settings();
            }
            return;
        }
    };
    if !test_port(&ip, port, 2000) {
        if manual {
            let ans = msgbox(
                &format!("连不上 {}:{}，切换后可能上不了网。还要切换吗？", ip, port),
                MB_YESNO | MB_ICONWARNING,
            );
            if ans != IDYES {
                return;
            }
        } else {
            return;
        }
    }
    app().phone_pending = false;
    app().config.save();
    set_proxy(&ip, port);
    arm_return_timer();
    refresh_status("已切到手机代理。");
}
unsafe fn detect_phone_ip() -> Vec<String> {
    let candidates = gateway_candidates();
    if let Some(first) = candidates.first() {
        set_text(app().phone_ip, first);
    }
    candidates
}
unsafe fn handle_command(id: usize) {
    match id {
        ID_BTN_COMPANY | IDM_COMPANY => start_wifi_switch(0),
        ID_BTN_PHONE | IDM_PHONE => {
            if id == IDM_PHONE {
                show_window();
            }
            start_wifi_switch(1);
        }
        ID_BTN_DETECT => {
            let candidates = detect_phone_ip();
            if candidates.is_empty() {
                refresh_status("没检测到网关，请确认已连上手机热点或 USB 共享网络。");
            } else if candidates.len() > 1 {
                refresh_status(&format!(
                    "检测到多个网关（{}），已填 WiFi 那个，不对就手动改。",
                    candidates.join("、")
                ));
            } else {
                refresh_status(&format!("已填入网关 IP：{}", candidates[0]));
            }
        }
        ID_BTN_DETECT_ROUTER => {
            let candidates = gateway_candidates();
            match candidates.first() {
                None => refresh_status("没检测到网关，请确认已连上家里 WiFi。"),
                Some(gw) => {
                    refresh_status(&format!("正在检测路由器 {} 的代理端口…", gw));
                    let ports: [(u16, &str); 10] = [
                        (7890, "OpenClash 混合代理"),
                        (7891, "Clash"),
                        (1080, "SOCKS5"),
                        (10808, "v2rayN"),
                        (10809, "v2rayN"),
                        (20171, "sing-box"),
                        (8080, "HTTP 代理"),
                        (3128, "Squid"),
                        (6152, "代理"),
                        (8888, "HTTP 代理"),
                    ];
                    let mut open: Vec<String> = Vec::new();
                    for (port, name) in ports {
                        if test_port(gw, port, 300) {
                            open.push(format!("{}（{}）", port, name));
                        }
                    }
                    if open.is_empty() {
                        refresh_status(&format!(
                            "路由器 {} 常见代理端口都没开，OpenClash 可能没运行或端口改过。",
                            gw
                        ));
                    } else {
                        refresh_status(&format!(
                            "路由器 {} 开放的代理端口：{}",
                            gw,
                            open.join("、")
                        ));
                    }
                }
            }
        }
        ID_BTN_TEST => {
            sync_config_from_ui();
            let a = app();
            match parse_ip_port(&a.config.phone_ip.clone(), &a.config.phone_port.clone()) {
                Some((ip, port)) => {
                    if test_port(&ip, port, 2000) {
                        refresh_status(&format!("手机代理 {}:{} 可以连通。", ip, port));
                    } else {
                        refresh_status(&format!(
                            "连不上 {}:{}，检查手机代理 App 是否开着、端口对不对、是否同一网络。",
                            ip, port
                        ));
                    }
                }
                None => {
                    msgbox("先填手机 IP 和端口，格式要对。", MB_OK | MB_ICONWARNING);
                }
            }
        }
        ID_BTN_OFF | IDM_OFF => {
            // 手动点「公司默认配置」：代理切回公司默认（127.0.0.1:7879），不再是关闭代理
            // 并保持手动状态，自动切换不再抢回去，直到 WiFi 变化或手动切手机
            app().manual_hold = true;
            switch_company();
            refresh_status("已切到公司默认配置（手动保持，自动切换已暂停）。");
        }
        ID_CHK_AUTO => {
            sync_config_from_ui();
            app().config.save();
            if app().config.auto_switch {
                auto_switch(true);
            }
        }
        ID_CHK_BOOT => {
            let on = is_checked(app().chk_boot);
            set_autostart(on);
            refresh_status(if on {
                "已开启开机自启，登录后自动在托盘运行。"
            } else {
                "已取消开机自启。"
            });
        }
        ID_BTN_SETTINGS | IDM_SETTINGS => {
            show_window();
            show_settings();
        }
        ID_BTN_CLOSE_SETTINGS => hide_settings(),
        IDM_OPEN => show_window(),
        IDM_BOOT => {
            let on = !autostart_on();
            set_autostart(on);
            set_checked(app().chk_boot, on);
        }
        IDM_EXIT => {
            sync_config_from_ui();
            app().config.save();
            app().really_exit = true;
            DestroyWindow(app().hwnd);
        }
        _ => {}
    }
}


// ---------- 手动切换：先切 WiFi，再切代理 ----------
// 结果码：0 成功，1 没找到目标网络，2 连接失败已退回，3 连接失败且没退回
unsafe fn wifi_guid(handle: HANDLE) -> Option<GUID> {
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(handle, null_mut(), &mut list) != ERROR_SUCCESS || list.is_null() {
        return None;
    }
    let count = (*list).dwNumberOfItems as usize;
    let mut guid = None;
    for i in 0..count {
        let info = &(*list).InterfaceInfo[i];
        if guid.is_none() {
            guid = Some(info.InterfaceGuid);
        }
        if info.isState == wlan_interface_state_connected {
            guid = Some(info.InterfaceGuid);
            break;
        }
    }
    WlanFreeMemory(list as *mut std::ffi::c_void);
    guid
}
unsafe fn available_ssids(handle: HANDLE, guid: &GUID) -> Vec<(String, String)> {
    let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
    if WlanGetAvailableNetworkList(handle, guid, 0, null_mut(), &mut list) != ERROR_SUCCESS
        || list.is_null()
    {
        return Vec::new();
    }
    let count = (*list).dwNumberOfItems as usize;
    let networks = std::slice::from_raw_parts((*list).Network.as_ptr(), count);
    let mut out: Vec<(String, String)> = Vec::new();
    for n in networks {
        let len = (n.dot11Ssid.uSSIDLength as usize).min(32);
        let ssid = String::from_utf8_lossy(&n.dot11Ssid.ucSSID[..len]).into_owned();
        let profile = from_wide(&n.strProfileName);
        if !ssid.is_empty() && !out.iter().any(|(s, _)| s == &ssid) {
            out.push((ssid, profile));
        }
    }
    WlanFreeMemory(list as *mut std::ffi::c_void);
    out
}
unsafe fn connect_profile(handle: HANDLE, guid: &GUID, profile: &str) -> u32 {
    let profile_w = wide(profile);
    let params = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: profile_w.as_ptr(),
        pDot11Ssid: null_mut(),
        pDesiredBssidList: null_mut(),
        dot11BssType: dot11_BSS_type_any,
        dwFlags: 0,
    };
    WlanConnect(handle, guid, &params, null_mut())
}
fn wait_for_ssid(target: &str, tries: u32) -> bool {
    for _ in 0..tries {
        if eq_norm(&(unsafe { current_ssid() }), target) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    eq_norm(&(unsafe { current_ssid() }), target)
}
fn wifi_switch_thread(
    hwnd: isize,
    target: String,
    company_ssid: String,
    phone_ssid: String,
    prev_ssid: String,
) {
    let (code, flags) = unsafe {
        let mut negotiated = 0u32;
        let mut handle: HANDLE = null_mut();
        if WlanOpenHandle(2, null_mut(), &mut negotiated, &mut handle) != ERROR_SUCCESS {
            (3usize, 0isize)
        } else {
            let result = match wifi_guid(handle) {
                None => (3usize, 0isize),
                Some(guid) => {
                    // 先扫描，确认目标网络在附近再动手，找不到就什么都不改
                    WlanScan(handle, &guid, null(), null(), null_mut());
                    let mut found: Vec<(String, String)> = Vec::new();
                    for i in 0..24 {
                        std::thread::sleep(Duration::from_millis(500));
                        if i == 8 || i == 16 {
                            // 扫描结果可能不全，中途重新触发扫描
                            WlanScan(handle, &guid, null(), null(), null_mut());
                        }
                        found = available_ssids(handle, &guid);
                        if found
                            .iter()
                            .any(|(s, p)| eq_norm(s, &target) || eq_norm(p, &target))
                        {
                            break;
                        }
                    }
                    log_line(&format!(
                        "scan target={} found={:?}",
                        target,
                        found
                            .iter()
                            .map(|(s, p)| format!("{}|profile:{}", s, p))
                            .collect::<Vec<_>>()
                    ));
                    let profile_of = |ssid: &str| -> String {
                        found
                            .iter()
                            .find(|(s, p)| eq_norm(s, ssid) || eq_norm(p, ssid))
                            .map(|(_, p)| if p.is_empty() { ssid.to_string() } else { p.clone() })
                            .unwrap_or_else(|| ssid.to_string())
                    };
                    let present = |ssid: &str| -> bool {
                        found
                            .iter()
                            .any(|(s, p)| eq_norm(s, ssid) || eq_norm(p, ssid))
                    };
                    let mut flags = 0isize;
                    if present(&company_ssid) {
                        flags |= 1;
                    }
                    if present(&phone_ssid) {
                        flags |= 2;
                    }
                    if !present(&target) {
                        (1usize, flags)
                    } else {
                        let profile = profile_of(&target);
                        let rc = connect_profile(handle, &guid, &profile);
                        log_line(&format!("connect profile={} rc={}", profile, rc));
                        if rc == ERROR_SUCCESS && wait_for_ssid(&target, 30) {
                            (0usize, flags)
                        } else {
                            log_line(&format!(
                                "connect failed, current={} prev={}",
                                current_ssid(),
                                prev_ssid
                            ));
                            if !prev_ssid.is_empty()
                                && !eq_norm(&prev_ssid, &target)
                                && connect_profile(handle, &guid, &profile_of(&prev_ssid))
                                    == ERROR_SUCCESS
                                && wait_for_ssid(&prev_ssid, 20)
                            {
                                (2usize, flags)
                            } else {
                                (3usize, flags)
                            }
                        }
                    }
                }
            };
            WlanCloseHandle(handle, null_mut());
            result
        }
    };
    unsafe {
        PostMessageW(hwnd as HWND, WM_WIFI_RESULT, code, flags);
    }
}
unsafe fn start_wifi_switch(target: usize) {
    if app().switching {
        return;
    }
    if target == 1 {
        app().manual_hold = false;
    }
    if target == 1 && gp_connected() {
        log_line("phone switch blocked: GlobalProtect connected");
        show_window();
        refresh_status("未切换：GlobalProtect 还连着。");
        msgbox(
            "GlobalProtect 还连着，现在切到手机热点流量还是走公司网关。\n请先在 GlobalProtect 里点「中断连接」（允许断开 1 小时），再点切换到手机网络。",
            MB_OK | MB_ICONWARNING,
        );
        return;
    }
    sync_config_from_ui();
    let a = app();
    // 代理配置先校验，缺了先去设置里填，不动 WiFi
    let valid = if target == 0 {
        parse_ip_port(&a.config.company_ip.clone(), &a.config.company_port.clone()).is_some()
    } else {
        // 手机 IP 可以自动检测，端口必须先填
        a.config.phone_port.trim().parse::<u16>().map(|p| p != 0).unwrap_or(false)
    };
    if !valid {
        show_settings();
        return;
    }
    let target_ssid = if target == 0 {
        a.config.company_ssid.clone()
    } else {
        a.config.phone_ssid.clone()
    };
    let current = current_ssid();
    log_line(&format!(
        "click target={} current_ssid={}",
        target_ssid, current
    ));
    if eq_norm(&current, &target_ssid) {
        // 已经在这个 WiFi 上，只切代理
        if target == 0 {
            switch_company();
        } else {
            detect_phone_ip();
            switch_phone(true);
        }
        return;
    }
    a.switching = true;
    a.pending_target = target;
    a.prev_ssid = current.clone();
    EnableWindow(a.btn_company, 0);
    EnableWindow(a.btn_phone, 0);
    refresh_status(&format!("正在查找并连接 WiFi「{}」…", target_ssid));
    let hwnd = a.hwnd as isize;
    let company_ssid = a.config.company_ssid.clone();
    let phone_ssid = a.config.phone_ssid.clone();
    std::thread::spawn(move || {
        wifi_switch_thread(hwnd, target_ssid, company_ssid, phone_ssid, current);
    });
}
unsafe fn handle_wifi_result(code: usize, flags: isize) {
    log_line(&format!("wifi result code={} flags={}", code, flags));
    let a = app();
    a.switching = false;
    EnableWindow(a.btn_company, 1);
    EnableWindow(a.btn_phone, 1);
    let target = a.pending_target;
    let target_ssid = if target == 0 {
        a.config.company_ssid.clone()
    } else {
        a.config.phone_ssid.clone()
    };
    let prev = a.prev_ssid.clone();
    if code == 0 {
        a.gp_grace_until = Some(Instant::now() + Duration::from_secs(10));
    }
    if code != 1 {
        a.silent_return = false;
    }
    match code {
        0 => {
            a.last_ssid = Some(target_ssid.clone());
            if target == 0 {
                switch_company();
            } else {
                detect_phone_ip();
                sync_config_from_ui();
                match parse_ip_port(
                    &app().config.phone_ip.clone(),
                    &app().config.phone_port.clone(),
                ) {
                    Some((ip, port)) if test_port(&ip, port, 2000) => {
                        app().phone_pending = false;
                        app().config.save();
                        set_proxy(&ip, port);
                        arm_return_timer();
                        refresh_status("已切到手机网络。");
                    }
                    Some((ip, port)) => {
                        // WiFi 刚连上时 IP/网关可能还没就绪，先不报错，
                        // 后台每 5 秒重试，通了自动切代理
                        app().phone_pending = true;
                        refresh_status(&format!(
                            "已连上「{}」，等待手机代理 {}:{} 就绪，通了自动切换。",
                            target_ssid, ip, port
                        ));
                    }
                    None => show_settings(),
                }
            }
        }
        1 => {
            // 没找到目标网络：WiFi 和代理都没动
            if app().silent_return {
                // 55 分钟自动回切但不在公司附近（比如在家）：安静放弃，不弹窗
                app().silent_return = false;
                refresh_status("附近没有公司 WiFi，保持当前网络不变。");
                balloon("代理切换", "附近没有公司 WiFi，保持当前网络不变。");
                return;
            }
            refresh_status(&format!("未切换：附近没找到「{}」。", target_ssid));
            show_window();
            let text = if flags == 0 {
                format!(
                    "公司 WiFi「{}」和手机热点「{}」都不在附近，没法切换。\n当前网络和代理保持不变。",
                    app().config.company_ssid, app().config.phone_ssid
                )
            } else if target == 1 {
                format!(
                    "没找到手机热点「{}」，请先打开手机热点。\n当前网络和代理保持不变。",
                    target_ssid
                )
            } else {
                format!(
                    "没找到公司 WiFi「{}」，不在公司网络范围内。\n当前网络和代理保持不变。",
                    target_ssid
                )
            };
            msgbox(&text, MB_OK | MB_ICONWARNING);
        }
        2 => {
            a.last_ssid = Some(prev.clone());
            refresh_status(&format!("连接「{}」失败，已退回「{}」。", target_ssid, prev));
            show_window();
            msgbox(
                &format!(
                    "连接「{}」失败，已退回原来的 WiFi「{}」。\n代理保持不变。",
                    target_ssid, prev
                ),
                MB_OK | MB_ICONWARNING,
            );
        }
        _ => {
            refresh_status(&format!("连接「{}」失败。", target_ssid));
            show_window();
            msgbox(
                &format!(
                    "连接「{}」失败，也没能自动退回，请手动连回 WiFi。\n代理保持不变。",
                    target_ssid
                ),
                MB_OK | MB_ICONWARNING,
            );
        }
    }
}

// ---------- Auto switch by SSID ----------
unsafe fn auto_switch(force: bool) {
    if app().switching {
        return;
    }
    let ssid = current_ssid();
    let a = app();
    let changed = a.last_ssid.as_deref() != Some(ssid.as_str());
    if changed {
        a.manual_hold = false;
    }
    let on_phone = eq_norm(&ssid, &a.config.phone_ssid);
    if !changed && !force && !a.phone_pending && !on_phone {
        return;
    }
    a.last_ssid = Some(ssid.clone());
    // 家里等其他 WiFi：完全不管，代理不动，55 分钟回切计时也取消
    if !ssid.is_empty()
        && !eq_norm(&ssid, &a.config.company_ssid)
        && !eq_norm(&ssid, &a.config.phone_ssid)
    {
        cancel_return_timer();
    }
    if !is_checked(a.chk_auto) {
        if changed || force {
            refresh_status("");
        }
        return;
    }
    if eq_norm(&ssid, &a.config.company_ssid) {
        a.phone_pending = false;
        sync_config_from_ui();
        if let Some((ip, port)) =
            parse_ip_port(&app().config.company_ip.clone(), &app().config.company_port.clone())
        {
            set_proxy(&ip, port);
            refresh_status("检测到公司 WiFi，已自动切到公司代理。");
            if IsWindowVisible(app().hwnd) == 0 && !app().first_auto {
                balloon("代理切换", &format!("公司 WiFi，已切到公司代理 {}:{}", ip, port));
            }
        }
    } else if eq_norm(&ssid, &a.config.phone_ssid) {
        let in_grace = app()
            .gp_grace_until
            .map(|until| Instant::now() < until)
            .unwrap_or(false);
        if !in_grace && gp_connected() {
            // GlobalProtect 连着（或重连了）：代理不许留在手机配置，切回公司
            app().phone_pending = true;
            sync_config_from_ui();
            let company = format!(
                "{}:{}",
                app().config.company_ip.trim(),
                app().config.company_port.trim()
            );
            let (_, server) = current_proxy();
            if server != company {
                if let Some((ip, port)) = parse_ip_port(
                    &app().config.company_ip.clone(),
                    &app().config.company_port.clone(),
                ) {
                    set_proxy(&ip, port);
                    refresh_status("GlobalProtect 已连接，代理已切回公司配置。");
                    balloon("代理切换", "GlobalProtect 已连接，代理切回公司配置。");
                }
            } else if changed || force {
                refresh_status("GlobalProtect 还连着，代理保持公司配置。");
            }
            return;
        }
        if app().manual_hold {
            // 用户手动切了公司默认配置，保持不动
            return;
        }
        detect_phone_ip();
        sync_config_from_ui();
        let parsed = parse_ip_port(&app().config.phone_ip.clone(), &app().config.phone_port.clone());
        match parsed {
            None => {
                app().phone_pending = true;
                refresh_status("检测到手机热点，已填入手机 IP；填上端口后会自动切换。");
            }
            Some((ip, port)) => {
                let (_, server) = current_proxy();
                if !changed && !force && server == format!("{}:{}", ip, port) {
                    app().phone_pending = false;
                    return;
                }
                if test_port(&ip, port, 800) {
                    app().phone_pending = false;
                    app().config.save();
                    set_proxy(&ip, port);
                    arm_return_timer();
                    refresh_status("检测到手机热点，已自动切到手机代理。");
                    if IsWindowVisible(app().hwnd) == 0 && !app().first_auto {
                        balloon(
                            "代理切换",
                            &format!("手机热点{}，已切到手机代理 {}:{}", ssid, ip, port),
                        );
                    }
                } else {
                    app().phone_pending = true;
                    if changed || force {
                        refresh_status("检测到手机热点，但手机代理暂时连不上，开好后会自动切换。");
                    }
                }
            }
        }
    } else {
        a.phone_pending = false;
        if changed || force {
            if ssid.is_empty() {
                refresh_status("");
            } else {
                refresh_status("当前 WiFi 不是公司网也不是手机热点，代理保持不变。");
            }
        }
    }
}

// ---------- Window ----------
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            handle_command((wparam & 0xFFFF) as usize);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_RETURN {
                KillTimer(hwnd, TIMER_RETURN);
                log_line("return timer fired, switching to company");
                balloon("代理切换", "自动切回公司配置。");
                app().silent_return = true;
                start_wifi_switch(0);
            } else if wparam == TIMER_STARTUP {
                KillTimer(hwnd, TIMER_STARTUP);
                check_gp_transition();
                refresh_status("");
                auto_switch(true);
                app().first_auto = false;
            } else {
                check_gp_transition();
                auto_switch(false);
            }
            0
        }
        WM_WIFI_RESULT => {
            handle_wifi_result(wparam, lparam);
            0
        }
        WM_SHOW_MAIN => {
            show_window();
            0
        }
        WM_TRAYICON => {
            match lparam as u32 {
                WM_LBUTTONDBLCLK => show_window(),
                WM_RBUTTONUP => show_tray_menu(),
                _ => {}
            }
            0
        }
        WM_SIZE => {
            if hwnd == app().hwnd && wparam as u32 == SIZE_MINIMIZED {
                hide_to_tray();
            }
            0
        }
        WM_CLOSE => {
            if hwnd == app().settings_hwnd {
                hide_settings();
                return 0;
            }
            sync_config_from_ui();
            app().config.save();
            if app().really_exit {
                DestroyWindow(hwnd);
            } else {
                hide_to_tray();
            }
            0
        }
        WM_DESTROY => {
            tray_remove();
            PostQuitMessage(0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hwnd != app().hwnd {
                EndPaint(hwnd, &ps);
                return 0;
            }
            let brush = CreateSolidBrush(ORANGE);
            let rect = RECT { left: s(28), top: s(82), right: s(72), bottom: s(85) };
            FillRect(hdc, &rect, brush);
            DeleteObject(brush);
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, INK);
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn create_control(
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    font: HFONT,
) -> HWND {
    create_control_in(app().hwnd, class, text, style, x, y, w, h, id, font)
}
#[allow(clippy::too_many_arguments)]
unsafe fn create_control_in(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    font: HFONT,
) -> HWND {
    let hwnd = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        s(x),
        s(y),
        s(w),
        s(h),
        parent,
        id as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
    hwnd
}

fn main() {
    unsafe {
        let minimized = std::env::args().any(|a| a == "--minimized");
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Single instance
        CreateMutexW(null(), 0, wide("Local\\ProxySwitchJason").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // 已经在托盘运行：把已有窗口叫到前面，而不是报错
            let existing = FindWindowW(wide("ProxySwitchWindow").as_ptr(), null());
            if !existing.is_null() {
                PostMessageW(existing, WM_SHOW_MAIN, 0, 0);
            }
            return;
        }

        let config = Config::load();
        let scale = GetDpiForSystem() as f32 / 96.0;
        APP = Some(App {
            hwnd: null_mut(),
            settings_hwnd: null_mut(),
            settings_status: null_mut(),
            sub_company: null_mut(),
            sub_phone: null_mut(),
            status: null_mut(),
            wifi: null_mut(),
            company_ip: null_mut(),
            company_port: null_mut(),
            phone_ip: null_mut(),
            phone_port: null_mut(),
            chk_auto: null_mut(),
            chk_boot: null_mut(),
            btn_company: null_mut(),
            btn_phone: null_mut(),
            switching: false,
            pending_target: 0,
            prev_ssid: String::new(),
            scale: if scale > 0.0 { scale } else { 1.0 },
            config,
            last_ssid: None,
            phone_pending: false,
            silent_return: false,
            manual_hold: false,
            gp_was_connected: None,
            gp_disconnected_at: None,
            gp_grace_until: None,
            first_auto: true,
            really_exit: false,
            tray_hint_shown: minimized,
        });

        // Migrate an autostart entry left by the PowerShell version.
        if let Some(existing) = reg_get_string(RUN_KEY, "ProxySwitch") {
            if !existing.contains(&exe_path()) {
                set_autostart(true);
            }
        }

        let hinstance = GetModuleHandleW(null());
        let icon = make_icon();
        let class_name = wide("ProxySwitchWindow");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetStockObject(WHITE_BRUSH) as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rect = RECT { left: 0, top: 0, right: s(440), bottom: s(440) };
        AdjustWindowRect(&mut rect, style, 0);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("代理切换 Proxy Switch").as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        app().hwnd = hwnd;

        let font = CreateFontW(
            -s(15), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0,
            wide("Microsoft YaHei UI").as_ptr(),
        );
        let font_bold = CreateFontW(
            -s(15), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0,
            wide("Microsoft YaHei UI").as_ptr(),
        );
        let font_title = CreateFontW(
            -s(24), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0,
            wide("Microsoft YaHei UI").as_ptr(),
        );
        let font_small = CreateFontW(
            -s(12), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0,
            wide("Microsoft YaHei UI").as_ptr(),
        );

        let font_big = CreateFontW(
            -s(19), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0,
            wide("Microsoft YaHei UI").as_ptr(),
        );
        let cfg = app().config.clone();

        // ---- 主窗口：只有两个切换按钮 + 设置入口 ----
        let label = |text: &str, x: i32, y: i32, w: i32, f: HFONT| {
            create_control("STATIC", text, 0, x, y, w, 28, 0, f)
        };
        create_control("STATIC", "代理切换", 0, 28, 16, 200, 40, 0, font_title);
        label("PROXY SWITCH", 28, 56, 200, font_small);
        app().wifi = create_control("STATIC", "", 2 /* SS_RIGHT */, 186, 30, 226, 26, ID_WIFI, font_small);
        app().status = create_control("STATIC", "", 0, 28, 100, 384, 76, ID_STATUS, font);

        app().btn_company = create_control("BUTTON", "切换到公司网络", BS_PUSHBUTTON as u32, 28, 192, 384, 62, ID_BTN_COMPANY, font_big);
        app().sub_company = create_control("STATIC", "", 1 /* SS_CENTER */, 28, 258, 384, 24, 0, font_small);
        app().btn_phone = create_control("BUTTON", "切换到手机网络", BS_PUSHBUTTON as u32, 28, 292, 384, 62, ID_BTN_PHONE, font_big);
        app().sub_phone = create_control("STATIC", "", 1 /* SS_CENTER */, 28, 358, 384, 24, 0, font_small);
        label("关窗口收进托盘，退出在托盘右键。 v2.7", 28, 398, 280, font_small);
        create_control("BUTTON", "设置", BS_PUSHBUTTON as u32, 332, 392, 80, 34, ID_BTN_SETTINGS, font);

        // ---- 设置弹窗：所有设置都收在这里 ----
        let settings_class = wide("ProxySwitchSettings");
        let swc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetStockObject(WHITE_BRUSH) as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: settings_class.as_ptr(),
        };
        RegisterClassW(&swc);
        let sstyle = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let mut srect = RECT { left: 0, top: 0, right: s(470), bottom: s(564) };
        AdjustWindowRect(&mut srect, sstyle, 0);
        let settings_hwnd = CreateWindowExW(
            0,
            settings_class.as_ptr(),
            wide("设置 Settings").as_ptr(),
            sstyle,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            srect.right - srect.left,
            srect.bottom - srect.top,
            hwnd,
            null_mut(),
            hinstance,
            null(),
        );
        app().settings_hwnd = settings_hwnd;
        let label_s = |text: &str, x: i32, y: i32, w: i32, f: HFONT| {
            create_control_in(settings_hwnd, "STATIC", text, 0, x, y, w, 28, 0, f)
        };
        let ctl_s = |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: usize, f: HFONT| {
            create_control_in(settings_hwnd, class, text, style, x, y, w, h, id, f)
        };

        label_s("公司代理  Company", 28, 24, 220, font_bold);
        label_s("IP 地址", 28, 54, 120, font_small);
        label_s("端口 Port", 300, 54, 120, font_small);
        app().company_ip = ctl_s("EDIT", &cfg.company_ip, WS_BORDER | ES_AUTOHSCROLL as u32, 28, 78, 250, 30, ID_COMPANY_IP, font);
        app().company_port = ctl_s("EDIT", &cfg.company_port, WS_BORDER | ES_AUTOHSCROLL as u32, 300, 78, 142, 30, ID_COMPANY_PORT, font);

        label_s("手机代理  Phone", 28, 132, 220, font_bold);
        ctl_s("BUTTON", "自动检测手机 IP", BS_PUSHBUTTON as u32, 292, 128, 150, 30, ID_BTN_DETECT, font_small);
        label_s("IP 地址（连上手机热点后点自动检测）", 28, 164, 280, font_small);
        label_s("端口 Port", 300, 164, 120, font_small);
        app().phone_ip = ctl_s("EDIT", &cfg.phone_ip, WS_BORDER | ES_AUTOHSCROLL as u32, 28, 188, 250, 30, ID_PHONE_IP, font);
        app().phone_port = ctl_s("EDIT", &cfg.phone_port, WS_BORDER | ES_AUTOHSCROLL as u32, 300, 188, 142, 30, ID_PHONE_PORT, font);

        ctl_s("BUTTON", "测试手机代理连通性", BS_PUSHBUTTON as u32, 28, 234, 200, 36, ID_BTN_TEST, font);
        ctl_s("BUTTON", "公司默认配置", BS_PUSHBUTTON as u32, 242, 234, 200, 36, ID_BTN_OFF, font);
        ctl_s("BUTTON", "检测路由器代理端口（家里 WiFi）", BS_PUSHBUTTON as u32, 28, 282, 414, 36, ID_BTN_DETECT_ROUTER, font);

        app().chk_auto = ctl_s(
            "BUTTON",
            "按 WiFi 自动切换（公司 WiFi 用公司代理，手机热点用手机代理）",
            BS_AUTOCHECKBOX as u32, 28, 330, 414, 30, ID_CHK_AUTO, font,
        );
        set_checked(app().chk_auto, cfg.auto_switch);
        app().chk_boot = ctl_s(
            "BUTTON",
            "开机自启（登录后自动在托盘运行，关窗口不退出）",
            BS_AUTOCHECKBOX as u32, 28, 362, 414, 30, ID_CHK_BOOT, font,
        );
        set_checked(app().chk_boot, autostart_on());
        app().settings_status = ctl_s("STATIC", "", 0, 28, 402, 414, 76, 0, font);
        ctl_s("BUTTON", "保存并关闭", BS_PUSHBUTTON as u32, 28, 490, 414, 42, ID_BTN_CLOSE_SETTINGS, font_bold);

        tray_add(icon);
        SetTimer(hwnd, TIMER_ID, 5000, None);
        // 先把窗口显示出来，状态刷新和自动切换（可能要测网络连通性）延后，
        // 不让它们挡住启动
        if !minimized {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        SetTimer(hwnd, TIMER_STARTUP, 50, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
