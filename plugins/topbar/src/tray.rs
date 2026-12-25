//! topbar: tray (split out of main.rs; shares its items through `super::*`).
use super::*;

/// First top-level window of the class that is not our own tray host (explorer's real taskbar).
pub(crate) unsafe fn find_other(class: &str) -> HWND {
    let (c, mut h) = (wide(class), null_mut());
    loop {
        h = FindWindowExW(null_mut(), h, c.as_ptr(), null());
        if h.is_null() || h != HOST.get() {
            return h;
        }
    }
}

/// Explorer's taskbars: the primary first (may be null), then one per other monitor. All of them: a second monitor's taskbar
/// left visible made every tick re-hide the others, which explorer then showed again (5 Hz flicker, #252).
pub(crate) unsafe fn tray() -> Vec<HWND> {
    let (c, mut h, mut v) = (wide("Shell_SecondaryTrayWnd"), null_mut(), vec![find_other("Shell_TrayWnd")]);
    loop {
        h = FindWindowExW(null_mut(), h, c.as_ptr(), null());
        if h.is_null() {
            return v;
        }
        if h != HOST.get() {
            v.push(h);
        }
    }
}

/// Tells every app to re-register its tray icon with whichever Shell_TrayWnd is found first.
pub(crate) unsafe fn announce() {
    PostMessageW(HWND_BROADCAST, RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), 0, 0);
}

pub(crate) fn hide_onedrive() -> bool {
    // topbar.cfg sits next to the exe (the launcher writes it); no file or no line = OneDrive hidden
    std::env::current_exe().ok().and_then(|e| std::fs::read_to_string(e.with_file_name("topbar.cfg")).ok()).is_none_or(|c| !c.contains("hide_onedrive=0"))
}

/// Explorer's volume, network and power icons ({7820AE73/74/75-23E3-4229-82C1-E41CB67D5B9C}): the bar draws those itself.
/// Its other icons (printer queue, Safely Remove Hardware, microphone in use) stay (#127).
fn own_icon(guid: &[u8; 16]) -> bool {
    matches!(guid[0], 0x73..=0x75) && guid[1..] == [0xAE, 0x20, 0x78, 0xE3, 0x23, 0x29, 0x42, 0x82, 0xC1, 0xE4, 0x1C, 0xB6, 0x7D, 0x5B, 0x9C]
}

/// WM_COPYDATA (dwData 1) from Shell_NotifyIcon: u32 magic, u32 NIM_*, then the platform-neutral NOTIFYICONDATA
/// (32-bit handles): hWnd@12 uID@16 uFlags@20 callback@24 hIcon@28 dwState@288 mask@292 version@808 guid@944.
pub(crate) unsafe fn tray_msg(d: &[u8]) {
    let u = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    let (op, flags, uid) = (u(4), u(20), u(16));
    let h = u(12) as i32 as isize as HWND;
    let guid: [u8; 16] = if flags & 0x20 != 0 { d[944..960].try_into().unwrap() } else { [0; 16] };
    TAPPS.with_borrow_mut(|t| {
        let pos = t.iter().position(|x| x.hwnd == h && x.uid == uid && x.guid == guid);
        match (op, pos) {
            (2, Some(i)) => {
                DestroyIcon(t.remove(i).icon);
            }
            (4, Some(i)) => t[i].ver = u(808),
            (0 | 1, _) => {
                let i = match pos {
                    Some(i) => i,
                    None if op == 1 => return, // modify of an icon we never saw
                    None => {
                        let exe = exe_of(h);
                        let n = exe.rsplit('\\').next().unwrap_or("");
                        if (n == "explorer.exe" && own_icon(&guid)) || n == "topbar.exe" || (n == "onedrive.exe" && hide_onedrive()) {
                            return; // the system's own icons are drawn by the bar itself
                        }
                        t.push(TIcon { hwnd: h, uid, guid, icon: null_mut(), cb: 0, ver: 0, hidden: false, tip: String::new(), key: n.to_string() });
                        t.len() - 1
                    }
                };
                let x = &mut t[i];
                if flags & 1 != 0 {
                    x.cb = u(24);
                }
                if flags & 2 != 0 {
                    let ic = CopyIcon(u(28) as i32 as isize as HICON);
                    if !ic.is_null() {
                        if !x.icon.is_null() {
                            DestroyIcon(x.icon);
                        }
                        x.icon = ic;
                    }
                }
                if flags & 4 != 0 {
                    let w: Vec<u16> = d[32..288].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                    x.tip = String::from_utf16_lossy(&w);
                }
                if flags & 8 != 0 && u(292) & 1 != 0 {
                    x.hidden = u(288) & 1 != 0; // NIS_HIDDEN
                }
            }
            _ => {}
        }
    });
}

/// WM_COPYDATA (dwData 3) from Shell_NotifyIconGetRect: u32 magic, u32 op, size, pad, hWnd@16 uID@20 guid@24.
/// Op 1 wants the icon's left / top, op 2 its width / height, packed in one LRESULT.
fn icon_query(d: &[u8]) -> Option<(u32, isize, u32, [u8; 16])> {
    let u = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    (d.len() >= 40).then(|| (u(4), u(16) as i32 as isize, u(20), d[24..40].try_into().unwrap()))
}

/// Tauri's tray library drops a click when Windows cannot say where the icon is (#316). None = not one of ours.
/// Packs two signed 16-bit values like MAKELONG (`Shell_NotifyIconGetRect` op 1 = left/top, op 2 = width/height).
fn pack_pair(a: i32, b: i32) -> LRESULT {
    (((a as u32) & 0xffff) | (((b as u32) & 0xffff) << 16)) as i32 as LRESULT
}

fn rect_part(r: RECT, op: u32) -> LRESULT {
    if op == 1 { pack_pair(r.left, r.top) } else { pack_pair(r.right - r.left, r.bottom - r.top) }
}

/// Slot offset along the bar from its tray start for bar slot `k` (`chev` chevron cell when visible).
fn slot_offset(k: usize, chev: i32, pitch: i32) -> i32 {
    (k as i32 + 1 - chev) * pitch
}

/// Answers `Shell_NotifyIconGetRect` with the icon's REAL drawn screen rect (in the open overflow flyout when it is there,
/// else its bar slot, else the chevron slot). Never `GetCursorPos()` as a fake point: apps anchoring their context menu or
/// custom tray flyout at `rect.bottom` would open it below the bar / dropping down instead of rising above it.
unsafe fn icon_rect(d: &[u8]) -> Option<LRESULT> {
    let (op, h, uid, guid) = icon_query(d)?;
    let idx = TAPPS.with_borrow(|t| t.iter().position(|x| if guid != [0; 16] { x.guid == guid } else { x.hwnd as isize == h && x.uid == uid }))?;
    if IsWindowVisible(TRAYFLY.get()) != 0 {
        let over = over_idx();
        if let Some(n) = over.iter().position(|&k| k == idx) {
            let fly = TRAYFLY.get();
            let (cols, _, _) = fly_size();
            let cols = cols.max(1) as i32;
            let mut tl = POINT { x: sc(8) + (n as i32 % cols) * sc(FCELL), y: sc(8) + (n as i32 / cols) * sc(FCELL) };
            let mut br = POINT { x: tl.x + sc(FCELL), y: tl.y + sc(FCELL) };
            ClientToScreen(fly, &mut tl);
            ClientToScreen(fly, &mut br);
            let r = RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y };
            return Some(rect_part(r, op));
        }
    }
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() || IsWindow(bar) == 0 {
        return None;
    }
    let l = bar_layout(bar);
    let bar_list = bar_idx();
    let chev = chev_hidden();
    let mut cr: RECT = zeroed();
    GetClientRect(bar, &mut cr);
    let pitch = sc(24);
    let mut r = if let Some(k) = bar_list.iter().position(|&ix| ix == idx) {
        let along = l.apps.0 + slot_offset(k, chev, pitch);
        if vert() { RECT { left: 0, top: along, right: cr.right, bottom: along + pitch } } else { RECT { left: along, top: 0, right: along + pitch, bottom: cr.bottom } }
    } else {
        if vert() { RECT { left: 0, top: l.apps.0, right: cr.right, bottom: l.apps.0 + pitch } } else { RECT { left: l.apps.0, top: 0, right: l.apps.0 + pitch, bottom: cr.bottom } }
    };
    let mut tl = POINT { x: r.left, y: r.top };
    let mut br = POINT { x: r.right, y: r.bottom };
    ClientToScreen(bar, &mut tl);
    ClientToScreen(bar, &mut br);
    r.left = tl.x;
    r.top = tl.y;
    r.right = br.x;
    r.bottom = br.y;
    Some(rect_part(r, op))
}

/// What ITaskbarList asks of the task band, applied to `skip`: DeleteTab (HSHELL_WINDOWDESTROYED for a window that lives
/// on) takes the window's button away, AddTab (HSHELL_WINDOWCREATED) gives it back. Closed windows are forgotten.
/// true = the window's button comes or goes.
fn taskband(skip: &mut Vec<HWND>, code: WPARAM, w: HWND, alive: impl Fn(HWND) -> bool) -> bool {
    skip.retain(|&x| alive(x));
    let had = skip.contains(&w);
    match code {
        2 if !had && alive(w) => skip.push(w),
        1 if had => skip.retain(|&x| x != w),
        _ => return false,
    }
    true
}

pub(crate) unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != 0 && msg == SH_MSG.get() {
        // ITaskbarList on the task band we named in TaskbandHWND. Tauri's skipTaskbar works this way, and Tauri sends it again
        // when the bar announces itself (TaskbarCreated), so a restarted bar learns it too.
        if SKIP.with_borrow_mut(|s| taskband(s, wp, lp as HWND, |x| IsWindow(x) != 0)) {
            let bar = BAR.load(Relaxed) as HWND;
            if !bar.is_null() && !WIN_DIRTY.replace(true) {
                SetTimer(bar, 8, 30, None);
            }
        }
        return 0;
    }
    if msg == WM_COPYDATA {
        let c = &*(lp as *const Cds);
        if c.dw == 1 && c.cb >= 964 {
            tray_msg(std::slice::from_raw_parts(c.p, c.cb as usize));
            return 1;
        }
        if c.dw == 3 && c.cb >= 40 {
            if let Some(r) = icon_rect(std::slice::from_raw_parts(c.p, c.cb as usize)) {
                return r;
            }
        }
        // SHAppBarMessage (our own bar's work-area reservation, ABM_SETSTATE...) also goes to "Shell_TrayWnd": hand it to explorer's
        // with a timeout: a hung explorer must not freeze the bar
        let mut r = 0usize;
        SendMessageTimeoutW(find_other("Shell_TrayWnd"), msg, wp, lp, SMTO_ABORTIFHUNG, 2000, &mut r);
        return r as LRESULT;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

thread_local! {
    static LAST_CLICK: Cell<(usize, u32, u32)> = const { Cell::new((0, 0, 0)) }; // (icon window, icon id, tick) of the last left click
}

/// The tray icon of a running program, matched to a pinned app's exe file name.
pub(crate) fn tray_icon_of(target: &str) -> Option<(HWND, u32, u32, u32)> {
    let name = std::path::Path::new(target).file_name()?.to_string_lossy().to_lowercase();
    TAPPS.with_borrow(|t| t.iter().find(|x| x.key == name && x.cb != 0).map(|x| (x.hwnd, x.uid, x.cb, x.ver)))
}

/// Posts the same messages explorer would for a click on the icon; the app shows its own window or menu.
pub(crate) unsafe fn tray_click(t: (HWND, u32, u32, u32), left: bool) {
    let (hwnd, uid, cb, ver) = t;
    if cb == 0 {
        return;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    AllowSetForegroundWindow(pid); // so the app can bring its popup menu to the front
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let post = |ev: u32| {
        if ver >= 4 {
            PostMessageW(hwnd, cb, ((pt.x as u32 & 0xffff) | (pt.y as u32) << 16) as usize, (ev | (uid & 0xffff) << 16) as isize);
        } else {
            PostMessageW(hwnd, cb, uid as usize, ev as isize);
        }
    };
    // what Explorer sends: the raw button messages always, plus NIN_SELECT / WM_CONTEXTMENU for version 4. Many apps open
    // only on the button-up or the double click (Steam), so NIN_SELECT alone left them dead (#115).
    let now = windows_sys::Win32::System::SystemInformation::GetTickCount();
    let prev = if left { LAST_CLICK.replace((hwnd as usize, uid, now)) } else { (0, 0, 0) };
    let double = left && (prev.0, prev.1) == (hwnd as usize, uid) && now.wrapping_sub(prev.2) <= GetDoubleClickTime();
    if double {
        LAST_CLICK.set((0, 0, 0)); // a third click starts a new pair
    }
    match (left, ver >= 4) {
        (true, v4) => {
            [WM_LBUTTONDOWN, WM_LBUTTONUP].into_iter().for_each(post);
            if v4 { post(0x400); } // NIN_SELECT
            if double { post(WM_LBUTTONDBLCLK); }
        }
        (false, v4) => {
            [WM_RBUTTONDOWN, WM_RBUTTONUP].into_iter().for_each(post);
            if v4 { post(WM_CONTEXTMENU); }
        }
    }
}

/// Indices into TAPPS of the icons kept on the bar; the rest live in the chevron flyout.
pub(crate) fn bar_idx() -> Vec<usize> {
    let shown = SHOWN.with_borrow(|s| s.clone());
    TAPPS.with_borrow(|t| t.iter().enumerate().filter(|(_, x)| !x.hidden && shown.as_ref().is_some_and(|s| s.contains(&x.key))).map(|(i, _)| i).collect())
}
/// 1 when the chevron has no icons to show and its flyout is closed; the kept icons then start in slot zero.
pub(crate) fn chev_hidden() -> i32 {
    (over_idx().is_empty() && unsafe { IsWindowVisible(TRAYFLY.get()) == 0 }) as i32
}
/// Bar slots of the tray: the chevron when it has something to show, plus the icons kept on the bar.
pub(crate) fn tray_count() -> usize {
    bar_idx().len() + 1 - chev_hidden() as usize
}

/// Indices into TAPPS of the icons only the flyout shows (everything not kept on the bar).
pub(crate) fn over_idx() -> Vec<usize> {
    let bar = bar_idx();
    TAPPS.with_borrow(|t| (0..t.len()).filter(|i| !t[*i].hidden && !bar.contains(i)).collect())
}

pub(crate) fn toggle_shown(key: &str) {
    let mut cur = SHOWN.with_borrow(|s| s.clone()).unwrap_or_else(|| TAPPS.with_borrow(|t| bar_idx().into_iter().map(|i| t[i].key.clone()).collect()));
    match cur.iter().position(|k| k == key) {
        Some(p) => drop(cur.remove(p)),
        None => cur.push(key.to_string()),
    }
    let _ = std::fs::write(appdata_file("topbar-tray.txt"), cur.join("\n"));
    SHOWN.set(Some(cur));
}

/// winrust-rt: the whole "kept on the bar" list at once (the tray page's "all" rows).
pub(crate) fn set_shown(keys: Vec<String>) {
    let _ = std::fs::write(appdata_file("topbar-tray.txt"), keys.join("\n"));
    SHOWN.set(Some(keys));
}

/// winrust-rt: the programs in the tray, one row per exe (the choice is stored per exe): key, first icon, first tooltip line.
pub(crate) fn tray_programs() -> Vec<(String, HICON, String)> {
    let mut rows: Vec<(String, HICON, String)> = vec![];
    TAPPS.with_borrow(|t| {
        for x in t.iter().filter(|x| !x.hidden) {
            if !rows.iter().any(|r| r.0 == x.key) {
                rows.push((x.key.clone(), x.icon, x.tip.lines().next().unwrap_or("").trim().to_string()));
            }
        }
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_icon_rect_query() {
        // captured from Windows 11 26300
        let mut d = vec![0x23, 0x34, 0x75, 0x34, 2, 0, 0, 0, 0x20, 0, 0, 0, 0, 0, 0, 0, 0x10, 0x02, 0x36, 0, 7, 0, 0, 0];
        assert!(icon_query(&d).is_none());
        d.resize(40, 0);
        assert_eq!(icon_query(&d), Some((2, 0x360210, 7, [0; 16])));
    }

    #[test]
    fn icon_rect_parts_pack_signed_coords_and_real_slot_offsets_not_cursor_point() {
        let r = RECT { left: -40, top: 1000, right: 8, bottom: 1036 };
        let top_left = rect_part(r, 1);
        let size = rect_part(r, 2);
        assert_eq!(top_left as i16 as i32, -40);
        assert_eq!(((top_left as u32 >> 16) & 0xffff) as u16 as i16 as i32, 1000);
        assert_eq!(size as u32 & 0xffff, 48);
        assert_eq!((size as u32 >> 16) & 0xffff, 36);
        assert_eq!(slot_offset(0, 0, 36), 36);
        assert_eq!(slot_offset(0, 1, 36), 0);
        assert_eq!(slot_offset(2, 0, 36), 108);
    }

    #[test]
    fn delete_tab_hides_and_add_tab_brings_back() {
        let (a, b, gone) = (1 as HWND, 2 as HWND, 3 as HWND);
        let alive = |x: HWND| x != gone;
        let mut skip = vec![];
        assert!(taskband(&mut skip, 2, a, alive)); // DeleteTab
        assert!(!taskband(&mut skip, 2, a, alive)); // again (Tauri repeats it on TaskbarCreated): nothing new
        assert!(!taskband(&mut skip, 1, b, alive)); // AddTab of a window that kept its button
        assert!(!taskband(&mut skip, 2, gone, alive)); // a closed window
        assert!(!taskband(&mut skip, 4, a, alive)); // ActivateTab and the rest change nothing
        assert_eq!(skip, [a]);
        assert!(taskband(&mut skip, 1, a, alive)); // AddTab
        assert!(skip.is_empty());
        skip.push(gone);
        assert!(!taskband(&mut skip, 1, b, alive));
        assert!(skip.is_empty(), "closed windows are forgotten");
    }
}

// ---------- tray overflow flyout (the chevron): every icon, click / right click work as in the real tray ----------
