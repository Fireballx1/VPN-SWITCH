// 代理切换 Proxy Switch v3.0 (Rust / Win32, no GUI framework)
// 三模式：公司（本机公司代理）/ 代理（网关 IP:7890，手机热点或家里路由器）/ 直连（关代理）。
// 自动判定与网络探测全部在后台线程，界面线程只读缓存，避免卡顿。托盘常驻。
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
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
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
const ID_BTN_DIRECT: usize = 114;
const ID_COMPANY_SSID: usize = 115;
const ID_PHONE_SSID: usize = 116;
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
const IDM_DIRECT: usize = 1008;

const WM_TRAYICON: u32 = WM_USER + 1;
const WM_WIFI_RESULT: u32 = WM_USER + 2;
const WM_SHOW_MAIN: u32 = WM_USER + 3;
const WM_PROBE_RESULT: u32 = WM_USER + 4;

// 三模式
const MODE_COMPANY: usize = 0;
const MODE_PROXY: usize = 1;
const MODE_DIRECT: usize = 2;
fn mode_name(m: usize) -> &'static str {
    match m {
        MODE_COMPANY => "公司",
        MODE_PROXY => "代理",
        _ => "直连",
    }
}

// 后台探测结果（探测线程写入，界面线程在 WM_PROBE_RESULT 时取走）
struct ProbeResult {
    ssid: String,
    gp: bool,
    gateway: String,
    proxy_ok: bool,
    manual_proxy: bool, // true = 用户点了「代理」按钮触发的探测
}
static PROBE_RESULT: std::sync::Mutex<Option<ProbeResult>> = std::sync::Mutex::new(None);
const TIMER_ID: usize = 1;
const TIMER_STARTUP: usize = 2;
const TIMER_RETURN: usize = 3;

const INK: u32 = 0x002F261E; // #1E262F as COLORREF (BGR)
const SLATE: u32 = 0x007C715F; // #5F717C
const ORANGE: u32 = 0x000051FF; // #FF5100
const CARD_BG: u32 = 0x00F7F6F4; // #F4F6F7
const SEG_BG: u32 = 0x00F2F1EE; // #EEF1F2
const BORDER: u32 = 0x00E1DED8; // #D8DEE1
const FAINT: u32 = 0x00ADA79A; // #9AA7AD
const WHITE: u32 = 0x00FFFFFF;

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
            company_port: "".into(),
            phone_ip: String::new(),
            phone_port: "7890".into(),
            company_ssid: "公司WiFi名称".into(),
            phone_ssid: "手机热点名称".into(),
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
                // 广播 SSID 可能与之不同，如广播名与系统保存的配置名不同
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
    auto_label: HWND,
    status: HWND,
    wifi: HWND,
    company_ip: HWND,
    company_port: HWND,
    phone_port: HWND,
    company_ssid_edit: HWND,
    phone_ssid_edit: HWND,
    chk_auto: HWND,
    chk_boot: HWND,
    btn_company: HWND,
    btn_phone: HWND,
    btn_direct: HWND,
    font: HFONT,
    font_big: HFONT,
    mode: Option<usize>,
    cached_ssid: String,
    cached_gateway: String,
    cached_proxy: String,
    gp_cached: bool,
    probe_inflight: bool,
    pending_manual_proxy: bool,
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
    status_note: String,
    hover: i32, // -1 无，0/1/2 三段，3 设置按钮
    set_auto: bool,   // 设置弹窗「自动判定」开关状态
    set_boot: bool,   // 设置弹窗「开机自启」开关状态
    settings_hover: i32, // -1 无，0 自动判定开关，1 开机自启开关，2 保存按钮
    settings_text: String,
    focused_edit: usize, // 设置弹窗当前聚焦的输入框控件 ID，0 无（焦点框橙边）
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
    a.config.phone_port = get_text(a.phone_port);
    a.config.company_ssid = get_text(a.company_ssid_edit);
    a.config.phone_ssid = get_text(a.phone_ssid_edit);
    a.config.auto_switch = a.set_auto;
}

unsafe fn refresh_status(note: &str) {
    // 只读缓存，禁止在这里查 WLAN/网关（v2.7 卡顿的根源）；主窗口全自绘，只请求重绘
    let a = app();
    a.status_note = note.to_string();
    let mode_text = match a.mode {
        Some(m) => format!("当前模式：{}", mode_name(m)),
        None => "当前模式：判定中…".to_string(),
    };
    let mut text = format!("{} · {}", mode_text, a.cached_proxy);
    if !note.is_empty() {
        text.push_str(" · ");
        text.push_str(note);
    }
    a.settings_text = text;
    if !a.hwnd.is_null() {
        InvalidateRect(a.hwnd, null(), 0);
    }
    if !a.settings_hwnd.is_null() {
        InvalidateRect(a.settings_hwnd, null(), 0);
    }
}

unsafe fn show_settings() {
    let a = app();
    a.focused_edit = 0;
    a.set_boot = autostart_on();
    a.set_auto = a.config.auto_switch;
    ShowWindow(a.settings_hwnd, SW_SHOW);
    InvalidateRect(a.settings_hwnd, null(), 0);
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
    let mode = app().mode;
    let mf = |m: usize| if mode == Some(m) { MF_STRING | MF_CHECKED } else { MF_STRING };
    add(IDM_COMPANY, "公司模式", mf(MODE_COMPANY));
    add(IDM_PHONE, "代理模式", mf(MODE_PROXY));
    add(IDM_DIRECT, "直连模式", mf(MODE_DIRECT));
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
unsafe fn cancel_return_timer() {
    KillTimer(app().hwnd, TIMER_RETURN);
}
unsafe fn proxy_port() -> u16 {
    app().config.phone_port.trim().parse::<u16>().ok().filter(|p| *p != 0).unwrap_or(7890)
}

// 应用一个模式（界面线程调用，只写注册表和缓存，不做网络探测）
unsafe fn apply_mode(mode: usize, gateway: &str, note: &str) {
    sync_config_from_ui();
    let a = app();
    match mode {
        MODE_COMPANY => {
            match parse_ip_port(&a.config.company_ip.clone(), &a.config.company_port.clone()) {
                Some((ip, port)) => {
                    set_proxy(&ip, port);
                    a.cached_proxy = format!("代理地址：{}:{}", ip, port);
                }
                None => {
                    show_settings();
                    return;
                }
            }
            cancel_return_timer();
        }
        MODE_PROXY => {
            if gateway.is_empty() {
                return;
            }
            let port = proxy_port();
            set_proxy(gateway, port);
            a.cached_gateway = gateway.to_string();
            a.cached_proxy = format!("代理地址：{}:{}", gateway, port);
            a.phone_pending = false;
            // 55 分钟回切只在公司场景武装：曾断开 GP 且当前在公司 WiFi 或手机热点。
            // 在家里路由器等其他 WiFi 用代理模式不计时、不回切。
            let company_scene = eq_norm(&a.cached_ssid.clone(), &a.config.company_ssid.clone())
                || eq_norm(&a.cached_ssid.clone(), &a.config.phone_ssid.clone());
            if a.gp_disconnected_at.is_some() && company_scene {
                arm_return_timer();
            } else {
                cancel_return_timer();
            }
        }
        _ => {
            disable_proxy();
            a.cached_proxy = "代理已关闭（直连）".to_string();
            a.phone_pending = false;
            cancel_return_timer();
        }
    }
    app().mode = Some(mode);
    app().config.save();
    log_line(&format!("mode={} ssid={} gateway={}", mode_name(mode), app().cached_ssid, gateway));
    refresh_status(note);
}

// 后台探测：查 SSID、GlobalProtect、网关、网关代理端口，全部不在界面线程
unsafe fn spawn_probe(manual_proxy: bool) {
    if app().probe_inflight {
        if manual_proxy {
            app().pending_manual_proxy = true;
        }
        return;
    }
    app().probe_inflight = true;
    let hwnd = app().hwnd as isize;
    let port = proxy_port();
    std::thread::spawn(move || {
        let (ssid, gp, gateway, proxy_ok) = unsafe {
            let ssid = current_ssid();
            let gp = gp_connected();
            let gateway = gateway_candidates().into_iter().next().unwrap_or_default();
            let proxy_ok = !gateway.is_empty() && test_port(&gateway, port, 800);
            (ssid, gp, gateway, proxy_ok)
        };
        *PROBE_RESULT.lock().unwrap() = Some(ProbeResult {
            ssid,
            gp,
            gateway,
            proxy_ok,
            manual_proxy,
        });
        unsafe {
            PostMessageW(hwnd as HWND, WM_PROBE_RESULT, 0, 0);
        }
    });
}

unsafe fn handle_probe_result() {
    app().probe_inflight = false;
    if app().pending_manual_proxy {
        app().pending_manual_proxy = false;
        spawn_probe(true);
    }
    let r = match PROBE_RESULT.lock().unwrap().take() {
        Some(r) => r,
        None => return,
    };
    let a = app();
    let ssid_changed = a.last_ssid.as_deref() != Some(r.ssid.as_str());
    if ssid_changed {
        a.manual_hold = false;
        a.last_ssid = Some(r.ssid.clone());
    }
    a.cached_ssid = r.ssid.clone();
    if !r.gateway.is_empty() {
        a.cached_gateway = r.gateway.clone();
    }

    // WiFi 切换后 10 秒宽限：GP 隧道抖动期间不做判定（手动代理等待就绪除外）
    let in_grace = a
        .gp_grace_until
        .map(|until| Instant::now() < until)
        .unwrap_or(false);
    if in_grace && !r.manual_proxy && !a.phone_pending {
        refresh_status("");
        return;
    }
    if !in_grace {
        // GlobalProtect 状态变迁
        if a.gp_was_connected == Some(true) && !r.gp {
            a.gp_disconnected_at = Some(Instant::now());
            log_line("gp disconnected, 55min return clock starts");
            // 已在代理模式且公司场景：断开即武装 55 分钟回切
            let company_scene = eq_norm(&r.ssid, &a.config.company_ssid.clone())
                || eq_norm(&r.ssid, &a.config.phone_ssid.clone());
            if a.mode == Some(MODE_PROXY) && company_scene {
                arm_return_timer();
            }
        }
        if r.gp {
            a.gp_disconnected_at = None;
            cancel_return_timer();
        }
        a.gp_was_connected = Some(r.gp);
    }
    a.gp_cached = r.gp;

    // 手动点了「代理」：网关代理通就直接切，不通去切手机热点
    if r.manual_proxy {
        if r.gp {
            log_line("proxy mode blocked: GlobalProtect connected");
            show_window();
            refresh_status("未切换：GlobalProtect 还连着。");
            msgbox(
                "GlobalProtect 还连着，现在切代理模式流量还是走公司网关。\n请先在 GlobalProtect 里点「中断连接」（允许断开 1 小时），再点「代理」。",
                MB_OK | MB_ICONWARNING,
            );
            return;
        }
        if r.proxy_ok {
            app().manual_hold = true;
            apply_mode(MODE_PROXY, &r.gateway.clone(), "已切到代理模式（手动保持）。");
        } else if eq_norm(&r.ssid, &app().config.phone_ssid.clone()) {
            // 已在手机热点但代理还没就绪：后台重试，不弹窗
            app().manual_hold = true;
            app().phone_pending = true;
            refresh_status("已连上手机热点，等待代理就绪，通了自动切换。");
        } else {
            refresh_status("当前网关没有代理，尝试切到手机热点…");
            start_wifi_switch(1);
        }
        return;
    }

    // 代理等待就绪（切 WiFi 后或手动代理后）：通了自动切
    if a.phone_pending {
        if r.proxy_ok && !r.gp {
            apply_mode(MODE_PROXY, &r.gateway.clone(), "代理已就绪，已切到代理模式。");
        }
        return;
    }

    if !a.config.auto_switch || a.manual_hold || a.switching {
        refresh_status("");
        return;
    }

    // 自动判定：GP 连着或公司 WiFi -> 公司；网关代理通 -> 代理；否则直连
    let on_company = eq_norm(&r.ssid, &a.config.company_ssid.clone());
    let target = if r.gp || on_company {
        MODE_COMPANY
    } else if r.proxy_ok {
        MODE_PROXY
    } else {
        MODE_DIRECT
    };
    if a.mode == Some(target)
        && (target != MODE_PROXY || a.cached_gateway == r.gateway)
        && !ssid_changed
        && !a.first_auto
    {
        refresh_status("");
        return;
    }
    let note = match target {
        MODE_COMPANY => "自动判定：公司模式。",
        MODE_PROXY => "自动判定：代理模式。",
        _ => "自动判定：直连模式。",
    };
    let was_first = a.first_auto;
    apply_mode(target, &r.gateway.clone(), note);
    if IsWindowVisible(app().hwnd) == 0 && !was_first {
        balloon("代理切换", &format!("已自动切到{}模式。", mode_name(target)));
    }
    app().first_auto = false;
}

unsafe fn handle_command(id: usize) {
    match id {
        ID_BTN_COMPANY | IDM_COMPANY => {
            if id == IDM_COMPANY {
                show_window();
            }
            manual_company();
        }
        ID_BTN_PHONE | IDM_PHONE => {
            if id == IDM_PHONE {
                show_window();
            }
            // 先后台探测当前网关，通就直接切代理，不通再切手机热点
            refresh_status("正在检测当前网关的代理…");
            spawn_probe(true);
        }
        ID_BTN_DIRECT | IDM_DIRECT => {
            app().manual_hold = true;
            apply_mode(MODE_DIRECT, "", "已切到直连模式（手动保持）。");
        }
        ID_CHK_AUTO => {
            sync_config_from_ui();
            app().config.save();
            app().manual_hold = false;
            refresh_status("");
            if app().config.auto_switch {
                spawn_probe(false);
            }
        }
        ID_CHK_BOOT => {
            let on = app().set_boot;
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
        ID_BTN_CLOSE_SETTINGS => {
            hide_settings();
            spawn_probe(false);
        }
        IDM_OPEN => show_window(),
        IDM_BOOT => {
            let on = !autostart_on();
            set_autostart(on);
            app().set_boot = on;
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

unsafe fn manual_company() {
    sync_config_from_ui();
    if parse_ip_port(&app().config.company_ip.clone(), &app().config.company_port.clone()).is_none() {
        show_settings();
        return;
    }
    app().manual_hold = true;
    if eq_norm(&app().cached_ssid.clone(), &app().config.company_ssid.clone()) {
        apply_mode(MODE_COMPANY, "", "已切到公司模式（手动保持）。");
    } else {
        start_wifi_switch(0);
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
    sync_config_from_ui();
    let a = app();
    let target_ssid = if target == 0 {
        a.config.company_ssid.clone()
    } else {
        a.config.phone_ssid.clone()
    };
    let current = a.cached_ssid.clone();
    log_line(&format!("click target={} current_ssid={}", target_ssid, current));
    a.switching = true;
    a.pending_target = target;
    a.prev_ssid = current.clone();
    EnableWindow(a.btn_company, 0);
    EnableWindow(a.btn_phone, 0);
    EnableWindow(a.btn_direct, 0);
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
    EnableWindow(a.btn_direct, 1);
    let target = a.pending_target;
    let target_ssid = if target == 0 {
        a.config.company_ssid.clone()
    } else {
        a.config.phone_ssid.clone()
    };
    let prev = a.prev_ssid.clone();
    if code == 0 {
        a.gp_grace_until = Some(Instant::now() + Duration::from_secs(10));
        a.cached_ssid = target_ssid.clone();
        a.last_ssid = Some(target_ssid.clone());
        a.manual_hold = true;
    }
    if code != 1 {
        a.silent_return = false;
    }
    match code {
        0 => {
            if target == 0 {
                apply_mode(MODE_COMPANY, "", "已切到公司模式。");
            } else {
                // WiFi 刚连上网关可能还没就绪：后台探测重试，不弹窗
                app().phone_pending = true;
                refresh_status(&format!("已连上「{}」，等待代理就绪，通了自动切换。", target_ssid));
                spawn_probe(false);
            }
        }
        1 => {
            if app().silent_return {
                app().silent_return = false;
                refresh_status("附近没有公司 WiFi，保持当前网络不变。");
                balloon("代理切换", "附近没有公司 WiFi，保持当前网络不变。");
                return;
            }
            app().manual_hold = false;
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
            a.cached_ssid = prev.clone();
            a.last_ssid = Some(prev.clone());
            app().manual_hold = false;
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
            app().manual_hold = false;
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

// ---------- Window ----------
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let notify = (wparam >> 16) & 0xFFFF;
            // 输入框焦点变化：重绘设置弹窗，焦点框边框变橙/恢复
            if hwnd == app().settings_hwnd
                && matches!(id, ID_COMPANY_IP | ID_COMPANY_PORT | ID_PHONE_PORT | ID_COMPANY_SSID | ID_PHONE_SSID)
                && (notify == 0x0100 /* EN_SETFOCUS */ || notify == 0x0200 /* EN_KILLFOCUS */)
            {
                app().focused_edit = if notify == 0x0100 { id } else { 0 };
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            handle_command(id);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_RETURN {
                KillTimer(hwnd, TIMER_RETURN);
                log_line("return timer fired, switching to company");
                balloon("代理切换", "自动切回公司模式。");
                app().silent_return = true;
                app().manual_hold = false;
                if eq_norm(&app().cached_ssid.clone(), &app().config.company_ssid.clone()) {
                    apply_mode(MODE_COMPANY, "", "已自动切回公司模式。");
                } else {
                    start_wifi_switch(0);
                }
            } else if wparam == TIMER_STARTUP {
                KillTimer(hwnd, TIMER_STARTUP);
                refresh_status("");
                spawn_probe(false);
            } else if !app().switching {
                spawn_probe(false);
            }
            0
        }
        WM_WIFI_RESULT => {
            handle_wifi_result(wparam, lparam);
            0
        }
        WM_PROBE_RESULT => {
            handle_probe_result();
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
            if hwnd == app().hwnd {
                paint_supersampled(hwnd, paint_main_content);
            } else if hwnd == app().settings_hwnd {
                paint_supersampled(hwnd, paint_settings_content);
            } else {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_ERASEBKGND => {
            if hwnd == app().hwnd || hwnd == app().settings_hwnd {
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_LBUTTONDOWN => {
            if hwnd == app().settings_hwnd {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                // 点在自绘圆角框内边距区域也聚焦对应输入框
                let mut focused = false;
                for id in [ID_COMPANY_IP, ID_COMPANY_PORT, ID_COMPANY_SSID, ID_PHONE_PORT, ID_PHONE_SSID] {
                    if point_in(&edit_field_rect(id), x, y) {
                        SetFocus(edit_hwnd(id));
                        focused = true;
                        break;
                    }
                }
                if focused {
                    return 0;
                }
                match settings_hit_test(x, y) {
                    0 => {
                        app().set_auto = !app().set_auto;
                        InvalidateRect(hwnd, null(), 0);
                        handle_command(ID_CHK_AUTO);
                    }
                    1 => {
                        app().set_boot = !app().set_boot;
                        InvalidateRect(hwnd, null(), 0);
                        handle_command(ID_CHK_BOOT);
                    }
                    2 => handle_command(ID_BTN_CLOSE_SETTINGS),
                    _ => {}
                }
            } else if hwnd == app().hwnd {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                match hit_test(x, y) {
                    0 if !app().switching => handle_command(ID_BTN_COMPANY),
                    1 if !app().switching => handle_command(ID_BTN_PHONE),
                    2 if !app().switching => handle_command(ID_BTN_DIRECT),
                    3 => handle_command(ID_BTN_SETTINGS),
                    _ => {}
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if hwnd == app().settings_hwnd {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let h = settings_hit_test(x, y);
                if h != app().settings_hover {
                    app().settings_hover = h;
                    InvalidateRect(hwnd, null(), 0);
                    let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
                    tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
                    tme.dwFlags = TME_LEAVE;
                    tme.hwndTrack = hwnd;
                    TrackMouseEvent(&mut tme);
                }
                let over_edit = [ID_COMPANY_IP, ID_COMPANY_PORT, ID_COMPANY_SSID, ID_PHONE_PORT, ID_PHONE_SSID]
                    .iter()
                    .any(|&id| point_in(&edit_field_rect(id), x, y));
                SetCursor(LoadCursorW(
                    null_mut(),
                    if over_edit { IDC_IBEAM } else if h >= 0 { IDC_HAND } else { IDC_ARROW },
                ));
            } else if hwnd == app().hwnd {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let h = hit_test(x, y);
                if h != app().hover {
                    app().hover = h;
                    InvalidateRect(hwnd, null(), 0);
                    let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
                    tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
                    tme.dwFlags = TME_LEAVE;
                    tme.hwndTrack = hwnd;
                    TrackMouseEvent(&mut tme);
                }
                SetCursor(LoadCursorW(null_mut(), if h >= 0 { IDC_HAND } else { IDC_ARROW }));
            }
            0
        }
        WM_MOUSELEAVE => {
            if hwnd == app().hwnd && app().hover != -1 {
                app().hover = -1;
                InvalidateRect(hwnd, null(), 0);
            }
            if hwnd == app().settings_hwnd && app().settings_hover != -1 {
                app().settings_hover = -1;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, INK);
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}


// ---------- 主窗口自绘（现代样式，逻辑像素坐标，统一经 s() 缩放） ----------
// 布局：窗口 440x400，左右边距 28，内容宽 384
// 标题 y24 / 橙线 y62 / 状态卡片 y82 h134 / 分段开关 y236 h48 / 提示 y292 / 底部行 y322 / 页脚 y364
fn seg_rect(i: i32) -> RECT {
    // 分段开关容器 28,236,384,48，内边距 4，三等分
    let inner_w = 384 - 8;
    let w = inner_w / 3;
    let x = 28 + 4 + i * w;
    RECT { left: s(x), top: s(240), right: s(x + w), bottom: s(280) }
}
fn settings_rect() -> RECT {
    RECT { left: s(332), top: s(318), right: s(412), bottom: s(352) }
}
fn hit_test(x: i32, y: i32) -> i32 {
    for i in 0..3 {
        let r = seg_rect(i);
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            return i;
        }
    }
    let r = settings_rect();
    if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
        return 3;
    }
    -1
}

unsafe fn make_font(size: i32, weight: i32) -> HFONT {
    CreateFontW(
        -s(size), 0, 0, 0, weight, 0, 0, 0,
        1, // DEFAULT_CHARSET
        0, 0,
        5, // CLEARTYPE_QUALITY
        0,
        wide("Microsoft YaHei UI").as_ptr(),
    )
}
unsafe fn draw_text(hdc: HDC, text: &str, rect: &mut RECT, font: HFONT, color: u32, flags: u32) {
    let old = SelectObject(hdc, font);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT as i32);
    let w = wide(text);
    DrawTextW(hdc, w.as_ptr(), -1, rect, flags);
    SelectObject(hdc, old);
}
unsafe fn fill_round(hdc: HDC, rect: &RECT, radius: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let pen = CreatePen(0 /* PS_SOLID */, 1, color);
    let old_b = SelectObject(hdc, brush);
    let old_p = SelectObject(hdc, pen);
    RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, s(radius * 2), s(radius * 2));
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(brush);
    DeleteObject(pen);
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: s(x), top: s(y), right: s(x + w), bottom: s(y + h) }
}

// 4 倍超采样双缓冲：内容先画到 4 倍内存 DC（MM_ANISOTROPIC 变换，
// 现有逻辑坐标/字号自动放大 4 倍），再 HALFTONE 缩回窗口，圆角边缘平滑无锯齿。
unsafe fn paint_supersampled(hwnd: HWND, content: unsafe fn(HDC, i32, i32)) {
    const SS: i32 = 4;
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let w = (client.right - client.left).max(1);
    let h = (client.bottom - client.top).max(1);
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w * SS, h * SS);
    let old_bmp = SelectObject(mem, bmp);
    SetMapMode(mem, MM_ANISOTROPIC as i32);
    SetWindowExtEx(mem, w, h, null_mut());
    SetViewportExtEx(mem, w * SS, h * SS, null_mut());
    content(mem, w, h);
    SetStretchBltMode(hdc, HALFTONE as i32);
    SetBrushOrgEx(hdc, 0, 0, null_mut());
    StretchBlt(hdc, 0, 0, w, h, mem, 0, 0, w, h, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn paint_main_content(hdc: HDC, w: i32, h: i32) {
    // 白底
    let client = RECT { left: 0, top: 0, right: w, bottom: h };
    let bg = CreateSolidBrush(WHITE);
    FillRect(hdc, &client, bg);
    DeleteObject(bg);

    let a = app();
    let f_title = make_font(22, 700);
    let f_small = make_font(12, 400);
    let f_label = make_font(12, 400);
    let f_mode = make_font(26, 700);
    let f_mode_en = make_font(14, 400);
    let f_info = make_font(13, 400);
    let f_seg = make_font(15, 400);
    let f_seg_bold = make_font(15, 700);
    let f_foot = make_font(11, 400);

    // 标题行
    draw_text(hdc, "代理切换", &mut rect(28, 24, 200, 32), f_title, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "Proxy Switch · v3.0", &mut rect(212, 24, 200, 32), f_small, SLATE, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    // 橙色短横线
    fill_round(hdc, &rect(28, 54, 36, 3), 2, ORANGE);

    // 状态卡片
    fill_round(hdc, &rect(28, 82, 384, 134), 14, CARD_BG);
    draw_text(hdc, "当 前 模 式", &mut rect(48, 100, 200, 18), f_label, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    let (mode_cn, mode_en) = match a.mode {
        Some(MODE_COMPANY) => ("公司", "Company"),
        Some(MODE_PROXY) => ("代理", "OpenClash"),
        Some(MODE_DIRECT) => ("直连", "Direct"),
        _ => ("判定中…", ""),
    };
    draw_text(hdc, mode_cn, &mut rect(48, 120, 130, 38), f_mode, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    if !mode_en.is_empty() {
        // 英文辅助紧跟模式名（按中文字符数估算偏移）
        let cn_w = mode_cn.chars().count() as i32 * 27;
        draw_text(hdc, mode_en, &mut rect(48 + cn_w + 8, 128, 160, 30), f_mode_en, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    }
    let wifi_line = if a.cached_ssid.is_empty() {
        "WiFi    未连接".to_string()
    } else {
        format!("WiFi    {}", a.cached_ssid)
    };
    draw_text(hdc, &wifi_line, &mut rect(48, 164, 344, 20), f_info, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    let proxy_line = if a.mode == Some(MODE_DIRECT) || a.cached_proxy.contains("已关闭") {
        "代理    已关闭".to_string()
    } else {
        format!("代理    {}", a.cached_proxy.trim_start_matches("代理地址："))
    };
    draw_text(hdc, &proxy_line, &mut rect(48, 186, 344, 20), f_info, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

    // 三模式分段开关
    fill_round(hdc, &rect(28, 236, 384, 48), 24, SEG_BG);
    for i in 0..3i32 {
        let r = seg_rect(i);
        let active = a.mode == Some(i as usize);
        if active {
            fill_round(hdc, &r, 20, ORANGE);
        } else if a.hover == i && !a.switching {
            fill_round(hdc, &r, 20, BORDER);
        }
        let mut tr = r;
        draw_text(
            hdc,
            mode_name(i as usize),
            &mut tr,
            if active { f_seg_bold } else { f_seg },
            if active { WHITE } else { SLATE },
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // 提示行
    if !a.status_note.is_empty() {
        draw_text(hdc, &a.status_note.clone(), &mut rect(28, 292, 384, 20), f_small, SLATE, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    }

    // 底部行：自动判定 + 设置按钮
    let auto_text = format!("自动判定  {}", if a.config.auto_switch { "开" } else { "关" });
    draw_text(hdc, &auto_text, &mut rect(28, 318, 200, 34), f_info, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    let sr = settings_rect();
    fill_round(hdc, &sr, 8, if a.hover == 3 { SEG_BG } else { WHITE });
    let pen = CreatePen(0, 1.max(s(1)), BORDER);
    let old_p = SelectObject(hdc, pen);
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    RoundRect(hdc, sr.left, sr.top, sr.right, sr.bottom, s(16), s(16));
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(pen);
    let mut sr2 = sr;
    draw_text(hdc, "设置", &mut sr2, f_info, INK, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    // 页脚
    draw_text(hdc, "关窗口收进托盘，退出在托盘右键", &mut rect(28, 364, 300, 18), f_foot, FAINT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

    for f in [f_title, f_small, f_label, f_mode, f_mode_en, f_info, f_seg, f_seg_bold, f_foot] {
        DeleteObject(f);
    }
}

// ---------- 设置弹窗自绘（与主窗口同一设计语言） ----------
// 布局：窗口 470x672，边距 28，内容宽 414，卡片内边距 20（x48..422）
// 标题 y18 / 橙线 y62 / 卡片1 公司 y68 h174 / 卡片2 代理 y254 h174
// 卡片3 选项 y440 h128（标题454 / 开关行486、522 各高30 / 底边568，底内边距16）
// 状态行 y578 / 保存按钮 y610 h42 / 窗口底边距20
// 输入框：自绘白色圆角框（圆角8，边框 #D8DEE1，聚焦橙边），EDIT 无边框内缩其中
fn edit_field_pos(id: usize) -> (i32, i32, i32, i32) {
    // (x, y, w, h) 逻辑像素，外框尺寸
    match id {
        ID_COMPANY_IP => (48, 130, 240, 36),
        ID_COMPANY_PORT => (306, 130, 116, 36),
        ID_COMPANY_SSID => (48, 192, 374, 36),
        ID_PHONE_PORT => (48, 316, 142, 36),
        ID_PHONE_SSID => (48, 378, 374, 36),
        _ => (0, 0, 0, 0),
    }
}
fn edit_field_rect(id: usize) -> RECT {
    let (x, y, w, h) = edit_field_pos(id);
    rect(x, y, w, h)
}
unsafe fn edit_hwnd(id: usize) -> HWND {
    let a = app();
    match id {
        ID_COMPANY_IP => a.company_ip,
        ID_COMPANY_PORT => a.company_port,
        ID_COMPANY_SSID => a.company_ssid_edit,
        ID_PHONE_PORT => a.phone_port,
        ID_PHONE_SSID => a.phone_ssid_edit,
        _ => null_mut(),
    }
}
fn point_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}
unsafe fn draw_edit_box(hdc: HDC, id: usize) {
    let r = edit_field_rect(id);
    fill_round(hdc, &r, 8, WHITE);
    let focused = app().focused_edit == id;
    let pen = CreatePen(0, 1.max(s(1)), if focused { ORANGE } else { BORDER });
    let old_p = SelectObject(hdc, pen);
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, s(16), s(16));
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(pen);
}
fn toggle_rect(row: i32) -> RECT {
    rect(366, 486 + row * 36, 56, 30)
}
fn save_rect() -> RECT {
    rect(28, 610, 414, 42)
}
fn settings_hit_test(x: i32, y: i32) -> i32 {
    for row in 0..2 {
        let r = toggle_rect(row);
        // 命中区横向扩到整行，方便点
        if x >= s(48) && x < r.right && y >= r.top && y < r.bottom {
            return row;
        }
    }
    let r = save_rect();
    if point_in(&r, x, y) {
        return 2;
    }
    -1
}
unsafe fn draw_toggle(hdc: HDC, r: &RECT, on: bool) {
    fill_round(hdc, r, 16, if on { ORANGE } else { BORDER });
    // 圆钮
    let d = r.bottom - r.top - s(6);
    let kx = if on { r.right - s(3) - d } else { r.left + s(3) };
    let brush = CreateSolidBrush(WHITE);
    let pen = CreatePen(0, 1, WHITE);
    let old_b = SelectObject(hdc, brush);
    let old_p = SelectObject(hdc, pen);
    Ellipse(hdc, kx, r.top + s(3), kx + d, r.top + s(3) + d);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn paint_settings_content(hdc: HDC, w: i32, h: i32) {
    let client = RECT { left: 0, top: 0, right: w, bottom: h };
    let bg = CreateSolidBrush(WHITE);
    FillRect(hdc, &client, bg);
    DeleteObject(bg);

    let a = app();
    let f_title = make_font(22, 700);
    let f_small = make_font(12, 400);
    let f_card = make_font(15, 700);
    let f_label = make_font(13, 400);
    let f_row = make_font(14, 400);
    let f_btn = make_font(15, 700);

    // 标题行
    draw_text(hdc, "设置", &mut rect(28, 18, 120, 30), f_title, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "Settings", &mut rect(272, 18, 170, 30), f_small, SLATE, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    fill_round(hdc, &rect(28, 62, 36, 3), 2, ORANGE);

    // 卡片1：公司（代理 IP/端口 + 公司 WiFi 名称）
    fill_round(hdc, &rect(28, 68, 414, 174), 14, CARD_BG);
    draw_text(hdc, "公司", &mut rect(48, 82, 80, 24), f_card, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "Company", &mut rect(88, 84, 120, 22), f_small, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "代理 IP 地址", &mut rect(48, 112, 160, 16), f_label, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "端口 Port", &mut rect(306, 112, 116, 16), f_label, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_edit_box(hdc, ID_COMPANY_IP);
    draw_edit_box(hdc, ID_COMPANY_PORT);
    draw_text(hdc, "公司 WiFi 名称", &mut rect(48, 174, 200, 16), f_label, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_edit_box(hdc, ID_COMPANY_SSID);

    // 卡片2：代理（代理端口 + 网关无代理时切换的手机热点名称）
    fill_round(hdc, &rect(28, 254, 414, 174), 14, CARD_BG);
    draw_text(hdc, "代理", &mut rect(48, 268, 80, 24), f_card, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "Proxy", &mut rect(88, 270, 100, 22), f_small, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "代理端口 Port", &mut rect(48, 298, 160, 16), f_label, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_edit_box(hdc, ID_PHONE_PORT);
    draw_text(hdc, "手机热点 / 家里路由器 OpenClash，网关 IP 自动检测", &mut rect(206, 316, 216, 36), f_small, FAINT, DT_LEFT | DT_VCENTER | DT_WORDBREAK);
    draw_text(hdc, "手机热点名称（网关无代理时切换）", &mut rect(48, 360, 340, 16), f_label, SLATE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_edit_box(hdc, ID_PHONE_SSID);

    // 卡片3：选项
    fill_round(hdc, &rect(28, 440, 414, 128), 14, CARD_BG);
    draw_text(hdc, "选项", &mut rect(48, 454, 120, 24), f_card, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "自动判定模式（公司 / 代理 / 直连）", &mut rect(48, 486, 310, 30), f_row, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_text(hdc, "开机自启（托盘运行，关窗口不退出）", &mut rect(48, 522, 310, 30), f_row, INK, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    draw_toggle(hdc, &toggle_rect(0), a.set_auto);
    draw_toggle(hdc, &toggle_rect(1), a.set_boot);

    // 状态行
    if !a.settings_text.is_empty() {
        draw_text(hdc, &a.settings_text.clone(), &mut rect(28, 578, 414, 24), f_label, SLATE, DT_LEFT | DT_TOP | DT_WORDBREAK | DT_END_ELLIPSIS);
    }

    // 保存按钮
    let sr = save_rect();
    fill_round(hdc, &sr, 12, if a.settings_hover == 2 { 0x000045E0 } else { ORANGE });
    let mut sr2 = sr;
    draw_text(hdc, "保存并关闭", &mut sr2, f_btn, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    for f in [f_title, f_small, f_card, f_label, f_row, f_btn] {
        DeleteObject(f);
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
        let (proxy_enabled, proxy_server) = current_proxy();
        let initial_proxy = if proxy_enabled {
            format!("代理地址：{}", proxy_server)
        } else {
            "代理已关闭（直连）".to_string()
        };
        let scale = GetDpiForSystem() as f32 / 96.0;
        APP = Some(App {
            hwnd: null_mut(),
            settings_hwnd: null_mut(),
            settings_status: null_mut(),
            auto_label: null_mut(),
            status: null_mut(),
            wifi: null_mut(),
            company_ip: null_mut(),
            company_port: null_mut(),
            phone_port: null_mut(),
            company_ssid_edit: null_mut(),
            phone_ssid_edit: null_mut(),
            chk_auto: null_mut(),
            chk_boot: null_mut(),
            btn_company: null_mut(),
            btn_phone: null_mut(),
            btn_direct: null_mut(),
            font: null_mut(),
            font_big: null_mut(),
            mode: None,
            cached_ssid: String::new(),
            cached_gateway: String::new(),
            cached_proxy: initial_proxy,
            gp_cached: false,
            probe_inflight: false,
            pending_manual_proxy: false,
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
            status_note: String::new(),
            hover: -1,
            set_auto: false,
            set_boot: false,
            settings_hover: -1,
            settings_text: String::new(),
            focused_edit: 0,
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
        let mut rect = RECT { left: 0, top: 0, right: s(440), bottom: s(400) };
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

        app().font = font;
        app().font_big = font_big;
        let _ = font_title;
        // ---- 主窗口全自绘（见 paint_main），无子控件 ----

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
        let mut srect = RECT { left: 0, top: 0, right: s(470), bottom: s(672) };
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
        app().set_auto = cfg.auto_switch;
        app().set_boot = autostart_on();
        // 设置弹窗自绘（见 paint_settings_content），只有输入框是子控件
        let edit_font = CreateFontW(
            -s(14), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0,
            wide("Microsoft YaHei UI").as_ptr(),
        );
        // 输入框外框自绘（白色圆角8+细边框，聚焦橙边，见 draw_edit_box），
        // EDIT 本身无边框，内缩 10px 横向、垂直居中，背景白与外框一致
        let edit_s = |text: &str, id: usize| {
            let (x, y, w, h) = edit_field_pos(id);
            create_control_in(
                settings_hwnd, "EDIT", text,
                WS_TABSTOP | ES_AUTOHSCROLL as u32,
                x + 10, y + (h - 22) / 2, w - 20, 22, id, edit_font,
            )
        };
        app().company_ip = edit_s(&cfg.company_ip, ID_COMPANY_IP);
        app().company_port = edit_s(&cfg.company_port, ID_COMPANY_PORT);
        app().company_ssid_edit = edit_s(&cfg.company_ssid, ID_COMPANY_SSID);
        app().phone_port = edit_s(&cfg.phone_port, ID_PHONE_PORT);
        app().phone_ssid_edit = edit_s(&cfg.phone_ssid, ID_PHONE_SSID);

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
