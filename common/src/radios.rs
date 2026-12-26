//! Switching Windows radios (Windows.Devices.Radios), shared by the Quick Settings tiles and WinRust Settings.
use std::sync::atomic::{AtomicU64, Ordering::{AcqRel, Acquire, Relaxed}};
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioState};

/// Asks every radio to switch to `state`. Some(true): all of them allowed it; Some(false): at least one refused or failed;
/// None: there was no radio to ask. Every radio is asked even after a refusal, so airplane mode does not half-apply.
///
/// `SetStateAsync` answers Ok(DeniedByUser) and leaves the radio alone when Windows' "let apps control device radios" privacy
/// setting is off, so the status has to be read: a plain `is_ok()` would call that a switch (#933).
pub fn switch<'a>(radios: impl IntoIterator<Item = &'a Radio>, state: RadioState) -> Option<bool> {
    all_allowed(radios.into_iter().map(|r| r.SetStateAsync(state).and_then(|a| a.join())))
}

fn all_allowed(results: impl IntoIterator<Item = windows::core::Result<RadioAccessStatus>>) -> Option<bool> {
    results.into_iter().fold(None, |all, r| Some(all.unwrap_or(true) & r.is_ok_and(|s| s == RadioAccessStatus::Allowed)))
}

/// The answer to the foreground Wi-Fi consent request. `Throttled` means another request was made recently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum WifiAccess {
    Allowed,
    Denied,
    Failed,
    Throttled,
}

const WIFI_ASK_MS: u64 = 30_000;
static WIFI_ASKED: AtomicU64 = AtomicU64::new(0);

fn wifi_request_due(last: u64, now: u64) -> bool {
    last == 0 || now.saturating_sub(last) >= WIFI_ASK_MS
}

fn claim_wifi_request(now: u64) -> bool {
    let mut last = WIFI_ASKED.load(Relaxed);
    loop {
        if !wifi_request_due(last, now) {
            return false;
        }
        match WIFI_ASKED.compare_exchange_weak(last, now.max(1), AcqRel, Acquire) {
            Ok(_) => return true,
            Err(actual) => last = actual,
        }
    }
}

/// Asks Windows for Wi-Fi network access after a user's click. Windows 11 24H2 gates network enumeration behind
/// precise-location consent; this request is what shows its consent prompt. Callers run it on a worker because `join`
/// waits for the user's answer, and rescan only after `Allowed`. Repeated panel opens cannot pile up consent prompts.
pub fn request_wifi_access() -> WifiAccess {
    use windows::Devices::WiFi::{WiFiAdapter, WiFiAccessStatus};
    if !claim_wifi_request(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }) {
        return WifiAccess::Throttled;
    }
    match WiFiAdapter::RequestAccessAsync().and_then(|a| a.join()) {
        Ok(status) if status == WiFiAccessStatus::Allowed => WifiAccess::Allowed,
        Ok(_) => WifiAccess::Denied,
        Err(_) => WifiAccess::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::{RadioAccessStatus, WIFI_ASK_MS, all_allowed, wifi_request_due};

    #[test]
    fn wifi_consent_is_not_requested_again_on_every_panel_open() {
        assert!(wifi_request_due(0, 1)); // the first request also works just after boot, when the tick count is small
        assert!(!wifi_request_due(1, WIFI_ASK_MS));
        assert!(wifi_request_due(1, WIFI_ASK_MS + 1));
        assert!(!wifi_request_due(100, 50)); // a wrapped/reset clock must not hammer Windows either
    }

    #[test]
    fn a_refused_radio_is_not_a_switch() {
        let ok = || Ok(RadioAccessStatus::Allowed);
        assert_eq!(all_allowed([]), None);
        assert_eq!(all_allowed([ok()]), Some(true));
        assert_eq!(all_allowed([ok(), ok()]), Some(true));
        // "let apps control device radios" off: the call succeeds, the radio does not move
        assert_eq!(all_allowed([Ok(RadioAccessStatus::DeniedByUser)]), Some(false));
        assert_eq!(all_allowed([Ok(RadioAccessStatus::DeniedBySystem)]), Some(false));
        assert_eq!(all_allowed([Ok(RadioAccessStatus::Unspecified)]), Some(false));
        assert_eq!(all_allowed([ok(), Ok(RadioAccessStatus::DeniedByUser)]), Some(false));
        assert_eq!(all_allowed([Err(windows::core::Error::empty())]), Some(false));
        // every radio is still asked, so one refusal does not stop the rest
        let mut asked = 0;
        assert_eq!(all_allowed([Ok(RadioAccessStatus::DeniedByUser), ok()].into_iter().inspect(|_| asked += 1)), Some(false));
        assert_eq!(asked, 2);
    }
}
