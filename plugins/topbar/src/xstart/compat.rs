//! Small crate-root bridges mapping our Start modules' former `crate::` helpers onto upstream 0.9.0's equivalents.
use super::*;

pub(crate) unsafe fn open_start_app(path: &[u16]) {
    unsafe { crate::open(path) };
}

pub(crate) unsafe fn taskbar_pin_active(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let exe = if path.to_lowercase().ends_with(".lnk") { unsafe { crate::apps::lnk_target(&crate::options::wide(path)) } } else { path.to_lowercase() };
    crate::bar_state::PINS.with_borrow(|p| p.iter().any(|p| p.target == exe))
}

pub(crate) unsafe fn taskbar_pin_path(path: &str) {
    if !path.is_empty() {
        unsafe { crate::pins::pin_exe(path, "") };
    }
}

pub(crate) unsafe fn taskbar_unpin_path(path: &str) {
    if path.is_empty() {
        return;
    }
    let exe = if path.to_lowercase().ends_with(".lnk") { unsafe { crate::apps::lnk_target(&crate::options::wide(path)) } } else { path.to_lowercase() };
    if exe.is_empty() {
        return;
    }
    let mut hits: Vec<usize> = crate::bar_state::PINS.with_borrow(|p| p.iter().enumerate().filter(|(_, p)| p.target == exe).map(|(i, _)| i).collect());
    hits.sort_unstable_by(|a, b| b.cmp(a));
    for i in hits {
        unsafe { crate::pins::unpin(i) };
    }
}

pub(crate) unsafe fn msix_app_id(lnk: &str) -> Option<String> {
    let (family, _) = crate::apps::msix_family(&unsafe { crate::apps::lnk_target(&crate::options::wide(lnk)) })?;
    let prefix = format!("{family}!").to_lowercase();
    apps_folder().into_iter().map(|a| a.1).find(|id| id.to_lowercase().starts_with(&prefix))
}

pub(crate) use super::paint_g_for;
