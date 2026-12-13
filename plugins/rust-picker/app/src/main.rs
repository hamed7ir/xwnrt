//! rust-picker: WinRust's file picker (open, save, pick a folder), for other programs through winrust_picker.dll.
//!
//!   rust-picker.exe --proxy <hwnd> --owner <hwnd>   started by the DLL inside a program (it sends the request)
//!   rust-picker.exe --test open|save|folder [--multi] [--out file]  a picker without a program (prints / writes
//!                                                     what was picked)
//!   rust-picker.exe --register [dll] | --unregister | --status   turn it on / off for every program (as administrator)
// Written for WinRust RT (MIT OR Apache-2.0).
#![windows_subsystem = "windows"]

#[path = "../../proto.rs"]
mod proto;
mod files;
mod reg;
mod view;

use std::{path::PathBuf, ptr::null_mut};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Open,
    Save,
    Folder,
}

/// One of the program's own controls (IFileDialogCustomize).
#[derive(Clone)]
pub struct Ctl {
    pub id: u32,
    pub kind: u32,
    pub label: String,
    pub state: u32,
    pub prominent: bool,
    pub group: String,
    pub checked: bool,
    pub text: String,
    pub items: Vec<(u32, String, u32)>,
    pub selected: Option<u32>,
    pub edit: HWND, // CTL_EDIT: our edit box
}

/// What the program asked for.
pub struct Req {
    pub kind: Kind,
    pub options: u32,
    pub title: String,
    pub ok: String,
    pub cancel: String,
    pub name_label: String,
    pub name: String,
    pub filters: Vec<(String, String)>,
    pub filter_index: usize, // 0-based
    pub defext: String,
    pub folder: Option<PathBuf>,
    pub default_folder: Option<PathBuf>,
    pub places: Vec<(PathBuf, bool)>, // path, at the top
    pub app: String,
    pub client: String,
    pub controls: Vec<Ctl>,
    pub owner: HWND,
    pub apppid: u32,
}

/// A "ctl" / "item" / "sel" line into the control list.
pub fn control_line(v: &mut Vec<Ctl>, l: &[String]) {
    match proto::f(l, 0) {
        "ctl" => v.push(Ctl {
            id: proto::n(l, 1),
            kind: proto::n(l, 2),
            // no label of its own: its visual group's ("Encoding:" in Notepad, StartVisualGroup + AddComboBox)
            label: Some(proto::f(l, 3)).filter(|s| !s.is_empty()).unwrap_or(proto::f(l, 6)).replace('&', ""),
            state: proto::n(l, 4),
            prominent: proto::n(l, 5) != 0,
            group: proto::f(l, 6).to_string(),
            checked: proto::n(l, 7) != 0,
            text: proto::f(l, 8).to_string(),
            items: vec![],
            selected: None,
            edit: null_mut(),
        }),
        "item" => {
            let id = proto::n(l, 1);
            if let Some(c) = v.iter_mut().find(|c| c.id == id) {
                c.items.push((proto::n(l, 2), proto::f(l, 3).replace('&', ""), proto::n(l, 4)));
            }
        }
        "sel" => {
            let id = proto::n(l, 1);
            if let Some(c) = v.iter_mut().find(|c| c.id == id) {
                c.selected = Some(proto::n(l, 2));
            }
        }
        _ => {}
    }
}

fn parse_request(text: &str) -> Req {
    let mut r = Req {
        kind: Kind::Open,
        options: 0,
        title: String::new(),
        ok: String::new(),
        cancel: String::new(),
        name_label: String::new(),
        name: String::new(),
        filters: vec![],
        filter_index: 0,
        defext: String::new(),
        folder: None,
        default_folder: None,
        places: vec![],
        app: String::new(),
        client: String::new(),
        controls: vec![],
        owner: null_mut(),
        apppid: 0,
    };
    for l in proto::parse(text) {
        let v = proto::f(&l, 1).to_string();
        match proto::f(&l, 0) {
            "kind" => r.kind = if v == "save" { Kind::Save } else { Kind::Open },
            "options" => r.options = proto::n(&l, 1),
            "title" => r.title = v,
            "ok" => r.ok = v,
            "cancel" => r.cancel = v,
            "namelabel" => r.name_label = v.replace('&', ""),
            "name" => r.name = v,
            "defext" => r.defext = v.trim_start_matches('.').to_string(),
            "folder" => r.folder = Some(PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty()),
            "defaultfolder" => r.default_folder = Some(PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty()),
            "filter" => r.filters.push((v, proto::f(&l, 2).to_string())),
            "filterindex" => r.filter_index = (proto::n(&l, 1) as usize).saturating_sub(1),
            "place" => r.places.push((PathBuf::from(v), proto::f(&l, 2) == "top")),
            "app" => r.app = v,
            "client" => r.client = v,
            "owner" => r.owner = v.parse::<isize>().unwrap_or(0) as HWND,
            "apppid" => r.apppid = proto::n(&l, 1),
            "ctl" | "item" | "sel" => control_line(&mut r.controls, &l),
            _ => {}
        }
    }
    if r.options & view::FOS_PICKFOLDERS != 0 {
        r.kind = Kind::Folder;
    }
    r
}

/// The picker without a program: what a typical program would ask (two file types, an encoding box).
fn test_request(mode: &str, multi: bool) -> String {
    let mut s = proto::line(&["kind", if mode == "save" { "save" } else { "open" }]);
    let mut opts = if mode == "save" { view::FOS_OVERWRITEPROMPT | view::FOS_PATHMUSTEXIST } else { view::FOS_FILEMUSTEXIST | view::FOS_PATHMUSTEXIST };
    if mode == "folder" {
        opts |= view::FOS_PICKFOLDERS;
    }
    if multi {
        opts |= view::FOS_ALLOWMULTISELECT;
    }
    s += &proto::line(&["options", &format!("0x{opts:x}")]);
    s += &proto::line(&["filter", "Text Documents (*.txt)", "*.txt"]);
    s += &proto::line(&["filter", "All Files (*.*)", "*.*"]);
    s += &proto::line(&["defext", "txt"]);
    if mode == "save" {
        s += &proto::line(&["name", "*.txt"]);
    }
    if let Ok(d) = std::env::var("PICKER_TEST_FOLDER") {
        s += &proto::line(&["folder", &d]);
    }
    s += &proto::line(&["app", "rust-picker-test"]);
    s += &proto::line(&["ctl", "1", &proto::CTL_COMBO.to_string(), "&Encoding:", "3", "1", "", "0", ""]);
    for (i, n) in ["ANSI", "UTF-16 LE", "UTF-16 BE", "UTF-8"].iter().enumerate() {
        s += &proto::line(&["item", "1", &i.to_string(), n, "3"]);
    }
    s += &proto::line(&["sel", "1", "3"]);
    s
}

fn main() {
    winrust_common::scrollbars::install(); // winrust-rt: dark scrollbars on every list or tree this thread makes (Windows before 1809)
    winrust_common::glass::set_app(winrust_common::glass::Part::Picker); // winrust-rt: its own glass switch
    let args: Vec<String> = std::env::args().collect();
    let flag = |f: &str| args.iter().position(|a| a == f);
    let value = |f: &str| flag(f).and_then(|i| args.get(i + 1)).cloned();
    unsafe {
        // the command-line modes print into the console they were started from
        windows_sys::Win32::System::Console::AttachConsole(u32::MAX);
    }
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
    if flag("--register").is_some() {
        let dll = value("--register").filter(|v| !v.starts_with("--")).map(PathBuf::from).unwrap_or_else(|| here.join("winrust_picker.dll"));
        std::process::exit(reg::register(&dll));
    }
    if flag("--unregister").is_some() {
        std::process::exit(reg::unregister());
    }
    if flag("--status").is_some() {
        std::process::exit(reg::status());
    }
    if flag("--selftest").is_some() {
        std::process::exit(reg::selftest());
    }
    unsafe {
        let mut tok = 0usize;
        let mut inp: windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput = std::mem::zeroed();
        inp.GdiplusVersion = 1;
        windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut tok, &inp, null_mut());
        windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32);
        let hwnd = view::create_window();
        if hwnd.is_null() {
            std::process::exit(1);
        }
        let (req, proxy) = match value("--proxy") {
            Some(p) => {
                let proxy = p.parse::<isize>().unwrap_or(0) as HWND;
                // hello: the proxy answers with the request (it arrives as WM_COPYDATA while we wait here)
                let me = (hwnd as isize).to_string();
                let v: Vec<u16> = me.encode_utf16().collect();
                let cds = windows_sys::Win32::System::DataExchange::COPYDATASTRUCT { dwData: proto::MSG_HELLO, cbData: (v.len() * 2) as u32, lpData: v.as_ptr() as *mut _ };
                SendMessageW(proxy, WM_COPYDATA, hwnd as usize, &cds as *const _ as isize);
                match view::take_request() {
                    Some(t) => (parse_request(&t), proxy),
                    None => std::process::exit(2),
                }
            }
            None => {
                view::OUT.with_borrow_mut(|o| *o = value("--out"));
                let mode = value("--test").unwrap_or_else(|| "open".into());
                (parse_request(&test_request(&mode, flag("--multi").is_some())), null_mut())
            }
        };
        view::show(hwnd, req, proxy);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if !view::pre_translate(&msg) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            view::apply_pending();
        }
    }
}
