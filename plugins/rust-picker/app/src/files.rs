//! What the picker lists: a folder's entries (or the drives for "This PC"), the places on the left, icons from the
//! system image list, sizes and dates as text, and the file-type patterns ("*.txt;*.log").
// Written for WinRust RT (MIT OR Apache-2.0).
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{Com::CoTaskMemFree, Time::FileTimeToSystemTime},
        UI::Shell::*,
    },
    core::GUID,
};
use winrust_common::{t, tf};

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub struct Entry {
    pub name: String,  // what is shown (drives: "Local Disk (C:)")
    pub path: PathBuf, // full path
    pub dir: bool,
    pub size: u64,
    pub time: u64, // FILETIME, UTC
    pub drive: bool,
    pub icon: Cell<i32>, // system image list index, -2 = not looked up yet
}

impl Entry {
    /// The name as typed into the file name box (drives: "C:\").
    pub fn file_name(&self) -> String {
        if self.drive { self.path.to_string_lossy().into_owned() } else { self.path.file_name().map_or_else(|| self.name.clone(), |n| n.to_string_lossy().into_owned()) }
    }
}

/// The entries of `dir` (an empty path = the drives). Hidden and system entries only with `hidden`.
pub fn list(dir: &Path, hidden: bool) -> Result<Vec<Entry>, u32> {
    if dir.as_os_str().is_empty() {
        return Ok(drives());
    }
    let mut out = Vec::new();
    let pat = w(&dir.join("*").to_string_lossy());
    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = FindFirstFileExW(pat.as_ptr(), FindExInfoBasic, &mut fd as *mut _ as *mut _, FindExSearchNameMatch, std::ptr::null(), FIND_FIRST_EX_LARGE_FETCH);
        if h == INVALID_HANDLE_VALUE {
            let e = GetLastError();
            return if e == ERROR_FILE_NOT_FOUND { Ok(out) } else { Err(e) };
        }
        loop {
            let buf = fd.cFileName; // a copy: the struct is packed on 32-bit Windows
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let name = String::from_utf16_lossy(&buf[..n]);
            let a = fd.dwFileAttributes;
            let skip = name == "." || name == ".." || (!hidden && (a & FILE_ATTRIBUTE_HIDDEN != 0 || a & FILE_ATTRIBUTE_SYSTEM != 0));
            if !skip {
                out.push(Entry {
                    path: dir.join(&name),
                    name,
                    dir: a & FILE_ATTRIBUTE_DIRECTORY != 0,
                    size: (fd.nFileSizeHigh as u64) << 32 | fd.nFileSizeLow as u64,
                    time: (fd.ftLastWriteTime.dwHighDateTime as u64) << 32 | fd.ftLastWriteTime.dwLowDateTime as u64,
                    drive: false,
                    icon: Cell::new(-2),
                });
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    Ok(out)
}

/// The drives, named like Explorer names them ("Local Disk (C:)", "SD card (D:)").
pub fn drives() -> Vec<Entry> {
    let mut v = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let ok = unsafe { SHGetFileInfoW(w(&root).as_ptr(), 0, &mut fi, size_of::<SHFILEINFOW>() as u32, SHGFI_DISPLAYNAME) } != 0;
        let dn = fi.szDisplayName; // a copy: SHFILEINFOW is packed on 32-bit Windows
        let n = dn.iter().position(|&c| c == 0).unwrap_or(0);
        let name = if ok && n > 0 { String::from_utf16_lossy(&dn[..n]) } else { root.clone() };
        v.push(Entry { name, path: PathBuf::from(&root), dir: true, size: 0, time: 0, drive: true, icon: Cell::new(-2) });
    }
    v
}

pub fn known(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let mut p = std::ptr::null_mut();
        if SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p) < 0 || p.is_null() {
            return None;
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        CoTaskMemFree(p as *const _);
        Some(PathBuf::from(s)).filter(|p| p.is_dir())
    }
}

pub struct Place {
    pub label: String,
    pub path: PathBuf, // empty = This PC
    pub glyph: &'static str,
    pub head: bool, // a section title, not a place
}

/// The left pane: This PC, the user's folders, the program's own places, folders pinned in the file manager, drives.
pub fn places(top: &[PathBuf], bottom: &[PathBuf]) -> Vec<Place> {
    let mut v = Vec::new();
    let mut add = |label: String, path: PathBuf, glyph: &'static str| v.push(Place { label, path, glyph, head: false });
    for p in top {
        add(name_of(p), p.clone(), "\u{E718}");
    }
    add(t!("Этот компьютер", "This PC").into(), PathBuf::new(), "\u{E7F8}");
    for (label, id, glyph) in [
        (t!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de Trabalho", zh: "桌面"), &FOLDERID_Desktop, "\u{E7F4}"),
        (t!("Загрузки", "Downloads", ja: "ダウンロード", pt: "Downloads", zh: "下载"), &FOLDERID_Downloads, "\u{E896}"),
        (t!("Документы", "Documents", ja: "ドキュメント", pt: "Documentos", zh: "文档"), &FOLDERID_Documents, "\u{E8A5}"),
        (t!("Изображения", "Pictures", ja: "ピクチャ", pt: "Imagens", zh: "图片"), &FOLDERID_Pictures, "\u{E91B}"),
        (t!("Музыка", "Music", ja: "ミュージック", pt: "Música", zh: "音乐"), &FOLDERID_Music, "\u{E8D6}"),
        (t!("Видео", "Videos", ja: "ビデオ", pt: "Vídeos", zh: "视频"), &FOLDERID_Videos, "\u{E714}"),
    ] {
        if let Some(p) = known(id) {
            add(label.into(), p, glyph);
        }
    }
    for p in bottom {
        add(name_of(p), p.clone(), "\u{E718}");
    }
    // the folders pinned to Quick access in rust-explorer
    let pins = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"WinRust\rust-explorer-pins.txt");
    for l in std::fs::read_to_string(pins).unwrap_or_default().lines() {
        let p = PathBuf::from(l.trim());
        if !l.trim().is_empty() && p.is_dir() {
            add(name_of(&p), p, "\u{E718}");
        }
    }
    for d in drives() {
        add(d.name.clone(), d.path.clone(), "\u{EDA2}");
    }
    v
}

pub fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

thread_local! {
    static BY_EXT: RefCell<HashMap<String, i32>> = RefCell::new(HashMap::new());
}

/// The small system image list (the icons of files, folders and drives).
pub fn image_list() -> isize {
    let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    unsafe { SHGetFileInfoW(w("C:\\").as_ptr(), 0, &mut fi, size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_SMALLICON) as isize }
}

/// The entry's icon in the system image list. Plain files go by their extension (fast, no disk access); programs,
/// shortcuts, icons and folders by their own path.
pub fn icon(e: &Entry) -> i32 {
    if e.icon.get() != -2 {
        return e.icon.get();
    }
    let ext = e.path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    let own = e.dir || e.drive || matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "cur" | "ani" | "scr" | "cpl" | "msc" | "appref-ms");
    let look = |path: &str, attrs: u32, by_attrs: bool| -> i32 {
        let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let flags = SHGFI_SYSICONINDEX | SHGFI_SMALLICON | if by_attrs { SHGFI_USEFILEATTRIBUTES } else { 0 };
        let r = unsafe { SHGetFileInfoW(w(path).as_ptr(), attrs, &mut fi, size_of::<SHFILEINFOW>() as u32, flags) };
        if r == 0 { -1 } else { fi.iIcon }
    };
    let i = if own {
        look(&e.path.to_string_lossy(), if e.dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL }, false)
    } else {
        let key = ext.clone();
        match BY_EXT.with_borrow(|m| m.get(&key).copied()) {
            Some(i) => i,
            None => {
                let i = look(&format!("x.{ext}"), FILE_ATTRIBUTE_NORMAL, true);
                BY_EXT.with_borrow_mut(|m| m.insert(key, i));
                i
            }
        }
    };
    e.icon.set(i);
    i
}

/// "12 KB" like Explorer's size column (at least 1 KB for a file that is not empty).
pub fn size_text(n: u64) -> String {
    if n == 0 {
        return "0 KB".into();
    }
    let kb = n.div_ceil(1024);
    if kb < 10_000 {
        return format!("{kb} KB");
    }
    let mb = n as f64 / 1048576.0;
    if mb < 10_000.0 { format!("{mb:.1} MB") } else { format!("{:.1} GB", mb / 1024.0) }
}

/// The local date and time of a FILETIME ("2026-12-05 14:10"; today: "Today, 14:10").
pub fn time_text(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    let f = |v: u64| -> Option<SYSTEMTIME> {
        let utc = FILETIME { dwLowDateTime: v as u32, dwHighDateTime: (v >> 32) as u32 };
        let mut local = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe {
            if FileTimeToLocalFileTime(&utc, &mut local) == 0 || FileTimeToSystemTime(&local, &mut st) == 0 {
                return None;
            }
        }
        Some(st)
    };
    let Some(st) = f(ft) else { return String::new() };
    let mut now: FILETIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut now) };
    let today = f((now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64);
    if today.is_some_and(|t| (t.wYear, t.wMonth, t.wDay) == (st.wYear, st.wMonth, st.wDay)) {
        return tf!("Сегодня, {:02}:{:02}", "Today, {:02}:{:02}", st.wHour, st.wMinute);
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute)
}

/// Does `name` match a pattern of a file type ("*.txt", "*.*", "data??.bin")? Case is ignored.
pub fn glob(pat: &str, name: &str) -> bool {
    let p: Vec<char> = pat.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    // "*.*" and "*" match everything, also names without a dot (as in Windows)
    if p == ['*', '.', '*'] || p == ['*'] {
        return true;
    }
    let (mut pi, mut ni, mut star, mut mark) = (0usize, 0usize, usize::MAX, 0usize);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = pi;
            mark = ni;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// The patterns of a file type spec ("*.txt; *.log" -> ["*.txt", "*.log"]).
pub fn patterns(spec: &str) -> Vec<String> {
    spec.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// The extension a file type adds to a name without one ("*.txt" -> "txt"; "*.*" and "*" -> none).
pub fn spec_ext(spec: &str) -> Option<String> {
    let first = patterns(spec).into_iter().next()?;
    let ext = first.strip_prefix("*.")?;
    (!ext.is_empty() && !ext.contains(['*', '?'])).then(|| ext.to_string())
}

/// Natural order ("file2" before "file10"), as Explorer sorts names.
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (wa, wb) = (w(a), w(b));
    unsafe { StrCmpLogicalW(wa.as_ptr(), wb.as_ptr()) }.cmp(&0)
}

/// %VARS% in a typed path expanded.
pub fn expand(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let src = w(s);
    let mut buf = vec![0u16; 2048];
    let n = unsafe { windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n > buf.len() {
        return s.to_string();
    }
    String::from_utf16_lossy(&buf[..n - 1])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn globs() {
        assert!(glob("*.txt", "A.TXT"));
        assert!(!glob("*.txt", "a.txt.bak"));
        assert!(glob("*.*", "README"));
        assert!(glob("d??.bin", "d01.bin"));
        assert_eq!(spec_ext("*.txt;*.log"), Some("txt".into()));
        assert_eq!(spec_ext("*.*"), None);
        assert_eq!(size_text(1), "1 KB");
    }
}
