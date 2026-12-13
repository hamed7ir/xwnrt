//! winrust-rt: the "New" submenu of a folder's menu, like Windows': Folder, Shortcut, and every file type that registered
//! a ShellNew key (Text Document, Bitmap image, Rich Text, what installed apps add). The shell's own New menu needs
//! Explorer's folder view to put the name box on the new item; here the item appears in our list with its name ready to
//! edit (Hamed, kit 19: "context menu misses some critical features like creating new files").
//!
//! A type is `HKCR\.ext\ShellNew` or `HKCR\.ext\<its class>\ShellNew` with one of: NullFile (an empty file), Data (these
//! bytes), FileName (a copy of this template), Command (an empty file is made, then this program runs with its path:
//! the shortcut wizard).
// Written for WinRust RT (MIT OR Apache-2.0).
use std::{
    cell::RefCell,
    env, fs,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::Registry::*,
    UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SHLoadIndirectString},
    UI::WindowsAndMessaging::{DestroyIcon, HICON},
};
use winrust_common::tf;

#[derive(Clone)]
pub enum How {
    Null,
    Data(Vec<u8>),
    Template(PathBuf),
    Command(String),
}

#[derive(Clone)]
pub struct Kind {
    pub ext: String,   // ".txt"
    pub label: String, // "Text Document"
    pub how: How,
    item_name: String, // the new file's name without the extension, when the type names it
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(parent: HKEY, sub: &str) -> Option<Key> {
    let mut k = null_mut();
    (unsafe { RegOpenKeyExW(parent, w(sub).as_ptr(), 0, KEY_READ, &mut k) } == ERROR_SUCCESS).then_some(Key(k))
}

/// A value's type and bytes; None when it is not there.
fn value(k: &Key, name: &str) -> Option<(u32, Vec<u8>)> {
    let n = w(name);
    let (mut ty, mut len) = (0u32, 0u32);
    if unsafe { RegQueryValueExW(k.0, n.as_ptr(), null(), &mut ty, null_mut(), &mut len) } != ERROR_SUCCESS {
        return None;
    }
    let mut b = vec![0u8; len as usize + 2];
    let mut len2 = b.len() as u32;
    if unsafe { RegQueryValueExW(k.0, n.as_ptr(), null(), &mut ty, b.as_mut_ptr(), &mut len2) } != ERROR_SUCCESS {
        return None;
    }
    b.truncate(len2 as usize);
    Some((ty, b))
}

/// A text value, with %VARIABLES% filled in.
fn text(k: &Key, name: &str) -> Option<String> {
    let (ty, b) = value(k, name)?;
    if ty != REG_SZ && ty != REG_EXPAND_SZ {
        return None;
    }
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    Some(expand(&String::from_utf16_lossy(&u)))
}

fn expand(s: &str) -> String {
    let src = w(s);
    let mut out = vec![0u16; 1024];
    let n = unsafe { windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW(src.as_ptr(), out.as_mut_ptr(), out.len() as u32) } as usize;
    if n == 0 || n > out.len() { s.to_string() } else { String::from_utf16_lossy(&out[..n - 1]) }
}

/// "@shell32.dll,-1234" -> the text it names; anything else as it is.
fn indirect(s: &str) -> String {
    if !s.starts_with('@') {
        return s.to_string();
    }
    let mut out = [0u16; 260];
    if unsafe { SHLoadIndirectString(w(s).as_ptr(), out.as_mut_ptr(), out.len() as u32, null_mut()) } < 0 {
        return String::new();
    }
    let n = out.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&out[..n])
}

/// The type's name as Explorer shows it ("Text Document"): the class's FriendlyTypeName, else its default value.
fn class_label(class: &str) -> String {
    let Some(k) = open(HKEY_CLASSES_ROOT, class) else { return String::new() };
    let friendly = text(&k, "FriendlyTypeName").map(|s| indirect(&s)).unwrap_or_default();
    if friendly.is_empty() { text(&k, "").unwrap_or_default() } else { friendly }
}

fn how_of(k: &Key) -> Option<How> {
    if let Some(cmd) = text(k, "Command").filter(|c| !c.is_empty()) {
        return Some(How::Command(cmd));
    }
    if let Some(f) = text(k, "FileName").filter(|f| !f.is_empty()) {
        // a bare name lives in one of the template folders
        let p = PathBuf::from(&f);
        let found = if p.is_absolute() {
            Some(p)
        } else {
            [("USERPROFILE", "Templates"), ("APPDATA", r"Microsoft\Windows\Templates"), ("ProgramData", r"Microsoft\Windows\Templates"), ("SystemRoot", "ShellNew")]
                .into_iter()
                .filter_map(|(v, sub)| Some(PathBuf::from(env::var_os(v)?).join(sub).join(&f)))
                .find(|p| p.is_file())
        };
        return found.filter(|p| p.is_file()).map(How::Template);
    }
    if let Some((_, b)) = value(k, "Data") {
        return Some(How::Data(b));
    }
    value(k, "NullFile").map(|_| How::Null)
}

fn kind_of(ext: &str) -> Option<Kind> {
    let k = open(HKEY_CLASSES_ROOT, ext)?;
    let class = text(&k, "").unwrap_or_default();
    // the class's own ShellNew first (what Explorer prefers), then the extension's
    let sn = (!class.is_empty()).then(|| open(k.0, &format!(r"{class}\ShellNew"))).flatten().or_else(|| open(k.0, "ShellNew"))?;
    let how = how_of(&sn)?;
    let label = class_label(&class);
    if label.is_empty() {
        return None; // Explorer leaves out types without a name too
    }
    let item_name = text(&sn, "ItemName").map(|s| indirect(&s)).unwrap_or_default();
    Some(Kind { ext: ext.to_string(), label, how, item_name })
}

thread_local! {
    static CACHE: RefCell<Option<(Instant, Vec<Kind>)>> = const { RefCell::new(None) };
}

/// Every registered type, sorted by name. Read from the registry at most every 30 s (apps rarely install meanwhile):
/// the extensions are the first keys of HKCR, so the walk stops after them.
pub fn kinds() -> Vec<Kind> {
    if let Some(v) = CACHE.with_borrow(|c| c.as_ref().filter(|(t, _)| t.elapsed().as_secs() < 30).map(|(_, v)| v.clone())) {
        return v;
    }
    let mut v = Vec::new();
    let mut i = 0;
    loop {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(HKEY_CLASSES_ROOT, i, name.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut()) };
        i += 1;
        if r != ERROR_SUCCESS {
            break;
        }
        let ext = String::from_utf16_lossy(&name[..len as usize]);
        match ext.chars().next() {
            Some('.') => {}
            Some(c) if c > '.' => break, // past the extensions (keys come sorted)
            _ => continue,
        }
        // libraries only make sense inside the Libraries folder
        if ext.eq_ignore_ascii_case(".library-ms") {
            continue;
        }
        if let Some(k) = kind_of(&ext) {
            v.push(k);
        }
    }
    // a text file can always be made, whatever the registry says
    if !v.iter().any(|k| k.ext.eq_ignore_ascii_case(".txt")) {
        v.push(Kind {
            ext: ".txt".into(),
            label: winrust_common::t!("Текстовый документ", "Text Document", ja: "テキスト ドキュメント", pt: "Documento de Texto", zh: "文本文档").to_string(),
            how: How::Null,
            item_name: String::new(),
        });
    }
    v.sort_by_key(|k| k.label.to_lowercase());
    v.dedup_by(|a, b| a.label == b.label && a.ext.eq_ignore_ascii_case(&b.ext));
    CACHE.set(Some((Instant::now(), v.clone())));
    v
}

/// The small icon of files with this extension (the caller destroys it).
pub fn icon(ext: &str) -> HICON {
    let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    unsafe { SHGetFileInfoW(w(&format!("x{ext}")).as_ptr(), 0x80, &mut fi, size_of::<SHFILEINFOW>() as u32, SHGFI_USEFILEATTRIBUTES | SHGFI_ICON | SHGFI_SMALLICON) };
    fi.hIcon
}

pub fn free_icons(v: &[HICON]) {
    for &i in v {
        if !i.is_null() {
            unsafe { DestroyIcon(i) };
        }
    }
}

/// A name nothing in `dir` has yet: "New Text Document.txt", "New Text Document (2).txt"...
fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    (1..).map(|n| dir.join(if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") })).find(|p| fs::symlink_metadata(p).is_err()).unwrap()
}

/// What `create` did.
pub enum Made {
    /// The file is there: its name, for the name box.
    File(String),
    /// A program took over (the shortcut wizard): the folder is watched for what it makes.
    Wizard,
}

/// Makes a new file of this type in `dir`.
pub fn create(k: &Kind, dir: &Path) -> Result<Made, String> {
    let stem = if k.item_name.is_empty() {
        tf!("Новый {}", "New {}", ja: "新しい{}", pt: "Novo {}", zh: "新建 {}", k.label)
    } else {
        k.item_name.clone()
    };
    let p = free_name(dir, &stem, &k.ext);
    let made = match &k.how {
        How::Null | How::Command(_) => fs::File::create_new(&p).map(drop),
        How::Data(b) => fs::write(&p, b),
        How::Template(t) => fs::copy(t, &p).map(drop),
    };
    made.map_err(|e| e.to_string())?;
    if let How::Command(cmd) = &k.how {
        // "%1" is the new file, as it is (rundll32 takes the rest of the line: no quotes)
        let line = if cmd.contains("%1") { cmd.replace("%1", &p.to_string_lossy()) } else { format!("{cmd} {}", p.display()) };
        if !run(&line, dir) {
            let _ = fs::remove_file(&p); // our own empty file: nothing took it over
            return Err(line);
        }
        return Ok(Made::Wizard);
    }
    Ok(Made::File(p.file_name().unwrap_or_default().to_string_lossy().into_owned()))
}

fn run(line: &str, dir: &Path) -> bool {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
    let mut cmd = w(line);
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { CreateProcessW(null(), cmd.as_mut_ptr(), null(), null(), 0, 0, null(), w(&dir.to_string_lossy()).as_ptr(), &si, &mut pi) } != 0;
    if ok {
        unsafe {
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_names_a_text_document_and_free_names_count_up() {
        let v = kinds();
        assert!(v.iter().any(|k| k.ext.eq_ignore_ascii_case(".txt")));
        let dir = env::temp_dir().join(format!("rx-newmenu-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let k = Kind { ext: ".txt".into(), label: "Text Document".into(), how: How::Data(b"hi".to_vec()), item_name: "New Text Document".into() };
        let Ok(Made::File(a)) = create(&k, &dir) else { panic!() };
        let Ok(Made::File(b)) = create(&k, &dir) else { panic!() };
        assert_eq!((a.as_str(), b.as_str()), ("New Text Document.txt", "New Text Document (2).txt"));
        assert_eq!(fs::read(dir.join(&a)).unwrap(), b"hi");
        fs::remove_dir_all(&dir).unwrap();
    }
}
