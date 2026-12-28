//! Bridge from our ported 8.1 `charms` module to upstream 0.9.0's `fly` radio/brightness/state helpers and our `xstart`.
#![allow(dead_code, unused_imports, unused_unsafe, unsafe_op_in_unsafe_fn)]
use super::*;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows_sys::Win32::NetworkManagement::WiFi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_KEYBOARD, KEYEVENTF_KEYUP, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_OEM_PLUS, VK_RETURN};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, PostMessageW, WM_APP};
use winrust_common::t;

pub(crate) const WM_CHARM_NETS: u32 = WM_APP + 0x79;
pub(crate) const WM_CHARM_NET_DETAIL: u32 = WM_APP + 0x7A;
/// (ssid, signal quality 0..100, connected, secure)
pub(crate) type CharmNet = (String, i32, bool, bool);

pub(crate) static CHARM_NET_GEN: AtomicUsize = AtomicUsize::new(0);
static NET_SCAN_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NET_PENDING: std::sync::Mutex<Option<(usize, usize)>> = std::sync::Mutex::new(None);
static NET_CACHE: std::sync::Mutex<(u64, Vec<CharmNet>)> = std::sync::Mutex::new((0, Vec::new()));
static LAST_WLAN_SCAN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static BRIGHT: AtomicI32 = AtomicI32::new(-1);
const NO_WINDOW: u32 = 0x08000000;

pub(crate) use crate::xstart::{invalidate_starts, pin_index, start81};
use super::radio::{read_nets, wifi_connect, wifi_join, wifi_radio, with_iface};

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

pub(crate) fn menu_hwnd() -> HWND {
    super::current_hwnd().unwrap_or(null_mut())
}

/// True when the 8.1 Start-as-desktop screen is enabled and currently shown (desktop-host mode not wired yet).
pub(crate) fn start_desktop_visible() -> bool {
    false
}

pub(crate) fn clear_tile_personal_info() {
    crate::xstart::livetile::clear_personal_faces();
}

pub(crate) fn charm_brightness_get() -> i32 {
    BRIGHT.load(Ordering::Relaxed)
}

pub(crate) fn charm_brightness_refresh() {
    if let Some(v) = super::radio::brightness_fast() {
        BRIGHT.store(v, Ordering::Relaxed);
    }
    std::thread::spawn(|| {
        let v = super::radio::read_brightness();
        BRIGHT.store(v, Ordering::Relaxed);
    });
}

pub(crate) fn charm_brightness_set(v: i32) {
    let v = v.clamp(0, 100);
    BRIGHT.store(v, Ordering::Relaxed);
    super::radio::set_brightness(v);
}

fn wlan_software_radio_on() -> Option<bool> {
    let mut found: Option<bool> = None;
    unsafe {
        for_each_wlan_local(|h, g| {
            if found.is_some() { return; }
            let (mut size, mut data) = (0u32, null_mut());
            if WlanQueryInterface(h, g, wlan_intf_opcode_radio_state, null(), &mut size, &mut data, null_mut()) == 0 && !data.is_null() {
                if (size as usize) >= size_of::<WLAN_PHY_RADIO_STATE>() {
                    let r = &*(data as *const WLAN_PHY_RADIO_STATE);
                    found = Some(r.dot11SoftwareRadioState == dot11_radio_state_on);
                }
                WlanFreeMemory(data);
            }
        });
    }
    found
}

thread_local! {
    static WLAN_RADIO_CACHE: std::cell::Cell<(u64, i8)> = const { std::cell::Cell::new((0, -2)) };
}

pub(crate) fn charm_wifi_on() -> bool {
    if let Some(on) = crate::quick::wifi_radio() {
        return on;
    }
    let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    let cached = WLAN_RADIO_CACHE.with(|c| c.get());
    if cached.0 != 0 && now.saturating_sub(cached.0) < 1000 && cached.1 >= 0 {
        return cached.1 == 1;
    }
    if let Some(on) = wlan_software_radio_on() {
        WLAN_RADIO_CACHE.with(|c| c.set((now, on as i8)));
        return on;
    }
    let n = super::NETS.with_borrow(|n| n.len()).max(winrust_common::lock(&NET_CACHE).1.len());
    !(crate::bar_state::WIFI.get() < 0 && n == 0)
}

pub(crate) unsafe fn charm_wifi_set_radio(on: bool) {
    if !safe_server_mode() { unsafe { wifi_radio(on) }; }
}

pub(crate) fn charm_nets_snapshot() -> Vec<CharmNet> {
    let cached = winrust_common::lock(&NET_CACHE).1.clone();
    if !cached.is_empty() {
        return cached; // worker scans run on another thread and cannot fill thread-local fly::NETS
    }
    super::NETS.with_borrow(|n| n.iter().map(|x| (x.ssid.clone(), x.q, x.connected, x.secure)).collect())
}

fn post_nets_list(notify: HWND, list: Vec<CharmNet>) {
    let sgen = CHARM_NET_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let raw = Box::into_raw(Box::new(list));
    unsafe {
        if PostMessageW(notify, WM_CHARM_NETS, sgen, raw as isize) == 0 {
            drop(Box::from_raw(raw));
        }
    }
}

unsafe fn read_charm_nets_now() -> Vec<CharmNet> {
    let snap = unsafe { read_nets(false) };
    snap.nets.iter().map(|x| (x.ssid.clone(), x.q, x.connected, x.secure)).collect()
}

fn net_scan_loop() {
    loop {
        let (_, target) = {
            let mut p = winrust_common::lock(&NET_PENDING);
            match p.take() { Some(v) => v, None => break }
        };
        let target_hwnd = target as HWND;
        if target_hwnd.is_null() { continue; }
        let cached = winrust_common::lock(&NET_CACHE).1.clone();
        if !cached.is_empty() {
            post_nets_list(target_hwnd, cached);
        }
        let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
        let last_scan = LAST_WLAN_SCAN.load(Ordering::Relaxed);
        let do_scan = now.saturating_sub(last_scan) >= 4500 && !safe_server_mode();
        if do_scan {
            LAST_WLAN_SCAN.store(now, Ordering::Relaxed);
            unsafe {
                for_each_wlan_local(|h, g| _ = WlanScan(h, g, null(), null(), null()));
            }
            // WlanScan is asynchronous: reading immediately returns the pre-scan cache (often empty).
            std::thread::sleep(std::time::Duration::from_millis(2200));
        }
        let mut list = unsafe { read_charm_nets_now() };
        if list.is_empty() && do_scan {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            list = unsafe { read_charm_nets_now() };
        }
        {
            let mut c = winrust_common::lock(&NET_CACHE);
            if list.is_empty() && !c.1.is_empty() {
                list = c.1.clone(); // a transient empty BSS read must not wipe networks already found
            } else {
                c.0 = now;
                c.1 = list.clone();
            }
        }
        post_nets_list(target_hwnd, list);
    }
    NET_SCAN_BUSY.store(false, Ordering::Release);
    if winrust_common::lock(&NET_PENDING).is_some() && !NET_SCAN_BUSY.swap(true, Ordering::AcqRel) {
        std::thread::spawn(net_scan_loop);
    }
}

pub(crate) fn charm_nets_refresh(notify: HWND) {
    if notify.is_null() || !winrust_common::wlan_api() {
        return;
    }
    let sgen = CHARM_NET_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    *winrust_common::lock(&NET_PENDING) = Some((sgen, notify as usize));
    if !NET_SCAN_BUSY.swap(true, Ordering::AcqRel) {
        std::thread::spawn(net_scan_loop);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CharmNetDetail {
    pub ssid: String,
    pub connected: bool,
    pub secure: bool,
    pub has_profile: bool,
    pub auto_connect: bool,
    pub q: i32,
    pub note: String,
}

unsafe fn wlan_profile_xml(h: HANDLE, g: &windows_sys::core::GUID, name: &str) -> Option<String> {
    let mut xml_ptr: *mut u16 = null_mut();
    let mut flags = 0u32;
    if unsafe { WlanGetProfile(h, g, wide(name).as_ptr(), null(), &mut xml_ptr, &mut flags, null_mut()) } != 0 || xml_ptr.is_null() {
        return None;
    }
    let mut n = 0usize;
    unsafe { while n < 32768 && *xml_ptr.add(n) != 0 { n += 1; } }
    let text = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(xml_ptr, n)) };
    unsafe { WlanFreeMemory(xml_ptr as *const _); }
    Some(text)
}

unsafe fn read_net_detail_worker(ssid: &str) -> CharmNetDetail {
    let mut out = CharmNetDetail {
        ssid: ssid.to_string(), connected: false, secure: true, has_profile: false, auto_connect: true, q: 0, note: String::new(),
    };
    let snap = unsafe { read_nets(false) };
    for n in &snap.nets {
        if n.ssid == ssid {
            out.secure = n.secure;
            out.connected = n.connected;
            out.q = n.q;
        }
    }
    unsafe {
        for_each_wlan_local(|h, g| {
            if let Some(xml) = wlan_profile_xml(h, g, ssid) {
                out.has_profile = true;
                out.auto_connect = profile_auto_connect(&xml);
            }
        });
    }
    out
}

unsafe fn post_net_detail(notify: HWND, detail: CharmNetDetail) {
    let raw = Box::into_raw(Box::new(detail));
    unsafe {
        if PostMessageW(notify, WM_CHARM_NET_DETAIL, 1, raw as isize) == 0 {
            drop(Box::from_raw(raw));
        }
    }
}

unsafe fn post_nets_to(notify: HWND) {
    let list = unsafe { read_charm_nets_now() };
    post_nets_list(notify, list);
}

fn charm_net_spawn(notify: HWND, f: impl FnOnce() -> String + Send + 'static, ssid: String, poll_connect: bool) {
    if notify.is_null() || !winrust_common::wlan_api() {
        return;
    }
    let target = notify as usize;
    std::thread::spawn(move || unsafe {
        let note = f();
        let hwnd = target as HWND;
        let attempts = if poll_connect { 6 } else { 1 };
        for i in 0..attempts {
            std::thread::sleep(std::time::Duration::from_millis(if i == 0 { 900 } else { 800 }));
            let mut detail = read_net_detail_worker(&ssid);
            detail.note = if detail.connected { String::new() } else { note.clone() };
            let done = detail.connected;
            post_net_detail(hwnd, detail);
            post_nets_to(hwnd);
            if done {
                break;
            }
        }
    });
}

pub(crate) fn charm_net_query(ssid: &str, notify: HWND) {
    if notify.is_null() || !winrust_common::wlan_api() {
        return;
    }
    let target = notify as usize;
    let ssid = ssid.to_string();
    std::thread::spawn(move || unsafe {
        let detail = read_net_detail_worker(&ssid);
        post_net_detail(target as HWND, detail);
    });
}

fn set_profile_auto(g: &windows_sys::core::GUID, profile_name: &str, auto: bool) -> bool {
    unsafe {
        let Some(xml) = with_iface(g, |h, gi| wlan_profile_xml(h, gi, profile_name)).flatten() else { return false };
        let next = profile_with_auto(&xml, auto);
        let w = wide(&next);
        with_iface(g, |h, gi| {
            let mut reason = 0u32;
            WlanSetProfile(h, gi, 0, w.as_ptr(), null(), 1, null_mut(), &mut reason) == 0
        }).unwrap_or(false)
    }
}

unsafe fn do_charm_connect(ssid: &str, pass: &str, auto: bool) -> String {
    let snap = unsafe { read_nets(false) };
    if let Some(net) = snap.nets.iter().find(|n| n.ssid == ssid) {
        if let Some(p) = &net.profile {
            if let Some(xml) = with_iface(&net.g, |h, gi| wlan_profile_xml(h, gi, p)).flatten() {
                if profile_auto_connect(&xml) != auto {
                    set_profile_auto(&net.g, p, auto);
                }
            }
            unsafe { wifi_connect(p, &net.g) };
            return t!("Подключение", "Connecting", ja: "接続中", pt: "A ligar", zh: "正在连接").to_string();
        }
        if net.secure && pass.trim().is_empty() {
            return t!("Введите пароль", "Enter the network security key", ja: "セキュリティ キーを入力してください", pt: "Introduza a chave de segurança", zh: "请输入网络安全密钥").to_string();
        }
        unsafe { wifi_join(net, pass, &net.g) };
        return t!("Подключение", "Connecting", ja: "接続中", pt: "A ligar", zh: "正在连接").to_string();
    }
    t!("Не удалось сохранить сеть", "Could not save the network (check password)", ja: "ネットワークを保存できませんでした", pt: "Não foi possível guardar a rede", zh: "无法保存网络").to_string()
}

pub(crate) fn charm_net_connect(ssid: &str, pass: &str, auto: bool, notify: HWND) {
    let (s, p) = (ssid.to_string(), pass.to_string());
    charm_net_spawn(notify, move || unsafe { do_charm_connect(&s, &p, auto) }, ssid.to_string(), true);
}

pub(crate) fn charm_net_disconnect(ssid: &str, notify: HWND) {
    charm_net_spawn(notify, move || unsafe {
        for_each_wlan_local(|h, g| _ = WlanDisconnect(h, g, null()));
        t!("Отключено", "Disconnected", ja: "切断", pt: "Desligado", zh: "已断开").to_string()
    }, ssid.to_string(), false);
}

pub(crate) fn charm_net_forget(ssid: &str, notify: HWND) {
    let s = ssid.to_string();
    charm_net_spawn(notify, move || unsafe {
        let w = wide(&s);
        for_each_wlan_local(|h, g| _ = WlanDeleteProfile(h, g, w.as_ptr(), null()));
        t!("Сеть забыта", "Forgot network", ja: "ネットワークを削除しました", pt: "Rede esquecida", zh: "已忘记此网络").to_string()
    }, ssid.to_string(), false);
}

pub(crate) fn charm_net_set_auto(ssid: &str, auto: bool, notify: HWND) {
    let s = ssid.to_string();
    charm_net_spawn(notify, move || unsafe {
        for_each_wlan_local(|h, g| {
            let w = wide(&s);
            let mut xml_ptr: *mut u16 = null_mut();
            let mut flags = 0u32;
            if WlanGetProfile(h, g, w.as_ptr(), null(), &mut xml_ptr, &mut flags, null_mut()) == 0 && !xml_ptr.is_null() {
                WlanFreeMemory(xml_ptr as *const _);
                if let Some(xml) = wlan_profile_xml(h, g, &s) {
                    let next = wide(&profile_with_auto(&xml, auto));
                    let mut reason = 0u32;
                    WlanSetProfile(h, g, 0, next.as_ptr(), null(), 1, null_mut(), &mut reason);
                }
            }
        });
        String::new()
    }, ssid.to_string(), false);
}

pub(crate) fn charm_power_exec(choice: u8) {
    match choice {
        0 => { std::thread::spawn(|| super::sleep_now()); }
        1 => { let _ = Command::new(winrust_common::system_tool("shutdown.exe")).args(["/s", "/t", "0"]).creation_flags(NO_WINDOW).spawn(); }
        _ => { let _ = Command::new(winrust_common::system_tool("shutdown.exe")).args(["/r", "/t", "0"]).creation_flags(NO_WINDOW).spawn(); }
    }
}

unsafe fn send_keys_local(vks: &[u16]) {
    unsafe {
        let send = |vk: u16, up: bool| {
            let mut i: INPUT = std::mem::zeroed();
            i.r#type = INPUT_KEYBOARD;
            i.Anonymous.ki.wVk = vk;
            i.Anonymous.ki.dwFlags = if up { KEYEVENTF_KEYUP } else { 0 };
            SendInput(1, &i, size_of::<INPUT>() as i32);
        };
        vks.iter().for_each(|&v| send(v, false));
        vks.iter().rev().for_each(|&v| send(v, true));
    }
}

pub(crate) unsafe fn run_quick_tile(i: u8) -> bool {
    unsafe {
        match i {
            0 => { wifi_radio(!charm_wifi_on()); false }
            5 => { send_keys_local(&[VK_LWIN, VK_CONTROL, b'L' as u16]); true }
            1 => match crate::quick::bluetooth() {
                Some(on) => { crate::quick::set(false, !on); false }
                None => {
                    crate::quick::refresh();
                    super::NOTE.set(t!("Нет данных о Bluetooth, открываю параметры", "No Bluetooth state, opening Settings", ja: "Bluetooth の状態を取得できません。設定を開きます", pt: "Sem estado do Bluetooth, abrindo as Configurações", zh: "无法获取蓝牙状态，正在打开设置").into());
                    crate::open(&wide("ms-settings:bluetooth"));
                    true
                }
            },
            2 => { crate::quick::set(true, !crate::quick::airplane().unwrap_or(false)); false }
            3 => {
                let mut pt: windows_sys::Win32::Foundation::POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                let (nar, mag) = (crate::quick::running("Narrator.exe"), crate::quick::running("Magnify.exe"));
                let (sticky, filter) = (crate::quick::sticky_keys(), crate::quick::filter_keys());
                let items = vec![
                    MItem::new(t!("Экранный диктор", "Narrator", ja: "ナレーター", pt: "Narrador", zh: "讲述人")).hint("Win+Ctrl+Enter").on(nar),
                    MItem::new(t!("Экранная лупа", "Magnifier", ja: "ルーペ", pt: "Lupa", zh: "放大镜")).hint("Win +/Esc").on(mag),
                    MItem::new(t!("Залипание клавиш", "Sticky keys", ja: "固定キー機能", pt: "Teclas de Aderência", zh: "粘滞键")).on(sticky).sep(),
                    MItem::new(t!("Фильтрация ввода", "Filter keys", ja: "フィルター キー機能", pt: "Teclas de Filtro", zh: "筛选键")).on(filter),
                ];
                super::menu(pt.x, None, items, move |i| unsafe { match i {
                    0 => send_keys_local(&[VK_LWIN, VK_CONTROL, VK_RETURN]),
                    1 => send_keys_local(if mag { &[VK_LWIN, VK_ESCAPE] } else { &[VK_LWIN, VK_OEM_PLUS] }),
                    2 => crate::quick::set_keys(false, !sticky),
                    _ => crate::quick::set_keys(true, !filter),
                } });
                false
            }
            4 => { crate::quick::set_energy_saver(!crate::quick::energy_saver()); false }
            6 => match crate::quick::hotspot() {
                Some(on) => { crate::quick::set_hotspot(!on); false }
                None => {
                    super::NOTE.set(t!("Нет подключения к интернету для раздачи, открываю параметры", "No internet connection to share, opening Settings", ja: "共有できるインターネット接続がありません。設定を開きます", pt: "Sem conexão com a internet para compartilhar, abrindo as Configurações", zh: "没有可共享的互联网连接，正在打开设置").into());
                    crate::open(&wide("ms-settings:network-mobilehotspot"));
                    true
                }
            },
            7 => {
                if crate::quick::set_night_light(!crate::quick::night_light().unwrap_or(false)) { false } else {
                    crate::open(&wide("ms-settings:nightlight"));
                    true
                }
            }
            8 => { let _ = Command::new("DisplaySwitch.exe").spawn(); true }
            _ => false,
        }
    }
}

fn safe_server_mode() -> bool { std::env::var_os("WINRUST_SAFE_SERVER").is_some() }

unsafe fn for_each_wlan_local(mut f: impl FnMut(HANDLE, &windows_sys::core::GUID)) {
    if !winrust_common::wlan_api() || safe_server_mode() {
        return;
    }
    let (mut h, mut ver) = (null_mut(), 0u32);
    if WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 {
        return;
    }
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(h, null(), &mut list) == 0 {
        let l = &*list;
        for i in 0..l.dwNumberOfItems as usize {
            f(h, &(*l.InterfaceInfo.as_ptr().add(i)).InterfaceGuid);
        }
        WlanFreeMemory(list as *const _);
    }
    WlanCloseHandle(h, null());
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn build_profile_xml(ssid: &str, auth_code: i32, pass: &str, auto: bool) -> String {
    let (auth, key) = match auth_code {
        1 => ("open", String::new()),
        4 => ("WPAPSK", pass.into()),
        7 => ("WPA2PSK", pass.into()),
        _ => ("WPA3SAE", pass.into()),
    };
    let sec = if auth == "open" {
        "<authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption>".to_string()
    } else {
        format!("<authEncryption><authentication>{auth}</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", esc(&key))
    };
    let name = esc(ssid);
    let mode = if auto { "auto" } else { "manual" };
    format!("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security>{sec}</security></MSM></WLANProfile>")
}

fn profile_auto_connect(xml: &str) -> bool {
    let Some(s) = xml.find("<connectionMode>") else { return true };
    let rest = &xml[s + "<connectionMode>".len()..];
    match rest.find("</connectionMode>") {
        Some(e) => rest[..e].trim() != "manual",
        None => true,
    }
}

fn profile_with_auto(xml: &str, auto: bool) -> String {
    let want = if auto { "auto" } else { "manual" };
    if let Some(s) = xml.find("<connectionMode>") {
        if let Some(e_rel) = xml[s..].find("</connectionMode>") {
            let inner = s + "<connectionMode>".len();
            return format!("{}{}{}", &xml[..inner], want, &xml[s + e_rel..]);
        }
    }
    let tag = format!("<connectionMode>{want}</connectionMode>");
    // XSD sequence: name, SSIDConfig, connectionType, connectionMode, MSM
    if let Some(end) = xml.find("</connectionType>") {
        let at = end + "</connectionType>".len();
        return format!("{}{}{}", &xml[..at], tag, &xml[at..]);
    }
    if let Some(msm) = xml.find("<MSM>") {
        return format!("{}{}{}", &xml[..msm], tag, &xml[msm..]);
    }
    if let Some(end) = xml.find("</SSIDConfig>") {
        let at = end + "</SSIDConfig>".len();
        return format!("{}{}{}", &xml[..at], tag, &xml[at..]);
    }
    format!("{xml}{tag}")
}
