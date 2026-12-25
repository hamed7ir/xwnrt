#![windows_subsystem = "windows"]
#[macro_use]
extern crate winrust_common;
mod app;
mod boost;
mod data;
mod draw;
mod gpu;
mod hw;
mod model;
mod net;
mod perf;
mod res;
mod startup;
mod store;
mod suspect;
mod sys;
mod ui;

use app::*;
use data::*;
use model::*;
use native_windows_gui as nwg;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};
use ui::*;
use winapi::um::winuser::*;

const MSG_SHOW_PAGE: u32 = WM_APP + 42; // winrust-rt: a second start asks the running copy for Startup or Performance.

/// Самопроверка ETW: сессия + трафик через localhost + чтение счётчиков своего процесса. Результат — в файл.
fn net_selftest(out: &str) {
    use std::io::{Read, Write};
    let report = (|| -> Result<String, String> {
        let ses = net::start().ok_or(t!("не удалось запустить ETW-сессию (нужны права администратора)", "could not start the ETW session (administrator rights needed)", ja: "ETW セッションを開始できませんでした (管理者権限が必要です)", pt: "não foi possível iniciar a sessão ETW (são necessários direitos de administrador)", zh: "无法启动 ETW 会话（需要管理员权限）"))?;
        std::thread::sleep(Duration::from_millis(500));
        let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let addr = l.local_addr().map_err(|e| e.to_string())?;
        let srv = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = vec![0u8; 100_000];
            let mut got = 0;
            while got < 200_000 {
                match c.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got += n,
                }
            }
        });
        let mut c = std::net::TcpStream::connect(addr).map_err(|e| e.to_string())?;
        c.write_all(&vec![7u8; 200_000]).map_err(|e| e.to_string())?;
        drop(c);
        let _ = srv.join();
        std::thread::sleep(Duration::from_secs(2));
        let me = std::process::id();
        let all = net::drain();
        net::stop(ses);
        let (rx, tx) = all.get(&me).copied().unwrap_or((0, 0));
        Ok(tf!("pid={me} принято={rx} отправлено={tx} процессов_в_данных={}", "pid={me} received={rx} sent={tx} processes_in_data={}", ja: "pid={me} 受信={rx} 送信={tx} データ内のプロセス={}", pt: "pid={me} recebido={rx} enviado={tx} processos_nos_dados={}", zh: "pid={me} received={rx} sent={tx} processes_in_data={}", all.len()))
    })();
    let _ = std::fs::write(out, report.unwrap_or_else(|e| tf!("ОШИБКА: {e}", "ERROR: {e}", ja: "エラー: {e}", pt: "ERRO: {e}", zh: "错误：{e}")));
}

fn xy(l: isize) -> (i32, i32) {
    ((l & 0xFFFF) as i16 as i32, ((l >> 16) & 0xFFFF) as i16 as i32)
}

/// Если диспетчер уже запущен (именованный мьютекс жив), показывает его окно (даже спрятанное в трей) и возвращает true.
/// Мьютекс держится до конца процесса: его хэндл намеренно не закрываем.
fn bring_running_forward(hidden: bool, asked: usize) -> bool {
    use winapi::um::{errhandlingapi::GetLastError, synchapi::CreateMutexW};
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    unsafe {
        CreateMutexW(std::ptr::null_mut(), 0, w("Local\\RTaskMgrWindow").as_ptr());
        if GetLastError() != winapi::shared::winerror::ERROR_ALREADY_EXISTS {
            return false;
        }
        if hidden && asked == 0 {
            return true; // автозагрузка, а диспетчер уже открыт: второй значок в трее не нужен
        }
        let title = w(t!("Диспетчер задач", "Task Manager", ja: "タスク マネージャー", pt: "Gerenciador de Tarefas", zh: "任务管理器"));
        let h = FindWindowW(w("NativeWindowsGuiWindow").as_ptr(), title.as_ptr());
        if h.is_null() {
            return false; // окна не нашли (у первой копии другой язык): лучше второе окно, чем никакого
        }
        ShowWindow(h, if IsIconic(h) != 0 { SW_RESTORE } else { SW_SHOW });
        winrust_common::fg::force(h as _); // a plain SetForegroundWindow is refused over another app's window (#272)
        if asked != 0 {
            PostMessageW(h, MSG_SHOW_PAGE, asked, 0);
        }
        true
    }
}

fn main() {
    winrust_common::pgo::init(); // winrust-rt: periodic PGO profile flush on instrumented builds
    winrust_common::scrollbars::install(); // winrust-rt: dark scrollbars on every list or tree this thread makes (Windows before 1809)
    winrust_common::glass::set_app(winrust_common::glass::Part::TaskManager); // winrust-rt: its own glass switch
    if let Some(i) = std::env::args().position(|a| a == "--net-selftest")
        && let Some(out) = std::env::args().nth(i + 1) {
            return net_selftest(&out);
        }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // установщик при удалении: вернуть всё, что включили на странице «Ускорение» (код выхода 1 = что-то не вернулось)
    if args.first().is_some_and(|a| a == "--undo-speed") {
        let errs = boost::undo_all();
        for e in &errs {
            eprintln!("{e}");
        }
        std::process::exit(!errs.is_empty() as i32);
    }
    // повторный вызов с правами администратора из start_real_taskmgr: только открыть системный диспетчер
    if args.first().is_some_and(|a| a == "--real-taskmgr") {
        sys::start_real_taskmgr(&args[1..].join(" "), false);
        return;
    }
    let ifeo = sys::taskmgr_args(&args); // Some = нас запустили вместо taskmgr.exe
    let mut asked = ifeo.as_deref().map_or(0, sys::requested_page);
    // Без прав администратора диспетчер не закроет защищённые процессы (Malwarebytes и т.п.): перезапускаемся через
    // задачу планировщика — с правами и без UAC. "--tray" и запрошенную страницу передаём файлами: у задачи нет аргументов.
    let (tray_flag, page_flag) = (store::dir().join("tray.flag"), store::dir().join("page.flag"));
    if !sys::is_admin() {
        if args.iter().any(|a| a == "--tray") {
            let _ = std::fs::create_dir_all(store::dir());
            let _ = std::fs::write(&tray_flag, "");
        }
        if asked != 0 {
            let _ = std::fs::create_dir_all(store::dir());
            let _ = std::fs::write(&page_flag, asked.to_string());
        }
        if sys::run_elevated_task() {
            return;
        }
        let _ = std::fs::remove_file(&tray_flag);
        let _ = std::fs::remove_file(&page_flag);
    } else if asked == 0 {
        // winrust-rt: the scheduled copy receives the first process's page; a stale file is not a new request.
        let fresh = std::fs::metadata(&page_flag).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() < 30));
        let text = std::fs::read_to_string(&page_flag).unwrap_or_default();
        let _ = std::fs::remove_file(&page_flag);
        if fresh {
            asked = text.trim().parse().unwrap_or(0);
        }
    }
    // Мы подменяем системный диспетчер: если упадём, Ctrl+Shift+Esc не должен остаться без ответа.
    // (panic = "abort" всё равно сначала вызывает этот хук.)
    let fallback_args = ifeo.clone().unwrap_or_default();
    std::panic::set_hook(Box::new(move |info| {
        let dir = store::dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("crash.log"), format!("{info}\n{}", std::backtrace::Backtrace::force_capture()));
        sys::start_real_taskmgr(&fallback_args, true);
    }));
    let hidden = args.iter().any(|a| a == "--tray") || (sys::is_admin() && std::fs::remove_file(&tray_flag).is_ok()); // запуск из автозагрузки: сразу в трей
    if bring_running_forward(hidden, asked) {
        return; // одно окно, как у системного диспетчера: каждый Ctrl+Shift+Esc не плодит копии (#172)
    }
    nwg::enable_visual_styles();
    nwg::init().expect("не удалось инициализировать Win32");
    let scale = nwg::scale_factor();
    let mut font = nwg::Font::default();
    nwg::Font::builder().family("Segoe UI").size(17).build(&mut font).unwrap();
    nwg::Font::set_global_default(Some(font));

    store::trim_history(10_080);
    let cfg = store::load();
    // winrust-rt: `/startup` and `/performance` open the requested page, including after scheduled elevation.
    let page = match asked {
        sys::SHOW_STARTUP => Page::Startup,
        sys::SHOW_PERFORMANCE => Page::Performance,
        _ => NAV.get(cfg.view).map_or(Page::Processes, |n| n.0),
    };

    // иконки из ресурса exe (id 1); если ресурса нет — системная
    let embed = nwg::EmbedResource::load(None).ok();
    let load_icon = |out: &mut nwg::Icon, size: (u32, u32)| {
        let ok = embed.as_ref().is_some_and(|e| nwg::Icon::builder().source_embed(Some(e)).source_embed_id(1).size(Some(size)).build(out).is_ok());
        if !ok {
            nwg::Icon::builder().source_system(Some(nwg::OemIcon::Information)).build(out).unwrap();
        }
    };
    let (mut icon_big, mut tray_icon) = (nwg::Icon::default(), nwg::Icon::default());
    load_icon(&mut icon_big, (32, 32));
    load_icon(&mut tray_icon, (16, 16));

    let mut win = nwg::Window::default();
    nwg::Window::builder()
        .flags(nwg::WindowFlags::MAIN_WINDOW) // winrust-rt: never WS_VISIBLE at build; revealed once painted via CloakGuard below
        .icon(Some(&icon_big))
        .size((cfg.size.0 as i32, cfg.size.1 as i32))
        .position(cfg.pos)
        .title(t!("Диспетчер задач", "Task Manager", ja: "タスク マネージャー", pt: "Gerenciador de Tarefas", zh: "任务管理器"))
        .build(&mut win)
        .unwrap();
    // winrust-rt: the settings-style caption (common\client_frame): the subclass swallows the native
    // frame and the app paints its own (icon, title, min/max/close) at the top of the client area
    if let Some(h) = win.handle.hwnd() {
        unsafe { winrust_common::client_frame::init(h as _, (96.0 * scale).round().max(1.0) as i32) };
    }
    let mut search = nwg::TextInput::default();
    nwg::TextInput::builder()
        .parent(&win)
        .placeholder_text(Some(t!("Введите имя, издателя или PID для поиска", "Type a name, publisher or PID to search", ja: "名前、発行元、または PID を入力して検索", pt: "Digite um nome, editor ou PID para pesquisar", zh: "输入名称、发布者或 PID 进行搜索")))
        .flags(nwg::TextInputFlags::VISIBLE | nwg::TextInputFlags::TAB_STOP)
        .position((0, 0))
        .size((300, 20))
        .build(&mut search)
        .unwrap();
    // winrust-rt: make the search edit a layered control so Windows' blur kinds keep this window per-pixel
    // glass (the solid search rect comes from glass_bands instead); without this the whole window goes solid
    let mut search_solid = true;
    if let Some(e) = search.handle.hwnd() {
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongW, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongW, WS_EX_LAYERED};
            let e = e as windows_sys::Win32::Foundation::HWND;
            let style = GetWindowLongW(e, GWL_EXSTYLE);
            SetWindowLongW(e, GWL_EXSTYLE, style | WS_EX_LAYERED as i32);
            search_solid = SetLayeredWindowAttributes(e, 0, 255, LWA_ALPHA) == 0;
            if search_solid {
                SetWindowLongW(e, GWL_EXSTYLE, style);
            }
        }
    }
    #[allow(deprecated)] // the plain WM_TIMER is all a 1-second refresh needs; AnimationTimer runs its own thread
    let mut timer = nwg::Timer::default();
    #[allow(deprecated)]
    nwg::Timer::builder().parent(&win).interval(1000).stopped(false).build(&mut timer).unwrap();
    let mut tray = nwg::TrayNotification::default();
    nwg::TrayNotification::builder().parent(&win).icon(Some(&tray_icon)).tip(Some(t!("Диспетчер задач (Rust)", "Task Manager (Rust)", ja: "タスク マネージャー (Rust)", pt: "Gerenciador de Tarefas (Rust)", zh: "任务管理器（Rust）"))).build(&mut tray).unwrap();

    let ui = Ui {
        page,
        nav_open: false,
        th: theme(true),
        rows: vec![],
        sel: None,
        expanded: HashSet::new(),
        sorts: HashMap::from([(Page::Processes, (cfg.sort.min(7), cfg.desc))]),
        search: String::new(),
        hit: Hit::None,
        mouse: (0, 0),
        scroll: 0.0,
        drag: None,
        perf_sel: draw::PerfKind::Cpu,
        toast: None,
        tip: None,
        lay: None,
        last_click: None,
        max_scroll: 0.0,
        tpan: None,
    };
    let app = Rc::new(App {
        win,
        search,
        timer,
        tray,
        tray_icon,
        icon_big,
        data: RefCell::new(Data::new(cfg.clone())),
        ui: RefCell::new(ui),
        fonts: Fonts::new(scale),
        scale,
        edit_brush: Cell::new(0),
        search_rect: Cell::new(R::new(0, 0, 0, 0)),
        last_tick: Cell::new(Instant::now()),
        look: Cell::new(winrust_common::glass::Look::Solid),
        search_solid: Cell::new(search_solid),
    });
    app.apply_theme();
    {
        let mut d = app.data.borrow_mut();
        match page {
            Page::Startup => d.load_startup(),
            Page::History => d.load_history(),
            _ => {}
        }
    }
    app.tick();

    // горячая клавиша Ctrl+Alt+T
    let hwnd = app.win.handle.hwnd().unwrap();
    unsafe { RegisterHotKey(hwnd, 1, (MOD_CONTROL | MOD_ALT) as u32, b'T' as u32) };

    let a = app.clone();
    let style_msg = winrust_common::style::msg();
    let _raw = nwg::bind_raw_event_handler(&app.win.handle, 0x10000, move |hwnd, msg, w, l| -> Option<isize> {
        match msg {
            // winrust-rt: the glass choice changed (WinRust's style message), or Windows' transparency / the wallpaper
            m if m == style_msg => {
                a.reglass();
                Some(0)
            }
            WM_SETTINGCHANGE => {
                a.reglass();
                None
            }
            // the blur shows what is under the window, so it follows the window
            WM_MOVE if a.look.get() == winrust_common::glass::Look::Own && winrust_common::backdrop::repaint_on_move() => {
                a.invalidate();
                None
            }
            // WinRust's live blur: a new capture of what is behind once the move ends (not on every step of a drag), and
            // as the window shows (from the tray too)
            WM_EXITSIZEMOVE if a.look.get() == winrust_common::glass::Look::Own => {
                unsafe { winrust_common::backdrop::live_capture(hwnd as _) };
                a.invalidate();
                None
            }
            WM_SHOWWINDOW if w != 0 && a.look.get() == winrust_common::glass::Look::Own => {
                unsafe { winrust_common::backdrop::live_capture(hwnd as _) };
                None
            }
            WM_PAINT => {
                a.paint(hwnd);
                Some(0)
            }
            WM_PRINTCLIENT => {
                a.print(hwnd, w as _); // winrust-rt: PrintWindow (pictures of the window) gets the same drawing
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_GETMINMAXINFO => unsafe {
                let mmi = &mut *(l as *mut MINMAXINFO);
                mmi.ptMinTrackSize = winapi::shared::windef::POINT { x: (860.0 * a.scale) as i32, y: (560.0 * a.scale) as i32 };
                Some(0)
            },
            WM_SIZE => {
                // winrust-rt: WinRust's live blur: a resize outside a drag (maximise, restore, snap) is captured at once
                if a.look.get() == winrust_common::glass::Look::Own && !winrust_common::backdrop::in_move_size() {
                    unsafe { winrust_common::backdrop::live_capture(hwnd as _) };
                }
                a.invalidate();
                None
            }
            WM_MOUSEMOVE => {
                let (x, y) = xy(l);
                a.on_mouse_move(hwnd, x, y);
                None
            }
            WM_MOUSELEAVE => {
                a.on_mouse_leave();
                None
            }
            WM_LBUTTONDOWN => {
                let (x, y) = xy(l);
                a.on_lbutton_down(hwnd, x, y);
                // nwg's raw handler runs before client_frame's subclass. Let caption-button presses
                // continue to that subclass so it records the press and its release can activate it.
                if y < winrust_common::client_frame::height(hwnd as _) { None } else { Some(0) }
            }
            WM_LBUTTONUP => {
                let (x, y) = xy(l);
                a.on_lbutton_up(hwnd, x, y);
                None
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                a.on_capture_cancel();
                None
            }
            WM_RBUTTONUP => {
                let (x, y) = xy(l);
                a.on_rbutton_up(hwnd, x, y);
                Some(0)
            }
            WM_MOUSEWHEEL => {
                a.on_wheel(((w >> 16) & 0xFFFF) as i16);
                Some(0)
            }
            WM_KEYDOWN => {
                a.on_key(hwnd, w as u32);
                None
            }
            WM_TIMER if w == 77 => {
                a.on_tip_timer(hwnd);
                Some(0)
            }
            WM_COMMAND if (w >> 16) as u32 == 0x0100 && Some(l as _) == a.search.handle.hwnd() => {
                // EN_SETFOCUS from the native search edit; keep normal NWG dispatch for the control.
                winrust_common::touch::field_focus();
                None
            }
            WM_CTLCOLOREDIT => unsafe {
                // поле поиска: цвета как у плашки в шапке
                let th = a.ui.borrow().th;
                winapi::um::wingdi::SetTextColor(w as _, th.text.c());
                winapi::um::wingdi::SetBkColor(w as _, th.panel.c());
                Some(a.edit_brush.get())
            },
            MSG_SHOW_PAGE => {
                match w {
                    sys::SHOW_STARTUP => a.go_page(Page::Startup),
                    sys::SHOW_PERFORMANCE => a.go_page(Page::Performance),
                    _ => {}
                }
                a.show_window();
                Some(0)
            }
            WM_HOTKEY if w == 1 => {
                a.show_window();
                Some(0)
            }
            _ => None,
        }
    })
    .unwrap();

    let a = app.clone();
    let _h = nwg::full_bind_event_handler(&app.win.handle, move |evt, data, handle| {
        use nwg::Event as E;
        match evt {
            E::OnWindowClose => {
                if let nwg::EventData::OnWindowClose(d) = data {
                    let (asked, to_tray) = { let c = &a.data.borrow().cfg; (c.tray_asked, c.to_tray) };
                    let to_tray = if asked { Some(to_tray) } else { a.ask_tray() };
                    if to_tray.is_none() {
                        d.close(false); // "Cancel": the window stays
                    } else if to_tray == Some(true) {
                        d.close(false);
                        a.save_settings();
                        a.win.set_visible(false);
                    } else {
                        a.quit();
                    }
                }
            }
            E::OnTimerTick => a.on_timer(),
            E::OnTextInput if handle == a.search.handle => a.on_search_changed(),
            E::OnMousePress(nwg::MousePressEvent::MousePressLeftUp) if handle == a.tray.handle => a.show_window(),
            E::OnContextMenu if handle == a.tray.handle => {
                let (x, y) = nwg::GlobalCursor::position();
                let items = a.tray_menu();
                if let Some(h) = a.win.handle.hwnd()
                    && let Some(act) = a.show_menu(h, &items, x, y)
                {
                    a.do_act(act);
                }
            }
            _ => {}
        }
    });
    if !hidden && let Some(h) = app.win.handle.hwnd() {
        // winrust-rt: reveal only after client_frame, search box, theme/glass and handlers exist and one full paint ran
        // (same DWMWA_CLOAK -> RedrawWindow -> DwmFlush -> uncloak treatment as Explorer / WinRust Settings).
        let h = h as windows_sys::Win32::Foundation::HWND;
        let guard = unsafe { winrust_common::first_show::CloakGuard::before_show(h) };
        app.win.set_visible(true);
        unsafe { guard.reveal() };
    }
    // started by a hotkey or another process: Windows may keep it behind the app in front (#272)
    if app.win.visible() && let Some(h) = app.win.handle.hwnd() {
        winrust_common::fg::force(h as _);
    }
    nwg::dispatch_thread_events();
}
