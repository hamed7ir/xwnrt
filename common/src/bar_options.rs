//! Defaults and storage for the per-user topbar option files.
use std::{io, path::Path};

pub fn default_value(name: &str) -> u32 {
    match name {
        "topbar-tile-names.txt" | "topbar-start-live.txt" | "topbar-keyboard.txt"
        | "topbar-back-btn.txt" | "topbar-start-first.txt" => 1,
        "topbar-start-gpu.txt" => (cfg!(target_arch = "arm") || crate::glass::build() >= 22000) as u32,
        _ => 0,
    }
}

pub fn read(dir: &Path, name: &str) -> Option<u32> {
    std::fs::read_to_string(dir.join(name)).ok().and_then(|s| s.trim().parse().ok())
}

pub fn write(dir: &Path, name: &str, value: u32) -> io::Result<()> {
    let path = dir.join(name);
    if value == 0 && default_value(name) == 0 && name != "topbar-start-gpu.txt" {
        crate::user_fs::remove_file(path).or_else(|e| {
            if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }
        })
    } else {
        crate::user_fs::write_atomic(path, value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_off_survives_reload_for_default_on_switches() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("winrust-bar-options-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        for name in ["topbar-tile-names.txt", "topbar-start-live.txt", "topbar-keyboard.txt",
            "topbar-back-btn.txt", "topbar-start-first.txt", "topbar-start-gpu.txt"] {
            assert_eq!(read(&dir, name), None);
            write(&dir, name, 0).unwrap();
            assert_eq!(read(&dir, name).unwrap_or_else(|| default_value(name)), 0, "{name}");
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), "0");
            write(&dir, name, 1).unwrap();
            assert_eq!(read(&dir, name), Some(1));
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        let name = "topbar-start-tile-icon-color.txt";
        write(&dir, name, 1).unwrap();
        write(&dir, name, 0).unwrap();
        assert_eq!(read(&dir, name), None);
        assert_eq!(default_value(name), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
