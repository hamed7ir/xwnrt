//! Client of the rust-search service (rs.exe --serve): one named pipe per indexed drive. Shared by rs, rs-launcher and topbar,
//! so asking for files never needs a new process.
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;

const ERROR_PIPE_BUSY: i32 = 231;
const PIPE_RETRY_ATTEMPTS: usize = 25;
const PIPE_RETRY_DELAY: Duration = Duration::from_millis(5);
/// A service that was just started scans the drive before it serves (the Surface needs 4-7 s for 107k entries), so a
/// query that started it waits this long for the pipe; every query in that window shares one deadline.
const WAKE_WAIT: Duration = Duration::from_secs(12);
const WAKE_POLL: Duration = Duration::from_millis(100);
/// How soon another start may be asked for a drive whose service is still missing.
const WAKE_RETRY: Duration = Duration::from_secs(15);
const START_MENU: &str = "\\start menu\\programs\\";
const START_MENU_STARTUP: &str = "\\start menu\\programs\\startup\\";
const JUNK: [&str; 6] = [
    "\\winsxs\\",
    "\\windowsapps\\",
    "\\windows\\recent\\",
    "\\windows\\prefetch\\",
    "\\crashdumps\\",
    "\\wer\\reportarchive\\",
];

pub fn pipe_name(d: char) -> String {
    format!("\\\\.\\pipe\\rs-search-{d}")
}

/// Letters of all mounted drives. Cheap: no volume is touched, so sleeping disks stay asleep.
pub fn drive_letters() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char).collect()
}

/// Asks drive `d`'s service. None = no service for that drive (pipe missing).
pub fn ask(d: char, q: &str) -> Option<io::Result<String>> {
    ask_until(d, q, Instant::now() + WAKE_WAIT)
}

/// `ask` with the moment this query stops waiting for a service it started. `ask_all` shares one across the drives, so
/// a drive without a service can never add a wait of its own on top of another's.
fn ask_until(d: char, q: &str, deadline: Instant) -> Option<io::Result<String>> {
    let name = pipe_name(d);
    let mut attempt = 0;
    let mut p = loop {
        match OpenOptions::new().read(true).write(true).open(&name) {
            Ok(p) => break p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // no rs.exe serving this drive: a kit install without a reboot leaves the boot task's service down, and
                // starting it is not instant. Every query in that window waits for the same deadline, so a service
                // that is scanning shows up in the answer instead of leaving the pane empty until the next keystroke.
                // Once the window is over a query costs nothing again: no per-query stall while nothing is running.
                if wake(d) == Wake::GiveUp || Instant::now() >= deadline {
                    return None;
                }
                thread::sleep(WAKE_POLL);
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < PIPE_RETRY_ATTEMPTS => {
                attempt += 1;
                thread::sleep(PIPE_RETRY_DELAY);
            }
            Err(e) => return Some(Err(e)),
        }
    };
    Some((|| {
        p.write_all(q.as_bytes())?;
        let (mut out, mut chunk) = (Vec::new(), [0u8; 1 << 16]);
        loop {
            match p.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                // the server ends its reply by hanging up: BROKEN_PIPE (109) / NOT_CONNECTED (233) is EOF
                Err(e) if matches!(e.raw_os_error(), Some(109 | 233)) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    })())
}

/// What a query that finds no pipe does about it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wake {
    /// This process started the service a moment ago and it may still be scanning: keep waiting for the pipe.
    Wait,
    /// Nothing to wait for: no task to start, or a start that did not take.
    GiveUp,
}

/// Per drive: when this process last started the service (0 = never) and when it may try again.
struct Wakes {
    started: [u64; 26],
    retry_at: [u64; 26],
}

static WAKES: Mutex<Wakes> = Mutex::new(Wakes { started: [0; 26], retry_at: [0; 26] });

impl Wakes {
    /// Decides what a query does at `now` (ms since the process started). `start` runs `schtasks /Run` and says
    /// whether the task took it; it is a parameter so the decision is testable without a scheduler.
    fn step(&mut self, i: usize, now: u64, start: impl FnOnce() -> bool) -> Wake {
        let wait = WAKE_WAIT.as_millis() as u64;
        if self.started[i] != 0 && now.saturating_sub(self.started[i]) <= wait {
            return Wake::Wait; // started by this process and still inside its start-up window
        }
        if now < self.retry_at[i] {
            return Wake::GiveUp; // a start was asked for recently: do not ask again, and do not wait for nothing
        }
        self.retry_at[i] = now + WAKE_RETRY.as_millis() as u64;
        if start() {
            self.started[i] = now;
            Wake::Wait
        } else {
            Wake::GiveUp // no such task (an unindexed drive), or the scheduler refused it
        }
    }
}

fn now_ms() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Brings the boot-time indexing service back when it is down (a kit install without a reboot leaves no rs.exe
/// running, and then Start search finds nothing), and says whether waiting for it can still help.
fn wake(d: char) -> Wake {
    let i = (d.to_ascii_uppercase() as u32).wrapping_sub('A' as u32) as usize;
    if i >= 26 {
        return Wake::GiveUp;
    }
    let mut w = WAKES.lock().unwrap_or_else(|e| e.into_inner());
    let now = now_ms();
    w.step(i, now, || {
        use std::os::windows::process::CommandExt;
        // On 15035 ARM32 `schtasks /Run` on the SYSTEM service task leaves it `Queued` without ever launching rs.exe.
        // When the installed binary exists, start `rs --serve` directly first (elevated callers get a working volume
        // handle in milliseconds; non-elevated callers' copy exits at open_volume and the task is also asked to run).
        // The per-drive serve mutex in rs.exe makes duplicate launches harmless. CREATE_NO_WINDOW prevents a console
        // flash from GUI topbar.exe.
        let mut started_direct = false;
        let pf = std::env::var_os("ProgramFiles").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(r"C:\Program Files"));
        let dir = pf.join("rs-search");
        let exe = dir.join("rs.exe");
        if exe.is_file() {
            let mut args: Vec<std::ffi::OsString> = vec!["-d".into(), d.to_string().into(), "--serve".into()];
            if let Ok(text) = std::fs::read_to_string(dir.join("allow-sid.txt")) {
                let sid = text.trim();
                if crate::reg::valid_sid(sid) {
                    args.push("--allow".into());
                    args.push(sid.into());
                }
            }
            match std::process::Command::new(&exe)
                .args(&args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .creation_flags(0x0800_0000 | 0x0000_0200) // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
                .spawn()
            {
                Ok(ch) => {
                    started_direct = true;
                    wake_log(&format!("started {} --serve directly pid={}", exe.display(), ch.id()));
                }
                Err(e) => wake_log(&format!("direct spawn of {} failed: {e}", exe.display())),
            }
        }
        let out = std::process::Command::new(crate::system_tool("schtasks.exe"))
            .args(["/Run", "/TN", &format!("rs-search-{d}")])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output();
        let task_ok = match out {
            Ok(o) if o.status.success() => true,
            Ok(o) => {
                wake_log(&format!("schtasks /Run rs-search-{d} exit {:?}: {}{}", o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)));
                false
            }
            Err(e) => {
                wake_log(&format!("schtasks /Run rs-search-{d} could not start: {e}"));
                false
            }
        };
        started_direct || task_ok
    })
}

/// Records real scheduler start failures (only once per 15 s retry window per drive, since `wake` throttles calls).
fn wake_log(line: &str) {
    use std::io::Write;
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join("WinRust");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if std::fs::metadata(dir.join("search-wake.log")).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::remove_file(dir.join("search-wake.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("search-wake.log")) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "[{t}] {line}");
    }
}

fn has_word_start(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    haystack
        .match_indices(needle)
        .any(|(idx, _)| haystack[..idx].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

fn strip_app_ext(file: &str) -> &str {
    let without_lnk = file.strip_suffix(".lnk").unwrap_or(file);
    without_lnk.strip_suffix(".exe").unwrap_or(without_lnk)
}

fn rank_key(path: &str, full_q: &str, first: &str) -> (u8, u8, u8, usize, usize, String) {
    let l = path.to_lowercase();
    let file = l.rsplit('\\').next().unwrap_or(&l);
    let stem = strip_app_ext(file);

    let tier = if l.ends_with(".lnk") {
        if l.contains(START_MENU) && !l.contains(START_MENU_STARTUP) {
            0
        } else if !l.contains("\\windows\\recent\\") {
            1
        } else {
            3
        }
    } else if l.ends_with(".exe") {
        2
    } else {
        3
    };

    let junk = JUNK.iter().any(|j| l.contains(j)) as u8;

    let rank = if full_q.is_empty() {
        3
    } else if stem == full_q || file == full_q || stem == first || file == first {
        0
    } else if stem.starts_with(full_q) || stem.starts_with(first) {
        1
    } else if has_word_start(stem, full_q) || has_word_start(stem, first) {
        2
    } else {
        3
    };

    (tier, junk, rank, stem.len(), l.len(), l)
}

/// Re-ranks merged cross-drive paths with Start Menu apps and closer name matches first.
pub fn sort_paths(paths: &mut [String], q: &str) {
    let terms: Vec<String> = q.split_whitespace().map(|t| t.to_lowercase()).collect();
    let full_q = terms.join(" ");
    let first = terms.first().map(String::as_str).unwrap_or("");
    paths.sort_by_cached_key(|p| rank_key(p, &full_q, first));
}

/// Result paths from every drive's service (the "... N more" line dropped). Empty when no service runs.
pub fn ask_all(q: &str) -> Vec<String> {
    let deadline = Instant::now() + WAKE_WAIT; // one wait for the whole query, however many drives are missing
    let mut out: Vec<String> = drive_letters()
        .into_iter()
        .filter_map(|d| ask_until(d, q, deadline)?.ok())
        .flat_map(|s| s.lines().filter(|l| !l.is_empty() && !l.starts_with("... ")).map(String::from).collect::<Vec<_>>())
        .collect();
    sort_paths(&mut out, q);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_menu_app_on_c_beats_a_drive_results() {
        let mut paths = vec![
            r"A:\Games\wallpaper_engine\bin\edgewallpaper64.exe".to_string(),
            r"A:\Tools\selenium\webdriver\edge".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\knowledge-notes.pdf.lnk".to_string(),
            r"C:\Users\Alice\Desktop\Microsoft Edge.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk".to_string(),
        ];
        sort_paths(&mut paths, "edge");
        assert_eq!(paths[0], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk");
        assert_eq!(paths[1], r"C:\Users\Alice\Desktop\Microsoft Edge.lnk");
        assert_eq!(paths[2], r"A:\Games\wallpaper_engine\bin\edgewallpaper64.exe");
        assert_eq!(paths[3], r"A:\Tools\selenium\webdriver\edge");
        assert_eq!(paths[4], r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\knowledge-notes.pdf.lnk");
    }

    #[test]
    fn startup_and_recent_shortcuts_rank_below_start_menu_apps() {
        let mut paths = vec![
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\my code.lnk".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\Code Helper Auto Start.lnk".to_string(),
            r"D:\Tools\code.exe".to_string(),
            r"C:\Users\Alice\Desktop\Code.lnk".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk".to_string(),
        ];
        sort_paths(&mut paths, "code");
        assert_eq!(paths[0], r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk");
        assert_eq!(paths[1], r"C:\Users\Alice\Desktop\Code.lnk");
        assert_eq!(paths[2], r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\Code Helper Auto Start.lnk");
        assert_eq!(paths[3], r"D:\Tools\code.exe");
        assert_eq!(paths[4], r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Recent\my code.lnk");
    }

    #[test]
    fn word_boundary_beats_midword_substring() {
        let mut code_paths = vec![
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\MySQL\MySQL Command Line Client - Unicode.lnk".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk".to_string(),
        ];
        sort_paths(&mut code_paths, "code");
        assert_eq!(code_paths[0], r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk");

        let mut edge_paths = vec![
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Knowledge Base.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk".to_string(),
        ];
        sort_paths(&mut edge_paths, "edge");
        assert_eq!(edge_paths[0], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk");
    }

    #[test]
    fn junk_paths_rank_last_within_tier() {
        let mut exes = vec![
            r"C:\Windows\WinSxS\amd64_microsoft-windows-notepad_31bf3856ad364e35\notepad.exe".to_string(),
            r"C:\Windows\System32\notepad.exe".to_string(),
        ];
        sort_paths(&mut exes, "notepad");
        assert_eq!(exes[0], r"C:\Windows\System32\notepad.exe");

        let mut others = vec![
            r"C:\Windows\Prefetch\NOTEPAD.EXE-12345678.pf".to_string(),
            r"D:\notes\notepad.txt".to_string(),
        ];
        sort_paths(&mut others, "notepad");
        assert_eq!(others[0], r"D:\notes\notepad.txt");

        let mut steam_paths = vec![
            r"C:\Users\Alice\Desktop\Steam Launcher.lnk".to_string(),
            r"A:\Games\Steam\steam.exe".to_string(),
            r"C:\Users\Alice\Desktop\steam.exe.lnk".to_string(),
        ];
        sort_paths(&mut steam_paths, "steam");
        assert_eq!(steam_paths[0], r"C:\Users\Alice\Desktop\steam.exe.lnk");
        assert_eq!(steam_paths[1], r"C:\Users\Alice\Desktop\Steam Launcher.lnk");
        assert_eq!(steam_paths[2], r"A:\Games\Steam\steam.exe");
    }

    #[test]
    fn multi_term_and_unicode_safe() {
        let mut paths = vec![
            r"C:\Users\Alice\Desktop\文档 edge 笔记.txt".to_string(),
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\测试应用.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge Beta.lnk".to_string(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk".to_string(),
        ];
        sort_paths(&mut paths, "  Microsoft   Edge ");
        assert_eq!(paths[0], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge.lnk");
        assert_eq!(paths[1], r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Microsoft Edge Beta.lnk");

        let mut cn = vec![
            r"D:\docs\关于文档edge说明.txt".to_string(),
            r"D:\docs\文档 edge.txt".to_string(),
        ];
        sort_paths(&mut cn, "edge");
        assert_eq!(cn[0], r"D:\docs\文档 edge.txt");
    }

    /// A service that is still scanning (the Surface needs 4-7 s) must be waited for by every query of that window, not
    /// only by the one that started it: the pane's next keystroke would otherwise answer "nothing" while the pipe is
    /// about to appear.
    #[test]
    fn a_service_this_process_started_is_waited_for_by_every_query() {
        let mut w = Wakes { started: [0; 26], retry_at: [0; 26] };
        let mut starts = 0;
        let mut start = || {
            starts += 1;
            true
        };
        assert_eq!(w.step(2, 1_000, &mut start), Wake::Wait);
        assert_eq!(w.step(2, 1_500, &mut start), Wake::Wait);
        assert_eq!(w.step(2, 1_000 + WAKE_WAIT.as_millis() as u64, &mut start), Wake::Wait);
        assert_eq!(starts, 1, "the task is started once, not once per query");
    }

    /// Once the start-up window is over a query costs nothing again, and a service that never came up is not asked for
    /// again until the cooldown: no per-query stall while nothing runs (the Kit 69 lag).
    #[test]
    fn a_service_that_never_comes_up_is_not_asked_for_again_until_the_cooldown() {
        let mut w = Wakes { started: [0; 26], retry_at: [0; 26] };
        let mut starts = 0;
        let mut start = || {
            starts += 1;
            true
        };
        let t0 = 1_000;
        assert_eq!(w.step(2, t0, &mut start), Wake::Wait);
        let over = t0 + WAKE_WAIT.as_millis() as u64 + 1;
        assert_eq!(w.step(2, over, &mut start), Wake::GiveUp, "past the window: no waiting");
        let cooled = t0 + WAKE_RETRY.as_millis() as u64;
        assert_eq!(w.step(2, cooled, &mut start), Wake::Wait, "the start is tried again after the cooldown");
        assert_eq!(starts, 2);
    }

    /// A drive with no task (an unindexed or removable one) must never be waited for: the query gives up at once.
    #[test]
    fn a_drive_without_a_task_is_never_waited_for() {
        let mut w = Wakes { started: [0; 26], retry_at: [0; 26] };
        let mut starts = 0;
        let mut start = || {
            starts += 1;
            false
        };
        assert_eq!(w.step(3, 1_000, &mut start), Wake::GiveUp);
        assert_eq!(w.step(3, 1_100, &mut start), Wake::GiveUp);
        assert_eq!(starts, 1, "the failed start is not repeated for every query");
    }
}
