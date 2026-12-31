//! Per-tile custom appearance overrides (display name and custom icon path), persisted in
//! `%APPDATA%\WinRust\tile-custom.json` and shared across Start 8.1, Start 10, and Start 11.

use std::{
    collections::HashMap,
    path::PathBuf,
    ptr::null_mut,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
use windows_sys::Win32::UI::WindowsAndMessaging::{HICON, IMAGE_ICON, LR_DEFAULTSIZE, LR_LOADFROMFILE, LoadImageW};

#[derive(Clone, Default)]
struct Entry {
    name: Option<String>,
    icon: Option<String>,
}

static STORE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
static GEN: AtomicU64 = AtomicU64::new(1);

fn norm(path: &str) -> String {
    path.trim().to_ascii_lowercase()
}

fn file_path() -> PathBuf {
    crate::appdata_file("tile-custom.json")
}

fn load_map() -> HashMap<String, Entry> {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string(file_path()) else { return map };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else { return map };
    let Some(obj) = val.as_object() else { return map };
    for (k, v) in obj {
        let Some(eo) = v.as_object() else { continue };
        let name = eo.get("name").and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let icon = eo.get("icon").and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if name.is_some() || icon.is_some() {
            map.insert(norm(k), Entry { name, icon });
        }
    }
    map
}

fn save_map(map: &HashMap<String, Entry>) {
    let mut root = serde_json::Map::new();
    for (k, v) in map {
        let mut eo = serde_json::Map::new();
        if let Some(n) = &v.name {
            eo.insert("name".into(), serde_json::Value::String(n.clone()));
        }
        if let Some(ic) = &v.icon {
            eo.insert("icon".into(), serde_json::Value::String(ic.clone()));
        }
        if !eo.is_empty() {
            root.insert(k.clone(), serde_json::Value::Object(eo));
        }
    }
    if let Ok(json) = serde_json::to_string_pretty(&serde_json::Value::Object(root)) {
        let _ = winrust_common::user_fs::write(file_path(), json);
    }
}

fn store() -> &'static Mutex<HashMap<String, Entry>> {
    STORE.get_or_init(|| Mutex::new(load_map()))
}

pub(super) fn rev() -> u64 {
    GEN.load(Relaxed)
}

pub(super) fn label_override(path: &str) -> Option<String> {
    store().lock().ok()?.get(&norm(path))?.name.clone()
}

pub(super) fn icon_override(path: &str) -> Option<String> {
    store().lock().ok()?.get(&norm(path))?.icon.clone()
}

pub(super) fn has_override(path: &str) -> bool {
    store().lock().ok().is_some_and(|m| m.contains_key(&norm(path)))
}

pub(super) fn set_icon(path: &str, icon: Option<&str>) {
    let key = norm(path);
    if let Ok(mut m) = store().lock() {
        let entry = m.entry(key.clone()).or_default();
        entry.icon = icon.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if entry.name.is_none() && entry.icon.is_none() {
            m.remove(&key);
        }
        save_map(&m);
        GEN.fetch_add(1, Relaxed);
    }
}

pub(super) fn clear(path: &str) {
    let key = norm(path);
    if let Ok(mut m) = store().lock() {
        if m.remove(&key).is_some() {
            save_map(&m);
            GEN.fetch_add(1, Relaxed);
        }
    }
}

/// Loads a custom tile icon (`.ico`, `.exe`, or image `.png`/`.jpg`/`.bmp`) as an `HICON` at `px`.
pub(super) unsafe fn load_custom_icon(icon_path: &str, px: i32) -> HICON {
    let low = icon_path.to_ascii_lowercase();
    let w = crate::wide(icon_path);
    if low.ends_with(".ico") {
        let h = LoadImageW(null_mut(), w.as_ptr(), IMAGE_ICON, px, px, LR_LOADFROMFILE | LR_DEFAULTSIZE);
        if !h.is_null() {
            return h as HICON;
        }
    }
    if low.ends_with(".exe") || low.ends_with(".dll") {
        use windows_sys::Win32::UI::Shell::ExtractIconExW;
        use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
        let (mut big, mut small): (HICON, HICON) = (null_mut(), null_mut());
        ExtractIconExW(w.as_ptr(), 0, &mut big, &mut small, 1);
        let (keep, other) = if px > 20 { (big, small) } else { (small, big) };
        if !other.is_null() {
            DestroyIcon(other);
        }
        if !keep.is_null() {
            return keep;
        }
    }
    // Image file (.png / .jpg / .bmp / .gif): decode via GDI+ and convert to HICON.
    use windows_sys::Win32::Graphics::GdiPlus::{
        GdipCreateBitmapFromFile, GdipCreateHICONFromBitmap, GdipDisposeImage, GpBitmap,
    };
    let mut bmp: *mut GpBitmap = null_mut();
    if GdipCreateBitmapFromFile(w.as_ptr(), &mut bmp) == 0 && !bmp.is_null() {
        let mut hicon: HICON = null_mut();
        let ok = GdipCreateHICONFromBitmap(bmp, &mut hicon) == 0;
        GdipDisposeImage(bmp as _);
        if ok && !hicon.is_null() {
            return hicon;
        }
    }
    null_mut()
}
