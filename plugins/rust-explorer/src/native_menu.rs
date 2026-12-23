//! WinRust's background and icon menus on Explorer's real desktop, without injecting into Explorer.
//! A low-level mouse hook forwards only desktop right-clicks to this process.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::{cell::Cell, io::Write, ptr::null_mut, sync::atomic::{AtomicBool, AtomicUsize}};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern, UIA_LegacyIAccessiblePatternId, UIA_ListItemControlTypeId, UIA_SelectionItemPatternId};
use windows_sys::Win32::{System::Threading::CreateMutexW, UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT}};

const OPEN: u32 = WM_APP + 70;
const CANCEL: u32 = WM_APP + 71;
const CLASS: &str = "WinRustNativeDesktopMenu";
static NATIVE: AtomicBool = AtomicBool::new(false);
static EAT_LEFT: AtomicBool = AtomicBool::new(false);
static MENU_STATE: AtomicUsize = AtomicUsize::new(0); // 0 idle, 1 preparing, 2 open

pub fn mode() -> bool { NATIVE.load(Relaxed) }

pub(super) fn log(text: &str) {
    let Some(base) = env::var_os("ProgramData") else { return };
    let dir = PathBuf::from(base).join("WinRust");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("desktop-menu.log");
    if path.metadata().is_ok_and(|m| m.len() > 64 * 1024) { let _ = fs::remove_file(&path); }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) { let _ = writeln!(f, "{text}"); }
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

fn desktop_target(h: HWND) -> bool {
    unsafe {
        let shell = GetShellWindow();
        if h.is_null() || shell.is_null() { return false; }
        let (mut shell_pid, mut pid) = (0, 0);
        GetWindowThreadProcessId(shell, &mut shell_pid);
        GetWindowThreadProcessId(h, &mut pid);
        if pid == 0 || pid != shell_pid { return false; }
        let root = GetAncestor(h, GA_ROOT);
        matches!(class_of(root).as_str(), "Progman" | "WorkerW")
    }
}

struct Click { x: i32, y: i32 }
thread_local! {
    static PENDING: RefCell<Option<Click>> = const { RefCell::new(None) };
    static AUTOMATION: RefCell<Option<IUIAutomation>> = const { RefCell::new(None) };
    static SELECTED_ICON: Cell<Option<(HWND, usize)>> = const { Cell::new(None) };
}

fn automation() -> Option<IUIAutomation> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    AUTOMATION.with_borrow_mut(|cached| {
        if cached.is_none() {
            *cached = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
        }
        cached.clone()
    })
}

unsafe fn open_pending(h: HWND, click: Click) {
    if MENU_STATE.compare_exchange(0, 1, Relaxed, Relaxed).is_err() {
        log("desktop menu: ignored a click while another menu was pending or open");
        return;
    }
    struct Idle;
    impl Drop for Idle {
        fn drop(&mut self) { MENU_STATE.store(0, Relaxed); }
    }
    let _idle = Idle;
    SELECTED_ICON.set(None);
    let item = icon_at(click.x, click.y).and_then(|name| item_path(&name));
    MENU_STATE.store(2, Relaxed);
    match item {
        Some(path) if is_bin(&path) => {
            log("desktop menu: opening WinRust Recycle Bin menu");
            ctx::bin_menu(h);
        }
        Some(path) => {
            log("desktop menu: opening WinRust icon menu");
            ctx::item_menu(h, &cur_dir(), &[path]);
        }
        None => {
            log("desktop menu: opening WinRust background menu");
            ctx::bg_menu(h);
        }
    }
    log("desktop menu: closed");
}

unsafe extern "system" fn mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && matches!(wp as u32, WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK) {
        // A no-activate popup cannot rely on Explorer delivering its outside click. Close it here and swallow that whole click.
        if EAT_LEFT.load(Relaxed) {
            if wp as u32 == WM_LBUTTONUP { EAT_LEFT.store(false, Relaxed); }
            return 1;
        }
        if wp as u32 == WM_LBUTTONDOWN && MENU_STATE.load(Relaxed) == 2 {
            let m = &*(lp as *const MSLLHOOKSTRUCT);
            if class_of(WindowFromPoint(m.pt)) != "WinRustMenu" {
                let owner = FindWindowW(w(CLASS).as_ptr(), ptr::null());
                if !owner.is_null() {
                    EAT_LEFT.store(true, Relaxed);
                    PostMessageW(owner, CANCEL, 0, 0);
                    return 1;
                }
            }
        }
    }
    if code >= 0 && matches!(wp as u32, WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK) && GetKeyState(VK_SHIFT as i32) >= 0 {
        let m = &*(lp as *const MSLLHOOKSTRUCT);
        if desktop_target(WindowFromPoint(m.pt)) {
            // Explorer opens its menu on button-down. Swallow the whole click so two modal menus never compete.
            if wp as u32 == WM_RBUTTONUP {
                let owner = FindWindowW(w(CLASS).as_ptr(), ptr::null());
                if !owner.is_null() {
                    match MENU_STATE.load(Relaxed) {
                        2 => { PostMessageW(owner, CANCEL, 0, 0); }
                        0 => {
                            let click = Box::new(Click { x: m.pt.x, y: m.pt.y });
                            let raw = Box::into_raw(click);
                            if PostMessageW(owner, OPEN, raw as usize, 0) == 0 { drop(Box::from_raw(raw)); }
                        }
                        _ => {}
                    }
                }
            }
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

unsafe fn hook_thread() {
    let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(ptr::null()), 0);
    if hook.is_null() {
        log("desktop menu: mouse hook failed");
        return;
    }
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    UnhookWindowsHookEx(hook);
}

fn icon_at(x: i32, y: i32) -> Option<String> {
    unsafe {
        let automation = automation()?;
        let pt = windows::Win32::Foundation::POINT { x, y };
        let element = automation.ElementFromPoint(pt).ok()?;
        if element.CurrentControlType().ok()? != UIA_ListItemControlTypeId { return None; }
        let name = element.CurrentName().ok()?.to_string();
        // The swallowed right-button down never reaches Explorer, so select the item explicitly before showing its menu.
        let mut selected = element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            .and_then(|pattern| pattern.Select()).is_ok();
        if !selected {
            selected = element.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                .and_then(|pattern| pattern.Select(3)).is_ok(); // SELFLAG_TAKESELECTION | SELFLAG_TAKEFOCUS
        }
        if selected {
            let view = def_view();
            if !view.is_null() {
                let list = FindWindowExW(view, null_mut(), w("SysListView32").as_ptr(), ptr::null());
                if let Some(index) = selected_index(list) { SELECTED_ICON.set(Some((list, index))); }
            }
        }
        log(&format!("desktop menu: icon selection name={name:?} selected={selected}"));
        Some(name)
    }
}

pub fn rename_selected() {
    if let Some((list, index)) = SELECTED_ICON.take() {
        unsafe {
            if selected_index(list) == Some(index) {
                SetForegroundWindow(GetAncestor(list, GA_ROOT));
                PostMessageW(list, LVM_EDITLABELW, index, 0);
            }
        }
    }
}

unsafe fn selected_index(list: HWND) -> Option<usize> {
    let mut index = 0;
    (IsWindow(list) != 0 && SendMessageTimeoutW(list, LVM_GETNEXTITEM, usize::MAX,
        LVNI_SELECTED as isize, SMTO_ABORTIFHUNG, 100, &mut index) != 0 && index as isize >= 0).then_some(index)
}

fn item_path(name: &str) -> Option<PathBuf> {
    if ["Корзина", "Recycle Bin", "ごみ箱", "Lixeira", "回收站"].contains(&name) { return Some(PathBuf::from(BIN)); }
    if ["Этот компьютер", "Компьютер", "This PC", "Computer", "PC", "Este Computador", "此电脑"].contains(&name) { return Some(PathBuf::from("shell:MyComputerFolder")); }
    for dir in sh::desktop_dirs() {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let stem = Path::new(&file).file_stem().map_or("", |s| s.to_str().unwrap_or(""));
            if file == name || shown_name(&file, true) == name || stem == name { return Some(entry.path()); }
        }
    }
    None
}

unsafe extern "system" fn owner_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        OPEN => {
            let click = *Box::from_raw(wp as *mut Click);
            PENDING.replace(Some(click));
            // Do not call UI Automation or shell COM until Explorer has returned from the low-level hook.
            SetTimer(h, 1, 50, None);
            0
        }
        WM_TIMER if wp == 1 => {
            KillTimer(h, 1);
            if let Some(click) = PENDING.take() { open_pending(h, click); }
            0
        }
        WM_TIMER if wp == 2 => {
            KillTimer(h, 2);
            if MENU_STATE.load(Relaxed) == 0 { let _ = automation(); }
            0
        }
        CANCEL => {
            log("desktop menu: cancel requested");
            winrust_common::menu::cancel();
            0
        }
        WM_CLOSE => { DestroyWindow(h); 0 }
        WM_DESTROY => { PostQuitMessage(0); 0 }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn def_view() -> HWND {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_null() { return null_mut(); }
        let view = FindWindowExW(shell, null_mut(), w("SHELLDLL_DefView").as_ptr(), ptr::null());
        if !view.is_null() { return view; }
        let (mut shell_pid, mut worker) = (0, null_mut());
        GetWindowThreadProcessId(shell, &mut shell_pid);
        loop {
            worker = FindWindowExW(null_mut(), worker, w("WorkerW").as_ptr(), ptr::null());
            if worker.is_null() { return null_mut(); }
            let mut pid = 0;
            GetWindowThreadProcessId(worker, &mut pid);
            if pid == shell_pid {
                let view = FindWindowExW(worker, null_mut(), w("SHELLDLL_DefView").as_ptr(), ptr::null());
                if !view.is_null() { return view; }
            }
        }
    }
}

pub fn refresh() {
    let view = def_view();
    if view.is_null() {
        log("desktop menu: Refresh could not find Explorer's desktop view");
    } else {
        let posted = unsafe { PostMessageW(view, WM_COMMAND, 28931, 0) }; // the shell view's Refresh command
        log(&format!("desktop menu: Refresh posted={posted}"));
    }
}

pub fn run() {
    unsafe {
        let mutex = CreateMutexW(ptr::null(), 0, w("Local\\WinRustNativeDesktopMenu").as_ptr());
        if mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS { return; }
        NATIVE.store(true, Relaxed);
        DESKTOP.store(true, Relaxed);
        if let Some(dir) = sh::desktop_dirs().into_iter().next() { ST.with_borrow_mut(|st| st.dir = dir); }
        ui::init_scale();
        ui::gdiplus_start();
        ui::dark_mode();
        let inst = GetModuleHandleW(ptr::null());
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(owner_proc), hInstance: inst, lpszClassName: w(CLASS).as_ptr(), ..std::mem::zeroed() });
        let owner = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w(CLASS).as_ptr(), w(CLASS).as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), inst, ptr::null());
        if owner.is_null() {
            log("desktop menu: owner window failed");
            return;
        }
        log("desktop menu: host started");
        SetTimer(owner, 2, 250, None);
        std::thread::spawn(|| hook_thread());
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        CloseHandle(mutex);
    }
}
