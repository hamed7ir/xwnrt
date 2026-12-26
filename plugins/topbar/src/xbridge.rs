//! Root-level helpers our ported `charms` call through `crate::`.
#![allow(dead_code, unused_imports, unused_unsafe, unsafe_op_in_unsafe_fn)]
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::collections::HashMap;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::Win32::Graphics::Gdi::*;
use winrust_common::t;

const NO_WINDOW: u32 = 0x08000000;

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }
fn wstr_of(w: &[u16]) -> String { String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]) }

static LNK_CACHE: std::sync::OnceLock<Mutex<HashMap<String, String>>> = std::sync::OnceLock::new();
fn cached_lnk_target(lnk: &[u16]) -> String {
    let key = wstr_of(lnk);
    let cache = LNK_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) { return v; }
    let t = unsafe { crate::apps::lnk_target(lnk) };
    if let Ok(mut c) = cache.lock() { c.insert(key, t.clone()); }
    t
}

pub(crate) unsafe fn exec_program(exe: &str, args: &[&str]) {
    unsafe {
        AllowSetForegroundWindow(u32::MAX);
        let _ = Command::new(exe).args(args).creation_flags(NO_WINDOW).spawn();
    }
}

unsafe fn switcher_pid_of(w: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(w, &mut pid); }
    pid
}

pub(crate) unsafe fn next_monitor_local(w: HWND) {
    unsafe {
        if w.is_null() { return; }
        let cur = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
        struct EnumCtx { mons: Vec<(HMONITOR, RECT)> }
        unsafe extern "system" fn cb(hm: HMONITOR, _dc: HDC, _rc: *mut RECT, data: LPARAM) -> i32 {
            let c = &mut *(data as *mut EnumCtx);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hm, &mut mi) != 0 { c.mons.push((hm, mi.rcMonitor)); }
            1
        }
        let mut ctx = EnumCtx { mons: Vec::new() };
        EnumDisplayMonitors(null_mut(), null(), Some(cb), &mut ctx as *mut _ as isize);
        if ctx.mons.len() < 2 { return; }
        let idx = ctx.mons.iter().position(|m| m.0 == cur).unwrap_or(0);
        let next = ctx.mons[(idx + 1) % ctx.mons.len()].1;
        let mut wr = RECT::default();
        GetWindowRect(w, &mut wr);
        let mut mi_cur: MONITORINFO = std::mem::zeroed();
        mi_cur.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(cur, &mut mi_cur);
        let wwidth = wr.right - wr.left;
        let nwidth = next.right - next.left;
        let rel = if mi_cur.rcMonitor.right > mi_cur.rcMonitor.left {
            (wr.left - mi_cur.rcMonitor.left) as f32 / (mi_cur.rcMonitor.right - mi_cur.rcMonitor.left) as f32
        } else { 0.0 };
        let nx = next.left + (rel * nwidth as f32) as i32;
        let ny = next.top + (wr.top - mi_cur.rcMonitor.top).clamp(0, (next.bottom - next.top - (wr.bottom - wr.top)).max(0));
        SetWindowPos(w, null_mut(), nx, ny, wwidth.min(nwidth), wr.bottom - wr.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub(crate) unsafe fn switcher_app_menu(owner: HWND, target: HWND, x: i32, y: i32) {
    use winrust_common::menu as wm;
    const ID_OPEN: u32 = 1;
    const ID_PIN: u32 = 2;
    const ID_START: u32 = 3;
    const ID_MON: u32 = 4;
    const ID_CLOSE: u32 = 5;
    const ID_KILL: u32 = 6;

    if target.is_null() || unsafe { IsWindow(target) } == 0 { return; }
    let exe = unsafe { crate::apps::exe_of(target) };
    let file_name = std::path::Path::new(&exe).file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let pin_links: Vec<Vec<u16>> = crate::bar_state::PINS.with_borrow(|p| p.iter().map(|x| x.lnk.clone()).collect());
    let pin_targets: Vec<String> = pin_links.iter().map(|lnk| cached_lnk_target(lnk)).collect();
    let pin_hit = if exe.is_empty() { None } else {
        pin_targets.iter().position(|t| t == &exe || (!t.is_empty() && !file_name.is_empty() && t.ends_with(&format!("\\{file_name}"))))
    };
    let launch = match pin_hit {
        Some(i) => pin_links.get(i).map(|lnk| wstr_of(lnk)).unwrap_or_else(|| exe.clone()),
        None => exe.clone(),
    };
    let mut title: String = unsafe {
        let mut b = [0u16; 256];
        let n = GetWindowTextW(target, b.as_mut_ptr(), 256).max(0) as usize;
        String::from_utf16_lossy(&b[..n])
    };
    if title.is_empty() {
        title = std::path::Path::new(&exe).file_stem().unwrap_or_default().to_string_lossy().to_string();
    }
    let sub = if file_name.is_empty() { launch.clone() } else { file_name.clone() };

    let mut m = wm::Menu::new();
    m.head(wm::Icon::None, &title, &sub);
    if !launch.is_empty() {
        m.item(ID_OPEN, "\u{E710}", t!("Новое окно", "New window", ja: "新しいウィンドウ", pt: "Nova janela", zh: "新建窗口"));
    }
    if !exe.is_empty() {
        if pin_hit.is_some() {
            m.item(ID_PIN, "\u{E77A}", t!("Открепить от панели", "Unpin from the bar", ja: "バーから固定を外す", pt: "Desafixar da barra", zh: "从任务栏取消固定"));
        } else {
            m.item(ID_PIN, "\u{E734}", t!("Закрепить на панели", "Pin to the bar", ja: "バーに固定する", pt: "Fixar na barra", zh: "固定到任务栏"));
        }
        if !launch.is_empty() {
            let s = crate::xstart::start_pinned(&launch);
            m.item(ID_START, "\u{E180}", if s { t!("Убрать из Пуска", "Remove from Start", ja: "スタートから削除", pt: "Remover do Iniciar", zh: "从开始菜单移除") } else { t!("Добавить в Пуск", "Add to Start", ja: "スタートに追加", pt: "Adicionar ao Iniciar", zh: "添加到开始菜单") });
        }
    }
    if unsafe { GetSystemMetrics(SM_CMONITORS) } > 1 {
        m.item(ID_MON, "\u{E7F4}", t!("На следующий монитор", "Move to the next monitor", ja: "次のモニターへ移動", pt: "Mover para o próximo monitor", zh: "移到下一个显示器"));
    }
    m.sep();
    m.item(ID_CLOSE, "\u{E8BB}", t!("Закрыть окно", "Close window", ja: "ウィンドウを閉じる", pt: "Fechar janela", zh: "关闭窗口")).hint("Alt+F4");
    m.item(ID_KILL, "\u{E711}", t!("Завершить процесс", "End process", ja: "プロセスを終了", pt: "Finalizar processo", zh: "结束进程")).danger();
    if !launch.is_empty() && std::path::Path::new(&launch).exists() {
        if let Some(sh) = wm::Shell::items(owner, &[launch.as_str()]) {
            m.sep();
            m.shell(sh).hide_verbs(&["open"]);
        }
    }

    match crate::xstart::ctx_popup(owner, m, wm::At::Point(x, y)) {
        wm::Pick::Item(ID_OPEN) if !launch.is_empty() => unsafe { crate::open(&wide(&launch)) },
        wm::Pick::Item(ID_PIN) => unsafe {
            match pin_hit {
                Some(p) => crate::pins::unpin(p),
                None => crate::pins::pin_exe(&exe, &crate::pins::proc_args(switcher_pid_of(target), &exe)),
            }
            crate::refresh_buttons();
        },
        wm::Pick::Item(ID_START) if !launch.is_empty() => crate::xstart::start_toggle(&launch),
        wm::Pick::Item(ID_MON) => unsafe { next_monitor_local(target) },
        wm::Pick::Item(ID_CLOSE) => unsafe { crate::close_window(target) },
        wm::Pick::Item(ID_KILL) => unsafe {
            let pid = switcher_pid_of(target);
            if pid != 0 {
                let p = OpenProcess(1, 0, pid);
                if p.is_null() || TerminateProcess(p, 1) == 0 {
                    let tk = wide(&winrust_common::system_tool("taskkill.exe").to_string_lossy());
                    ShellExecuteW(null_mut(), wide("runas").as_ptr(), tk.as_ptr(), wide(&format!("/F /T /PID {pid}")).as_ptr(), null(), SW_HIDE);
                }
                if !p.is_null() { CloseHandle(p); }
            }
        },
        _ => {}
    }
}
