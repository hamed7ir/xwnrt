// rs [-d X] <term>...   search file names on an NTFS volume (reads the MFT; needs an admin shell).
// rs [-d X] --serve     keep the index in memory, follow the USN journal, answer queries over a named pipe.
// With a server running, `rs <term>` answers in milliseconds; without one it scans the volume itself.
// rs --install / --uninstall   (admin) run the server at every boot as a SYSTEM scheduled task.
use std::{
    env,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    mem::{size_of, ManuallyDrop},
    os::windows::io::FromRawHandle,
    path::PathBuf,
    ptr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
mod common;
use common::*;
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES},
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*, Pipes::*},
};

/// Compact file index. A file's slot is its MFT record number (the low 48 bits of the FRN; the sequence
/// number is dropped), so lookup is a plain Vec index. Names live in one byte arena instead of one
/// String each. ~12 bytes per slot + the name bytes, about a third of a HashMap<u64, (u64, String)>.
#[derive(Clone, Copy, Default)]
#[repr(C, packed(2))] // 10 bytes, not 12: ~3 MB less per 1.6 M slots (the snapshot file keeps its 12-byte slots)
struct Ent {
    parent: u32, // parent's record number
    off: u32,    // name offset in the arena
    len: u16,    // name length in bytes; 0 = slot unused
}

const _: () = assert!(size_of::<Ent>() == 10);

#[derive(Default)]
struct Index {
    ents: Vec<Ent>,
    arena: Vec<u8>,
    live: usize,
    garbage: usize, // arena bytes owned by deleted/renamed entries
}

const MAGIC: &[u8; 8] = b"RSIDX001";
const REC_MASK: u64 = (1 << 48) - 1;
const MAX_REC: usize = 1 << 28; // ignore absurd record numbers rather than allocating for them

impl Index {
    fn new() -> Self {
        Self::default()
    }

    fn len(&self) -> usize {
        self.live
    }

    fn insert(&mut self, frn: u64, parent: u64, name: &str) {
        let rec = (frn & REC_MASK) as usize;
        if rec >= MAX_REC || name.len() > u16::MAX as usize {
            return;
        }
        if rec >= self.ents.len() {
            // grow in fixed chunks: after shrink() a doubling Vec would double the whole index
            if rec >= self.ents.capacity() {
                self.ents.reserve_exact(rec + 1 - self.ents.len() + (1 << 16));
            }
            self.ents.resize(rec + 1, Ent::default());
        }
        let old = self.ents[rec].len as usize;
        if old > 0 {
            self.garbage += old;
        } else {
            self.live += 1;
        }
        if self.arena.capacity() - self.arena.len() < name.len() {
            self.arena.reserve_exact(1 << 20);
        }
        let off = self.arena.len() as u32;
        self.arena.extend_from_slice(name.as_bytes());
        self.ents[rec] = Ent { parent: (parent & REC_MASK) as u32, off, len: name.len() as u16 };
        // a dead name is kept until it is an eighth of the arena (was a third: ~4 MB held for nothing on a busy disk)
        if self.garbage > (2 << 20) && self.garbage * 8 > self.arena.len() {
            self.compact();
        }
    }

    fn remove(&mut self, frn: u64) {
        if let Some(e) = self.ents.get_mut((frn & REC_MASK) as usize) {
            if e.len > 0 {
                self.garbage += e.len as usize;
                e.len = 0;
                self.live -= 1;
            }
        }
    }

    fn name(&self, e: &Ent) -> &str {
        // SAFETY: the arena only ever receives bytes of a &str, and (off, len) always span one whole name.
        unsafe { std::str::from_utf8_unchecked(&self.arena[e.off as usize..e.off as usize + e.len as usize]) }
    }

    /// (parent record, name) of a live record.
    fn get(&self, rec: u32) -> Option<(u32, &str)> {
        self.ents.get(rec as usize).filter(|e| e.len > 0).map(|e| (e.parent, self.name(e)))
    }

    /// `f(record number, name)` over every live entry, split across all cores; results keep record order.
    fn par_filter_map<T: Send>(&self, f: impl Fn(u32, &str) -> Option<T> + Sync) -> Vec<T> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
        let chunk = self.ents.len().div_ceil(threads).max(1);
        std::thread::scope(|s| {
            let f = &f;
            let jobs: Vec<_> = self
                .ents
                .chunks(chunk)
                .enumerate()
                .map(|(ci, c)| {
                    s.spawn(move || {
                        let live = c.iter().enumerate().filter(|(_, e)| e.len > 0);
                        live.filter_map(|(i, e)| f((ci * chunk + i) as u32, self.name(e))).collect::<Vec<T>>()
                    })
                })
                .collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
        })
    }

    fn compact(&mut self) {
        let mut arena = Vec::with_capacity(self.arena.len() - self.garbage);
        for e in self.ents.iter_mut().filter(|e| e.len > 0) {
            let s = e.off as usize;
            let off = arena.len() as u32;
            arena.extend_from_slice(&self.arena[s..s + e.len as usize]);
            e.off = off;
        }
        self.arena = arena;
        self.garbage = 0;
    }

    /// Snapshot file: header, then the slots, then the name arena. `jid`/`usn` = the journal position the
    /// snapshot is consistent with, so a later run can replay only what changed since.
    fn write_to(&self, w: &mut impl Write, jid: u64, usn: i64) -> io::Result<()> {
        w.write_all(MAGIC)?;
        for v in [jid, usn as u64, self.ents.len() as u64, self.arena.len() as u64, self.live as u64] {
            w.write_all(&v.to_le_bytes())?;
        }
        for e in &self.ents {
            w.write_all(&e.parent.to_le_bytes())?;
            w.write_all(&e.off.to_le_bytes())?;
            w.write_all(&e.len.to_le_bytes())?;
            w.write_all(&[0, 0])?;
        }
        w.write_all(&self.arena)
    }

    /// Inverse of write_to. None for anything that is not a fully consistent snapshot: the arena is read
    /// back through `from_utf8_unchecked`, so every live name is re-validated here.
    fn read_from(b: &[u8]) -> Option<(Index, u64, i64)> {
        const HEADER: usize = 8 + 5 * 8;
        if b.len() < HEADER || &b[..8] != MAGIC {
            return None;
        }
        let num = |i: usize| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap());
        let (jid, usn, n_ents, arena_len, live) = (num(0), num(1) as i64, num(2) as usize, num(3) as usize, num(4) as usize);
        if n_ents > MAX_REC || b.len() != HEADER + n_ents * 12 + arena_len {
            return None;
        }
        let arena = b[HEADER + n_ents * 12..].to_vec();
        let (mut ents, mut seen, mut used) = (Vec::with_capacity(n_ents), 0usize, 0usize);
        for c in b[HEADER..HEADER + n_ents * 12].chunks_exact(12) {
            let e = Ent { parent: u32::from_le_bytes(c[0..4].try_into().unwrap()), off: u32::from_le_bytes(c[4..8].try_into().unwrap()), len: u16::from_le_bytes(c[8..10].try_into().unwrap()) };
            if e.len > 0 {
                let name = arena.get(e.off as usize..e.off as usize + e.len as usize)?;
                std::str::from_utf8(name).ok()?;
                seen += 1;
                used += e.len as usize;
            }
            ents.push(e);
        }
        (seen == live).then(|| (Index { ents, arena, live, garbage: arena_len.saturating_sub(used) }, jid, usn))
    }

    /// Drop the slack left by growth; call once after the initial scan.
    fn shrink(&mut self) {
        self.compact();
        self.ents.shrink_to_fit();
        self.arena.shrink_to_fit();
    }
}
const SHOW: usize = 100;

fn open_volume(drive: char) -> Result<HANDLE, String> {
    let path: Vec<u16> = format!("\\\\.\\{drive}:").encode_utf16().chain([0]).collect();
    let h = unsafe {
        CreateFileW(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, ptr::null(), OPEN_EXISTING, 0, ptr::null_mut())
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(format!(
            "cannot open {drive}: (error {}). Run from an elevated (admin) shell; volume must be NTFS.",
            unsafe { GetLastError() }
        ));
    }
    Ok(h)
}

/// Calls f(frn, parent frn, reason, name) for each USN_RECORD_V2 in an ioctl reply (first 8 bytes = next cursor).
fn records(b: &[u8], mut f: impl FnMut(u64, u64, u32, String)) {
    let mut off = 8;
    while off + 60 <= b.len() {
        let r = &b[off..];
        let len = u32::from_le_bytes(r[0..4].try_into().unwrap()) as usize;
        if len == 0 || u16::from_le_bytes(r[4..6].try_into().unwrap()) != 2 {
            break; // only V2 (NTFS)
        }
        let frn = u64::from_le_bytes(r[8..16].try_into().unwrap());
        let parent = u64::from_le_bytes(r[16..24].try_into().unwrap());
        let reason = u32::from_le_bytes(r[40..44].try_into().unwrap());
        let nlen = u16::from_le_bytes(r[56..58].try_into().unwrap()) as usize;
        let noff = u16::from_le_bytes(r[58..60].try_into().unwrap()) as usize;
        let name: Vec<u16> = r[noff..noff + nlen].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        f(frn, parent, reason, String::from_utf16_lossy(&name));
        off += len;
    }
}

fn scan(h: HANDLE) -> Result<Index, String> {
    let mut idx = Index::new();
    let mut med = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: 0, LowUsn: 0, HighUsn: i64::MAX };
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let mut n = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                FSCTL_ENUM_USN_DATA,
                &med as *const _ as _,
                size_of::<MFT_ENUM_DATA_V0>() as u32,
                buf.as_mut_ptr() as _,
                buf.len() as u32,
                &mut n,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let e = unsafe { GetLastError() };
            return if e == ERROR_HANDLE_EOF {
                idx.shrink();
                Ok(idx)
            } else { Err(format!("FSCTL_ENUM_USN_DATA failed (error {e})")) };
        }
        let b = &buf[..n as usize];
        med.StartFileReferenceNumber = u64::from_le_bytes(b[..8].try_into().unwrap());
        records(b, |frn, parent, _, name| {
            idx.insert(frn, parent, &name);
        });
    }
}

fn journal(h: HANDLE) -> Result<USN_JOURNAL_DATA_V0, String> {
    let mut j: USN_JOURNAL_DATA_V0 = unsafe { std::mem::zeroed() };
    let mut n = 0u32;
    let query = |j: &mut USN_JOURNAL_DATA_V0, n: &mut u32| unsafe {
        DeviceIoControl(h, FSCTL_QUERY_USN_JOURNAL, ptr::null(), 0, j as *mut _ as _, size_of::<USN_JOURNAL_DATA_V0>() as u32, n, ptr::null_mut()) != 0
    };
    if query(&mut j, &mut n) {
        return Ok(j);
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_JOURNAL_NOT_ACTIVE {
        return Err(format!("USN journal not available (error {err})"));
    }
    // A drive nobody asked for one yet (a games or data disk) has none and the search used to give up on it. Made with
    // Windows' own default size (32 MB, grown 8 MB at a time), as its indexer would; nothing else on the drive changes.
    let create = CREATE_USN_JOURNAL_DATA { MaximumSize: 32 << 20, AllocationDelta: 8 << 20 };
    let made = unsafe { DeviceIoControl(h, FSCTL_CREATE_USN_JOURNAL, &create as *const _ as _, size_of::<CREATE_USN_JOURNAL_DATA>() as u32, ptr::null_mut(), 0, &mut n, ptr::null_mut()) != 0 };
    if !made || !query(&mut j, &mut n) {
        return Err(format!("USN journal not available and could not be made (error {})", unsafe { GetLastError() }));
    }
    Ok(j)
}

/// The live index plus the journal position it is consistent with. Index and position change together
/// under one lock, so a snapshot taken under that lock can always be resumed from `usn`.
struct Shared {
    idx: Index,
    jid: u64,
    usn: i64,
    dirty: bool, // changed since the last snapshot
}

/// Applies journal changes to the shared index. Returns only when the journal can no longer be followed.
fn tail(drive: char, sh: &Mutex<Shared>) {
    let h = match open_volume(drive) {
        Ok(h) => h,
        Err(e) => return eprintln!("{e}"),
    };
    let mask = USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_RENAME_NEW_NAME;
    let mut buf = vec![0u8; 1 << 16];
    let (jid, mut usn) = {
        let g = sh.lock().unwrap();
        (g.jid, g.usn)
    };
    loop {
        let rd = READ_USN_JOURNAL_DATA_V0 { StartUsn: usn, ReasonMask: mask, ReturnOnlyOnClose: 0, Timeout: 1, BytesToWaitFor: 1, UsnJournalID: jid };
        let mut n = 0u32;
        let ok = unsafe {
            DeviceIoControl(h, FSCTL_READ_USN_JOURNAL, &rd as *const _ as _, size_of::<READ_USN_JOURNAL_DATA_V0>() as u32, buf.as_mut_ptr() as _, buf.len() as u32, &mut n, ptr::null_mut())
        };
        if ok == 0 {
            eprintln!("journal read failed (error {}); rebuilding the index", unsafe { GetLastError() });
            unsafe { CloseHandle(h) };
            return;
        }
        let b = &buf[..n as usize];
        usn = i64::from_le_bytes(b[..8].try_into().unwrap());
        let mut g = sh.lock().unwrap();
        if b.len() > 8 {
            records(b, |frn, parent, reason, name| {
                if reason & USN_REASON_FILE_DELETE != 0 {
                    g.idx.remove(frn);
                } else {
                    g.idx.insert(frn, parent, &name);
                }
            });
            g.dirty = true;
        }
        g.usn = usn;
    }
}

/// Keeps the index current for as long as the process lives: follow the journal, and when that is no
/// longer possible (journal wrapped past us, recreated, volume remounted) index from scratch and go on.
fn maintain(drive: char, sh: Arc<Mutex<Shared>>) {
    loop {
        tail(drive, &sh);
        thread::sleep(Duration::from_secs(10)); // never spin if the failure is persistent
        loop {
            match open_volume(drive).and_then(|h| {
                // cursor first, then scan: nothing is missed
                let r = journal(h).and_then(|j| scan(h).map(|idx| (idx, j)));
                unsafe { CloseHandle(h) };
                r
            }) {
                Ok((idx, j)) => {
                    *sh.lock().unwrap() = Shared { idx, jid: j.UsnJournalID, usn: j.NextUsn, dirty: true };
                    eprintln!("index rebuilt");
                    break;
                }
                Err(e) => {
                    eprintln!("rebuild failed: {e}; retrying in 30s");
                    thread::sleep(Duration::from_secs(30));
                }
            }
        }
    }
}

/// Per-drive snapshot path. Under the account's own LOCALAPPDATA: for the SYSTEM service that is its private
/// profile, so other users cannot read a listing of every file name on the disk.
fn index_path(drive: char) -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("rs-search").join(format!("index-{drive}.bin")))
}

/// The saved index and the journal position to resume from, if it still fits this volume's journal.
fn load_saved(drive: char, j: &USN_JOURNAL_DATA_V0) -> Option<(Index, i64)> {
    let (idx, jid, usn) = Index::read_from(&fs::read(index_path(drive)?).ok()?)?;
    (jid == j.UsnJournalID && usn >= j.FirstUsn && usn <= j.NextUsn).then_some((idx, usn))
}

/// Writes the snapshot (temp file + rename, so a crash never leaves a torn file) if anything changed.
fn save(drive: char, sh: &Mutex<Shared>) {
    let Some(path) = index_path(drive) else { return };
    let mut g = sh.lock().unwrap();
    if !g.dirty {
        return;
    }
    let tmp = path.with_extension("tmp");
    let r = fs::create_dir_all(path.parent().unwrap()).and_then(|_| {
        let mut w = BufWriter::new(File::create(&tmp)?);
        g.idx.write_to(&mut w, g.jid, g.usn)?;
        w.flush()?;
        fs::rename(&tmp, &path)
    });
    match r {
        Ok(()) => g.dirty = false,
        Err(e) => eprintln!("cannot save index to {}: {e}", path.display()),
    }
}

const SAVE_EVERY: Duration = Duration::from_secs(600);

fn full_path(idx: &Index, drive: char, mut rec: u32) -> String {
    let mut parts = Vec::new();
    // depth cap guards against cycles in a corrupt index
    while let Some((parent, name)) = idx.get(rec) {
        parts.push(name);
        rec = parent;
        if parts.len() > 256 {
            break;
        }
    }
    parts.reverse();
    format!("{drive}:\\{}", parts.join("\\"))
}

/// Case-insensitive `name.contains(t)` for an already-lowercase `t`. Names are scanned millions of times
/// per query, so the ASCII case (nearly all names) must not allocate.
fn contains_ci(name: &str, t: &str) -> bool {
    if name.is_ascii() && t.is_ascii() {
        let (h, n) = (name.as_bytes(), t.as_bytes());
        if n.is_empty() {
            return true;
        }
        if n.len() > h.len() {
            return false;
        }
        // hand-rolled: the first-byte test rejects almost every position without a call
        'at: for i in 0..=h.len() - n.len() {
            if h[i].to_ascii_lowercase() != n[0] {
                continue;
            }
            for j in 1..n.len() {
                if h[i + j].to_ascii_lowercase() != n[j] {
                    continue 'at;
                }
            }
            return true;
        }
        false
    } else {
        name.to_lowercase().contains(t)
    }
}

/// Ranked paths (exact name, then name starts with first term, then the rest; shorter names first) and total hit count.
fn query(idx: &Index, drive: char, terms: &[String]) -> (Vec<String>, usize) {
    // Shortcuts (.lnk) are candidates first: Start Menu entries are how apps get found, and a plain
    // name-length cut could drop "Google Chrome.lnk" behind hundreds of chrome_*.pak files.
    let mut hits: Vec<(u8, u8, usize, u32)> = idx.par_filter_map(|rec, n| {
        if !terms.iter().all(|t| contains_ci(n, t)) {
            return None;
        }
        let n = n.to_lowercase(); // only for the few hits
        let rank = if n == terms[0] { 0 } else if n.starts_with(&terms[0]) { 1 } else { 2 };
        Some((!(n.ends_with(".lnk") || n.ends_with(".exe")) as u8, rank, n.len(), rec))
    });
    let total = hits.len();
    // shortcut: ties beyond the best CAND candidates are cut in arbitrary order; raise CAND if that ever shows.
    const CAND: usize = 1000;
    if hits.len() > CAND {
        hits.select_nth_unstable(CAND - 1);
        hits.truncate(CAND);
    }
    // Order: Start Menu apps, other shortcuts (.lnk), .exe files, everything else; inside a tier by name match rank;
    // ties: OS component stores (WinSxS, WindowsApps) last, then shorter paths first.
    let mut paths: Vec<(u8, u8, u8, usize, String)> = hits
        .into_iter()
        .map(|(_, rank, _, f)| {
            let p = full_path(idx, drive, f);
            let l = p.to_lowercase();
            let tier = if l.ends_with(".lnk") { if l.contains(START_MENU) { 0 } else { 1 } } else if l.ends_with(".exe") { 2 } else { 3 };
            let junk = JUNK.iter().any(|j| l.contains(j)) as u8;
            (tier, rank, junk, p.len(), p)
        })
        .collect();
    paths.sort_unstable();
    (paths.into_iter().take(SHOW).map(|t| t.4).collect(), total)
}

const START_MENU: &str = "\\start menu\\programs\\";

const JUNK: [&str; 2] = ["\\winsxs\\", "\\windowsapps\\"];

fn render(idx: &Index, drive: char, terms: &[String]) -> String {
    let (paths, total) = query(idx, drive, terms);
    let mut out = paths.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    if total > SHOW {
        out += &format!("... {} more\n", total - SHOW);
    }
    out
}

/// Pipe security: only SYSTEM, Administrators and `allow` (a user SID) get access. None = Windows' default for a pipe
/// (full control for SYSTEM, Administrators and the owner; others may read but cannot send a query).
fn pipe_security(allow: Option<&str>) -> Result<Option<SECURITY_ATTRIBUTES>, String> {
    let Some(sid) = allow else { return Ok(None) };
    let sddl: Vec<u16> = format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})").encode_utf16().chain([0]).collect();
    let mut sd = ptr::null_mut();
    let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("bad --allow SID (error {})", unsafe { GetLastError() }));
    }
    // sd is intentionally never freed: it lives as long as the pipe, i.e. the process
    Ok(Some(SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 }))
}

enum ServeLock {
    Owned,
    AlreadyRunning,
    Untracked,
}

struct MutexHandle(windows_sys::Win32::Foundation::HANDLE);
impl Drop for MutexHandle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Keeps one `rs --serve` per drive across the whole machine (session 0 boot task and elevated desktop processes alike).
/// The handle is leaked on purpose: closing the last handle destroys the mutex, so holding it open IS the lock until exit.
fn acquire_serve_mutex(drive: char) -> ServeLock {
    use windows_sys::Win32::System::Threading::CreateMutexW;
    for scope in ["Global", "Local"] {
        let name: Vec<u16> = format!("{scope}\\WinRustRsServe-{drive}").encode_utf16().chain([0]).collect();
        unsafe {
            let h = CreateMutexW(ptr::null(), 0, name.as_ptr());
            if h.is_null() {
                continue; // e.g. Global namespace denied to a non-elevated caller: try the session namespace
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return ServeLock::AlreadyRunning;
            }
            std::mem::forget(MutexHandle(h));
            return ServeLock::Owned;
        }
    }
    ServeLock::Untracked // could not create a mutex: serve anyway (FILE_FLAG_FIRST_PIPE_INSTANCE guards the pipe name)
}

fn serve(drive: char, allow: Option<String>) -> Result<(), String> {
    let sa = pipe_security(allow.as_deref())?;
    // Open the volume before taking the per-drive mutex: a non-elevated starter fails here immediately and never blocks
    // an elevated service instance from claiming the drive.
    let h = open_volume(drive)?;
    match acquire_serve_mutex(drive) {
        ServeLock::Owned => {}
        ServeLock::AlreadyRunning => {
            serve_journal(&format!("drive {drive} already has a server; duplicate pid={} exiting", std::process::id()));
            unsafe { CloseHandle(h) };
            return Ok(()); // exit code 0 so task RestartOnFailure does not restart the duplicate
        }
        ServeLock::Untracked => serve_journal("serve mutex unavailable; continuing with first-pipe guard"),
    }
    let j = journal(h)?; // read the cursor BEFORE scanning so no change is missed
    let t = Instant::now();
    // A saved snapshot is only a head start: the journal replays everything that changed since it was written.
    let (idx, usn, how) = match load_saved(drive, &j) {
        Some((idx, usn)) => (idx, usn, "loaded"),
        None => (scan(h)?, j.NextUsn, "scanned"),
    };
    unsafe { CloseHandle(h) };
    eprintln!("{how} {} entries in {:?}, serving {}", idx.len(), t.elapsed(), pipe_name(drive));
    let idx = Arc::new(Mutex::new(Shared { idx, jid: j.UsnJournalID, usn, dirty: how == "scanned" }));

    let sh = idx.clone();
    thread::spawn(move || maintain(drive, sh));
    let sh = idx.clone();
    thread::spawn(move || loop {
        save(drive, &sh);
        thread::sleep(SAVE_EVERY);
    });

    let name: Vec<u16> = pipe_name(drive).encode_utf16().chain([0]).collect();
    // the index names every file on the drive, other users' too: it is answered on this PC only, never over the network.
    // All instances are made at once and never closed: with the maximum reached, nobody who may write to the pipe (which
    // includes making instances) can add one of their own. Several, because one instance answers one client at a time:
    // the search pane, the search card and Start ask at the same moment, and with a single instance every other client
    // got ERROR_PIPE_BUSY and gave up with no results. A client that connects and says nothing holds up only one.
    const INSTANCES: u32 = 8;
    let mut pipes = Vec::new();
    for i in 0..INSTANCES {
        let first = if i == 0 { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        let pipe = unsafe {
            CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_DUPLEX | first, PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, INSTANCES, 1 << 16, 1 << 16, 0, sa.as_ref().map_or(ptr::null(), |s| s as *const _))
        };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(format!("cannot create pipe (error {}); is a server already running?", unsafe { GetLastError() }));
        }
        pipes.push(pipe as usize);
    }
    serve_journal(&format!("serving {drive} pid={}", std::process::id()));
    {
        let idx = idx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(300));
            serve_journal(&format!("alive entries={}", idx.lock().map(|i| i.idx.len()).unwrap_or(0)));
        });
    }
    let own = pipes.pop().unwrap_or_default();
    for pipe in pipes {
        let idx = idx.clone();
        thread::spawn(move || answer(pipe as HANDLE, drive, &idx));
    }
    answer(own as HANDLE, drive, &idx)
}

/// One pipe instance: a client at a time, for ever.
fn answer(pipe: HANDLE, drive: char, idx: &Mutex<Shared>) -> ! {
    loop {
        let ok = unsafe { ConnectNamedPipe(pipe, ptr::null_mut()) };
        if ok != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED {
            // ManuallyDrop: the pipe handle is reused for the next client, so File must not close it
            let mut f = ManuallyDrop::new(unsafe { File::from_raw_handle(pipe as _) });
            let mut buf = [0u8; 4096];
            if let Ok(n) = f.read(&mut buf) {
                let terms = split_terms(&String::from_utf8_lossy(&buf[..n]));
                if !terms.is_empty() {
                    let out = render(&idx.lock().unwrap().idx, drive, &terms);
                    let _ = f.write_all(out.as_bytes());
                    let _ = f.sync_all(); // FlushFileBuffers: wait until the client has read the reply
                }
            }
        }
        unsafe { DisconnectNamedPipe(pipe) };
    }
}

/// rs --bench <term>: scan once, then time the query 5 times (separates query cost from pipe/process overhead).
fn bench(drive: char, args: &[String]) -> Result<(), String> {
    let terms = split_terms(&args.join(" "));
    if terms.is_empty() {
        return Err("usage: rs --bench <term>".into());
    }
    let idx = scan(open_volume(drive)?)?;
    for _ in 0..5 {
        let t = Instant::now();
        let (_, total) = query(&idx, drive, &terms);
        println!("query {:?} -> {total} hits in {:?}", terms, t.elapsed());
    }
    Ok(())
}

const TASK: &str = "rs-search";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Native tools only: PowerShell exits 0 on non-terminating cmdlet errors (so a failed Register-ScheduledTask looked like
/// a successful install on Kit 73's Surface) and ScheduledTasks cmdlets are unreliable on 15035 ARM32 / ConstrainedLanguage.
fn tool(program: &str, args: &[&str]) -> Result<String, String> {
    tool_timeout(program, args, 90)
}

/// Bounded native tool run: never let `schtasks`/`taskkill`/`whoami` hang `--install` forever (Kit 75 saw schtasks
/// stuck Queued). Output is drained on threads so a full pipe buffer cannot deadlock the child.
fn tool_timeout(program: &str, args: &[&str], limit_secs: u64) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let (tx_o, rx_o) = std::sync::mpsc::channel();
    let (tx_e, rx_e) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let mut v = Vec::new(); let _ = std::io::Read::read_to_end(&mut so, &mut v); let _ = tx_o.send(v); });
    std::thread::spawn(move || { let mut v = Vec::new(); let _ = std::io::Read::read_to_end(&mut se, &mut v); let _ = tx_e.send(v); });
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if t0.elapsed().as_secs() < limit_secs => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => break Err(()),
            Err(_) => break Err(()),
        }
    };
    let Ok(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        let msg = format!("{program} {:?} timed out after {limit_secs} s (killed)", args);
        install_log(&msg);
        return Err(msg);
    };
    let stdout = rx_o.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
    let stderr = rx_e.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
    let text = format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
    if status.success() {
        Ok(text.trim().to_string())
    } else {
        Err(format!("{program} {:?} failed (exit {:?}): {}", args, status.code(), text.trim()))
    }
}

/// Serializes `rs.exe --install` / `rs.exe --uninstall` across processes: overlapping fresh-install runs had one
/// run's uninstall taskkilling the other run's `--install` mid-way (Kit 77).
struct RsInstallMutex(isize);
impl RsInstallMutex {
    fn acquire() -> Result<Self, String> {
        unsafe {
            use windows_sys::Win32::{Foundation::{ERROR_ALREADY_EXISTS, CloseHandle, GetLastError}, System::Threading::CreateMutexW};
            let name: Vec<u16> = "Local\\WinRustRsInstallMutex".encode_utf16().chain([0]).collect();
            let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if h.is_null() {
                return Ok(Self(0)); // could not create the mutex: don't block install on that alone
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                install_log("another rs.exe install/uninstall is already running; refusing to overlap");
                return Err("another rs.exe install or uninstall is already running — wait for it to finish".into());
            }
            install_log("acquired install mutex");
            Ok(Self(h as isize))
        }
    }
}
impl Drop for RsInstallMutex {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0 as _) };
        }
    }
}

/// Only long-running search servers (`--serve`) may be killed during install cleanup — never a concurrent
/// `rs.exe --install` or `rs.exe --uninstall` (or an interactive query).
fn is_serve_cmdline(cmd: &str) -> bool {
    let toks: Vec<&str> = cmd.split_whitespace().collect();
    toks.iter().any(|t| t.eq_ignore_ascii_case("--serve")) && !toks.iter().any(|t| t.eq_ignore_ascii_case("--install") || t.eq_ignore_ascii_case("--uninstall"))
}

fn install_log(line: &str) {
    use std::io::Write;
    eprintln!("[rs-install] {line}");
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = env::var_os("ProgramData").map(|p| PathBuf::from(p).join("WinRust")).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData\WinRust"));
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("diag-rs-install.log")) {
        let _ = writeln!(f, "[{t}] {line}");
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// Boot-time SYSTEM task XML (S-1-5-18 needs no password). Windows' own built-in SYSTEM tasks omit <LogonType>
/// (Principal is just UserId S-1-5-18 + RunLevel): Kit 74 on build 15035 rejected <LogonType>ServiceAccount</LogonType>
/// with "(2,242):LogonType:ServiceAccount ... incorrectly formatted or out of range". Registered via `schtasks /XML`
/// as src/install/session.rs does for the shell's other 15035 tasks.
fn task_xml(exe: &std::path::Path, drive: char, sid: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\
         <Triggers><BootTrigger><Enabled>true</Enabled></BootTrigger></Triggers>\
         <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\
         <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
         <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><AllowHardTerminate>true</AllowHardTerminate><StartWhenAvailable>true</StartWhenAvailable>\
         <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority>\
         <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure></Settings>\
         <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>-d {drive} --serve --allow {}</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions></Task>",
        xml_escape(&exe.display().to_string()),
        xml_escape(sid),
        xml_escape(&install_dir().display().to_string())
    )
}

/// Command line for the non-XML `schtasks /Create /TR` fallback (no XML parser involved).
fn task_run_tr(exe: &std::path::Path, drive: char, sid: &str) -> String {
    format!("\"{}\" -d {} --serve --allow {}", exe.display(), drive, sid)
}

fn task_cli_create_args(task_name: &str, tr: &str) -> Vec<String> {
    ["/Create", "/TN", task_name, "/TR", tr, "/SC", "ONSTART", "/RU", "SYSTEM", "/RL", "HIGHEST", "/F"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// Only our own service tasks: exact legacy `rs-search` or `rs-search-<letter>`. A trailing slash/name like
/// `rs-search-helper` is never touched.
fn is_service_task(name: &str) -> bool {
    let n = name.trim().trim_start_matches('\\');
    if n.eq_ignore_ascii_case(TASK) {
        return true;
    }
    n.len() == TASK.len() + 2 && n.as_bytes()[TASK.len()] == b'-' && n.as_bytes()[TASK.len() + 1].is_ascii_alphabetic()
}

/// Existing service task names (without the leading backslash) from `schtasks /Query /FO CSV /NH`.
fn existing_service_tasks(csv: &str) -> Vec<String> {
    csv.lines()
        .filter_map(|line| {
            let rest = line.trim_start().strip_prefix('"')?;
            let end = rest.find('"')?;
            let name = rest[..end].trim_start_matches('\\');
            is_service_task(name).then(|| name.to_string())
        })
        .collect()
}

fn install_dir() -> std::path::PathBuf {
    PathBuf::from(&env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into())).join("rs-search")
}

/// PIDs of running rs.exe processes other than our own (taskkill /IM rs.exe from an installer named rs.exe would kill
/// the installer itself mid-install).
fn other_rs_pids(csv: &str, self_pid: u32) -> Vec<u32> {
    csv.lines()
        .filter_map(|line| {
            let rest = line.trim_start().strip_prefix('"')?;
            let img_end = rest.find('"')?;
            if !rest[..img_end].eq_ignore_ascii_case("rs.exe") {
                return None;
            }
            let tail = rest[img_end + 1..].trim_start_matches(',').trim_start_matches('"');
            let pid_end = tail.find('"')?;
            let pid: u32 = tail[..pid_end].parse().ok()?;
            (pid != self_pid && pid != 0).then_some(pid)
        })
        .collect()
}

/// Ends old instances and deletes their tasks so a locked `Program Files\rs-search\rs.exe` cannot survive into the
/// new install (fresh-install saw "could not move C:\Program Files\rs-search" on the device).
fn stop_and_delete_service_tasks() -> Result<(), String> {
    install_log("cleanup: querying scheduled tasks");
    let csv = tool("schtasks", &["/Query", "/FO", "CSV", "/NH"]).unwrap_or_else(|e| {
        install_log(&format!("task list failed: {e}"));
        String::new()
    });
    let names = existing_service_tasks(&csv);
    install_log(&format!("cleanup: ending {} service task(s) {names:?}", names.len()));
    for name in &names {
        if let Err(e) = tool("schtasks", &["/End", "/TN", name]) {
            install_log(&format!("schtasks /End {name}: {e}"));
        }
    }
    install_log("cleanup: checking running rs.exe processes");
    match tool("tasklist", &["/FI", "IMAGENAME eq rs.exe", "/FO", "CSV", "/NH"]) {
        Ok(list) => {
            for pid in other_rs_pids(&list, std::process::id()) {
                let cmd = winrust_common::proc::cmdline(pid).unwrap_or_default();
                if !is_serve_cmdline(&cmd) {
                    install_log(&format!("leaving non-serve rs.exe pid={pid} alone (cmd={cmd:?})"));
                    continue;
                }
                install_log(&format!("ending stale rs.exe --serve pid={pid}"));
                let pid_s = pid.to_string();
                let _ = tool("taskkill", &["/F", "/PID", &pid_s]);
            }
        }
        Err(e) => install_log(&format!("tasklist failed: {e}")),
    }
    std::thread::sleep(Duration::from_millis(500));
    for name in &names {
        for attempt in 0..5 {
            install_log(&format!("cleanup: schtasks /Delete {name} (attempt {})", attempt + 1));
            match tool("schtasks", &["/Delete", "/TN", name, "/F"]) {
                Ok(out) => {
                    install_log(&format!("deleted task {name}: {out}"));
                    break;
                }
                Err(e) if attempt < 4 => {
                    install_log(&format!("delete {name} retry {attempt}: {e}"));
                    std::thread::sleep(Duration::from_millis(500));
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

fn pipe_up(drive: char) -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open(winrust_common::search::pipe_name(drive)).is_ok()
}

/// Starts `rs --serve` directly, detached from the installer's/search caller's console and lifetime. On 15035 ARM32 a
/// SYSTEM background task started by `schtasks /Run` sits in `Queued` indefinitely (never launches its process), whereas
/// a directly started elevated `rs.exe` scans in 4-7 s and serves immediately.
fn spawn_server(exe: &std::path::Path, drive: char, sid: &str) -> Result<u32, String> {
    use std::os::windows::process::CommandExt;
    let child = std::process::Command::new(exe)
        .args(["-d", &drive.to_string(), "--serve", "--allow", sid])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | 0x0000_0200) // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        .spawn()
        .map_err(|e| format!("cannot start {} --serve: {e}", exe.display()))?;
    Ok(child.id()) // Child dropped without wait: Windows does not kill the child when the launcher exits
}

/// Runs `rs --serve` for every fixed NTFS drive at boot, as SYSTEM, from Program Files (admin-only writable:
/// a SYSTEM task must never run a binary from a user-writable folder). The installing user gets the pipes.
/// Success is only reported once the named pipe actually accepts a connection.
fn install() -> Result<(), String> {
    let _guard = RsInstallMutex::acquire()?;
    install_log("install step: resolving user SID");
    // the installer passes the signed-in user's SID when UAC was answered with another administrator
    let (sid, who) = match env::var(winrust_common::reg::SID_ENV).ok().filter(|s| winrust_common::reg::valid_sid(s)) {
        Some(sid) => (sid, String::new()),
        None => {
            let who = tool("whoami", &["/user", "/fo", "csv", "/nh"])?;
            (who.trim().rsplit('"').nth(1).unwrap_or("").trim().to_string(), who) // "DOM\user","S-1-5-..."
        }
    };
    if !winrust_common::reg::valid_sid(&sid) {
        return Err(format!("cannot determine your SID from: {who}"));
    }
    let drives = fixed_ntfs_drives();
    if drives.is_empty() {
        return Err("no fixed NTFS drives found".into());
    }
    install_log(&format!("install begin: drives={drives:?} sid={sid}"));
    stop_and_delete_service_tasks()?;
    let dir = install_dir();
    let dst = dir.join("rs.exe");
    let me = env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e} (run as admin)", dir.display()))?;
    if me.canonicalize().ok() != dst.canonicalize().ok() {
        let want_len = std::fs::metadata(&me).map(|m| m.len()).unwrap_or(0);
        let mut last_err = String::new();
        let mut copied = false;
        for attempt in 0..20 {
            match std::fs::copy(&me, &dst) {
                Ok(n) if n == want_len => {
                    copied = true;
                    break;
                }
                Ok(n) => last_err = format!("copied {n} of {want_len} bytes"),
                Err(e) => last_err = e.to_string(),
            }
            std::thread::sleep(Duration::from_millis(300));
            if attempt == 5 {
                let _ = stop_and_delete_service_tasks();
            }
        }
        if !copied {
            return Err(format!("copy to {}: {last_err}", dst.display()));
        }
    }
    install_log("binary in place");
    // Stored beside rs.exe (admin-only writable) so elevated search clients can restart --serve with the right --allow SID.
    std::fs::write(dir.join("allow-sid.txt"), format!("{sid}\r\n")).map_err(|e| format!("write allow-sid.txt: {e}"))?;
    for &d in &drives {
        install_log(&format!("install step: registering and starting drive {d} service"));
        let task_name = format!("rs-search-{d}");
        let xml = task_xml(&dst, d, &sid);
        let tmp = env::temp_dir().join(format!("rs-task-{d}-{}.xml", std::process::id()));
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&tmp, &bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        let create = tool("schtasks", &["/Create", "/TN", &task_name, "/XML", &tmp.to_string_lossy(), "/F"]);
        let _ = std::fs::remove_file(&tmp);
        match create {
            Ok(out) => install_log(&format!("created task {task_name} from XML: {out}")),
            Err(xml_err) => {
                install_log(&format!("XML task create failed for {task_name}: {xml_err}; trying schtasks /TR /RU SYSTEM"));
                let tr = task_run_tr(&dst, d, &sid);
                let args = task_cli_create_args(&task_name, &tr);
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                tool("schtasks", &refs).map_err(|cli_err| format!("create {task_name} task: XML failed ({xml_err}); fallback failed ({cli_err})"))?;
                install_log(&format!("created task {task_name} via schtasks /TR fallback"));
            }
        }
        // Start now directly (proven on 15035); the boot task and /Run cover reboot. The per-drive mutex makes sure only
        // one --serve instance indexes and serves the drive even if both paths start a process.
        let pid = spawn_server(&dst, d, &sid).map_err(|e| {
            install_log(&format!("direct serve start failed for {d}: {e}"));
            e
        })?;
        let task_run = match tool("schtasks", &["/Run", "/TN", &task_name]) {
            Ok(out) => format!("ok ({out})"),
            Err(e) => format!("failed ({e})"),
        };
        install_log(&format!("task rs-search-{d} created; started rs.exe --serve directly (pid {pid}); schtasks /Run {task_run}; waiting for pipe"));
        let deadline = Instant::now() + Duration::from_secs(25);
        let mut up = pipe_up(d);
        while !up && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
            up = pipe_up(d);
        }
        if !up {
            let q = tool("schtasks", &["/Query", "/TN", &format!("rs-search-{d}"), "/FO", "LIST", "/V"]).unwrap_or_default();
            install_log(&format!("task rs-search-{d} never served its pipe:\n{q}"));
            return Err(format!("rs-search-{d} task did not start its search pipe within 25 s; see ProgramData\\WinRust\\diag-rs-serve.log and serve-{d}.log"));
        }
        install_log(&format!("pipe rs-search-{d} is answering"));
    }
    let names: Vec<String> = drives.iter().map(|d| format!("{d}:")).collect();
    println!("installed to {} and verified serving {}. Query with: rs <term>", dst.display(), names.join(" "));
    Ok(())
}

fn uninstall() -> Result<(), String> {
    let _guard = RsInstallMutex::acquire()?;
    install_log("uninstall begin");
    stop_and_delete_service_tasks()?;
    let dir = install_dir();
    for attempt in 0..20 {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) if attempt < 19 => {
                if attempt == 4 {
                    let _ = stop_and_delete_service_tasks();
                }
                std::thread::sleep(Duration::from_millis(500));
                let _ = e;
            }
            Err(e) => {
                install_log(&format!("could not remove {}: {e}", dir.display()));
                return Err(format!("cannot remove {} (a search service process may still hold it): {e}", dir.display()));
            }
        }
    }
    // the service's saved indexes live in SYSTEM's profile
    let _ = std::fs::remove_dir_all(PathBuf::from(env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join(r"System32\config\systemprofile\AppData\Local\rs-search"));
    install_log("uninstall complete");
    println!("uninstalled");
    Ok(())
}

fn split_terms(s: &str) -> Vec<String> {
    s.split_whitespace().map(|t| t.to_lowercase()).collect()
}

/// The boot task has no console, so stderr would go nowhere: when run from Program Files, send it to serve-<drive>.log there
/// (admin-only writable, unlike ProgramData where a user could plant a link for SYSTEM to follow). Restarted at 1 MB.
fn serve_log(drive: char) {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
    if !env::current_exe().is_ok_and(|e| e.starts_with(install_dir())) {
        return;
    }
    let p = install_dir().join(format!("serve-{drive}.log"));
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::remove_file(&p);
    }
    let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) else { return };
    unsafe { SetStdHandle(STD_ERROR_HANDLE, f.into_raw_handle() as _) };
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    eprintln!("[{t}] serve {drive}: start"); // unix seconds, like the launcher's install.log
}

/// winrust-rt: the serve journal in %ProgramData%\WinRust (collect.cmd sweeps it back with the results).
fn serve_journal(line: &str) {
    use std::io::Write;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = env::var_os("ProgramData").map(|p| std::path::PathBuf::from(p).join("WinRust")).unwrap_or_else(|| r"C:\ProgramData\WinRust".into());
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("diag-rs-serve.log");
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::remove_file(&p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{t}] {line}");
    }
}

fn main() {
    winrust_common::pgo::init(); // winrust-rt: periodic PGO profile flush on instrumented builds
    let mut args: Vec<String> = env::args().skip(1).collect();
    let (mut drive, mut explicit) = ('C', None);
    if args.first().map(|a| a == "-d").unwrap_or(false) && args.len() >= 2 {
        drive = args[1].chars().next().unwrap_or('C').to_ascii_uppercase();
        explicit = Some(drive);
        args.drain(..2);
    }
    let cmd = args.first().map(String::as_str);
    if cmd == Some("--serve") {
        serve_log(drive);
    }
    if matches!(cmd, Some("--serve" | "--install" | "--uninstall" | "--bench")) {
        let allow = args.iter().position(|a| a == "--allow").and_then(|i| args.get(i + 1)).cloned();
        if cmd == Some("--serve") {
            // winrust-rt: the device journal (collect.cmd sweeps ProgramData\WinRust): the boot-time service
            // kept vanishing with no trace; this records its life so the next results archive tells us why
            serve_journal(&format!("start pid={} exe={:?} args={:?}", std::process::id(), std::env::current_exe(), std::env::args().collect::<Vec<_>>()));
            let default = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                serve_journal(&format!("PANIC {info}"));
                default(info);
            }));
        } else if matches!(cmd, Some("--install" | "--uninstall")) {
            let default = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                install_log(&format!("PANIC pid={} {info}", std::process::id()));
                default(info);
            }));
        }
        let r = match cmd {
            Some("--serve") => {
                let r = std::panic::catch_unwind(|| serve(drive, allow));
                match r {
                    Ok(Ok(())) => { serve_journal("serve returned (the loop ended?)"); Ok(()) }
                    Ok(Err(e)) => { serve_journal(&format!("serve error: {e}")); Err(e) }
                    Err(_) => { serve_journal("serve panicked (see the PANIC line)"); Err("panic".into()) }
                }
            }
            Some("--install") => install(),
            Some("--bench") => bench(drive, &args[1..]),
            _ => uninstall(),
        };
        if let Err(e) = r {
            if matches!(cmd, Some("--install" | "--uninstall")) {
                install_log(&format!("FAILED (exit 1): {e}"));
            }
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let q = args.join(" ");
    let terms = split_terms(&q);
    if terms.is_empty() {
        eprintln!("usage: rs [-d X] <term>...   |   rs [-d X] --serve");
        std::process::exit(2);
    }

    // Ask every drive's service; a missing pipe only means that drive has none.
    let mut answered = false;
    for d in explicit.map_or_else(drive_letters, |d| vec![d]) {
        match ask(d, &q) {
            Some(Ok(out)) => {
                answered = true;
                print!("{out}");
            }
            Some(Err(e)) => {
                eprintln!("cannot reach the {d}: service: {e}");
                std::process::exit(1);
            }
            None => {}
        }
    }
    if answered {
        return;
    }
    // No service anywhere: scan the volume(s) ourselves (needs an admin shell).
    for d in explicit.map_or_else(fixed_ntfs_drives, |d| vec![d]) {
        let t = Instant::now();
        let idx = open_volume(d).and_then(scan).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        });
        eprintln!("no server running; indexed {} entries on {d}: in {:?}", idx.len(), t.elapsed());
        print!("{}", render(&idx, d, &terms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_task_xml_runs_system_at_boot_with_expected_arguments() {
        let xml = task_xml(std::path::Path::new(r"C:\Program Files\rs-search\rs.exe"), 'C', "S-1-5-21-1-2-3-1001");
        assert!(xml.contains("<Principal id=\"Author\"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal>"));
        assert!(!xml.contains("<LogonType>"), "15035 schtasks rejects ServiceAccount LogonType; SYSTEM tasks omit it");
        assert!(xml.contains("<BootTrigger><Enabled>true</Enabled></BootTrigger>"));
        assert!(xml.contains("<Command>C:\\Program Files\\rs-search\\rs.exe</Command>"));
        assert!(xml.contains("<Arguments>-d C --serve --allow S-1-5-21-1-2-3-1001</Arguments>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(!xml.contains("powershell"));
        assert_eq!(xml_escape(r#"a&b<"c">"#), "a&amp;b&lt;&quot;c&quot;&gt;");
        let tr = task_run_tr(std::path::Path::new(r"C:\Program Files\rs-search\rs.exe"), 'C', "S-1-5-21-1-2-3-1001");
        assert_eq!(tr, r#""C:\Program Files\rs-search\rs.exe" -d C --serve --allow S-1-5-21-1-2-3-1001"#);
        let args = task_cli_create_args("rs-search-C", &tr);
        assert!(args.windows(2).any(|w| w == ["/RU", "SYSTEM"]) && args.windows(2).any(|w| w == ["/SC", "ONSTART"]));
        assert!(!args.iter().any(|a| a.contains("powershell")));
    }

    #[test]
    fn serve_mutex_lets_only_one_process_claim_a_drive() {
        assert!(matches!(acquire_serve_mutex('!'), ServeLock::Owned));
        assert!(matches!(acquire_serve_mutex('!'), ServeLock::AlreadyRunning));
        assert!(matches!(acquire_serve_mutex('@'), ServeLock::Owned));
    }

    #[test]
    fn service_task_and_pid_parsers_touch_only_our_tasks_and_never_kill_self() {
        assert!(is_service_task(r"\rs-search-C") && is_service_task("RS-SEARCH-c"));
        assert!(is_service_task(r"\rs-search")); // legacy non-drive task
        assert!(!is_service_task(r"\rs-search-helper") && !is_service_task(r"\rs-launcher") && !is_service_task(r"\topbar"));
        let csv = "\"\\rs-search-C\",\"\",\"Ready\"\r\n\"\\rs-search-helper\",\"\",\"Ready\"\r\n\"\\rs-search-D\",\"\",\"Disabled\"\r\n\"\\rs-launcher\",\"\",\"Ready\"\r\n";
        assert_eq!(existing_service_tasks(csv), vec!["rs-search-C".to_string(), "rs-search-D".to_string()]);
        let list = "\"rs.exe\",\"111\",\"Services\",\"0\",\"10,000 K\"\r\n\"rs.exe\",\"222\",\"Console\",\"1\",\"10,000 K\"\r\nINFO: No tasks are running which match the specified criteria.\r\n";
        assert_eq!(other_rs_pids(list, 222), vec![111]);
        assert_eq!(other_rs_pids(list, 999), vec![111, 222]);
    }

    fn sample() -> Index {
        let mut idx = Index::new();
        idx.insert(5, 0, "Users"); // parent 0 is not in the index = volume root
        idx.insert(6, 5, "Docs");
        idx.insert(7, 6, "Report Final.TXT");
        idx.insert(8, 6, "report");
        idx.insert(10, 0, "WinSxS");
        idx.insert(11, 10, "hosts");
        idx.insert(12, 6, "hosts"); // longer path than the WinSxS one, but must still win
        idx
    }

    #[test]
    fn frn_sequence_bits_are_ignored_and_delete_rename_work() {
        let mut idx = sample();
        idx.insert((3 << 48) | 13, (9 << 48) | 6, "new.txt"); // real FRNs carry a sequence number up top
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\new.txt");
        idx.insert(13, 6, "renamed.txt");
        idx.remove((3 << 48) | 7);
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\renamed.txt");
        assert_eq!(query(&idx, 'C', &["report".into()]).1, 1); // "Report Final.TXT" is gone
        assert_eq!(idx.len(), 7);
    }

    fn snapshot(idx: &Index) -> Vec<u8> {
        let mut b = Vec::new();
        idx.write_to(&mut b, 42, 1000).unwrap();
        b
    }

    #[test]
    fn snapshot_roundtrips_including_garbage_and_deletes() {
        let mut idx = sample();
        idx.insert(13, 6, "old name");
        idx.insert(13, 6, "new name"); // leaves garbage in the arena
        idx.remove(7);
        let (back, jid, usn) = Index::read_from(&snapshot(&idx)).unwrap();
        assert_eq!((jid, usn, back.len(), back.garbage), (42, 1000, idx.len(), idx.garbage));
        assert_eq!(full_path(&back, 'C', 13), "C:\\Users\\Docs\\new name");
        assert_eq!(query(&back, 'C', &["report".into()]).1, 1); // record 7 stays deleted
    }

    #[test]
    fn corrupt_snapshots_are_rejected_not_trusted() {
        let good = snapshot(&sample());
        assert!(Index::read_from(&good).is_some());
        assert!(Index::read_from(&good[..good.len() - 1]).is_none(), "truncated");
        assert!(Index::read_from(&[good.clone(), vec![0]].concat()).is_none(), "trailing bytes");
        let mut bad_magic = good.clone();
        bad_magic[0] ^= 0xff;
        assert!(Index::read_from(&bad_magic).is_none(), "magic");
        let mut bad_utf8 = good.clone();
        *bad_utf8.last_mut().unwrap() = 0xff; // last byte of the arena: not valid UTF-8 (read back unchecked otherwise)
        assert!(Index::read_from(&bad_utf8).is_none(), "utf-8");
        let mut bad_count = good.clone();
        bad_count[8 + 4 * 8] ^= 1; // the `live` counter no longer matches the slots
        assert!(Index::read_from(&bad_count).is_none(), "live count");
        assert!(Index::read_from(&[]).is_none());
    }

    #[test]
    fn start_menu_shortcuts_come_first() {
        let mut idx = sample();
        idx.insert(30, 0, "ProgramData");
        idx.insert(31, 30, "Start Menu");
        idx.insert(32, 31, "Programs");
        idx.insert(33, 32, "My Editor.lnk");
        idx.insert(34, 6, "editor"); // exact name match, but not an app shortcut
        idx.insert(35, 6, "My Editor.lnk"); // .lnk outside the Start Menu (e.g. Recent): second tier, after the apps
        let (p, _) = query(&idx, 'C', &["editor".into()]);
        assert_eq!(p[0], "C:\\ProgramData\\Start Menu\\Programs\\My Editor.lnk");
        assert!(p[1].ends_with("My Editor.lnk") && !p[1].contains("Start Menu"), "other shortcuts come right after the apps");
        assert_eq!(p[2], "C:\\Users\\Docs\\editor");
    }

    #[test]
    fn contains_ci_handles_ascii_and_unicode() {
        assert!(contains_ci("Report Final.TXT", "final"));
        assert!(!contains_ci("abc", "abcd"));
        assert!(contains_ci("ÄPFEL.txt", "äpfel")); // non-ASCII falls back to to_lowercase
        assert!(contains_ci("anything", ""));
    }

    // cargo test --release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_query_over_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let t = std::time::Instant::now();
        let (_, total) = query(&idx, 'C', &["name_77".into()]);
        eprintln!("query over {} names: {:?}, {total} hits", idx.len(), t.elapsed());
    }

    #[test]
    #[ignore]
    fn bench_snapshot_of_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let (t, b) = (Instant::now(), snapshot(&idx));
        let w = t.elapsed();
        let t = Instant::now();
        assert!(Index::read_from(&b).is_some());
        eprintln!("snapshot {} MB: write {w:?}, load+validate {:?}", b.len() >> 20, t.elapsed());
    }

    #[test]
    fn compaction_keeps_live_names() {
        let mut idx = sample();
        let big = "x".repeat(1000);
        for _ in 0..9000 {
            idx.insert(20, 6, &big); // each rewrite orphans 1000 bytes -> triggers compact() past 8 MB
        }
        assert!(idx.arena.len() < 4 << 20, "arena was not compacted: {}", idx.arena.len());
        assert_eq!(idx.get(20).unwrap().1, big);
        assert_eq!(full_path(&idx, 'C', 12), "C:\\Users\\Docs\\hosts");
    }

    #[test]
    fn serve_cmdline_filter_never_kills_installers_or_queries() {
        assert!(is_serve_cmdline(r#""C:\Program Files\rs-search\rs.exe" -d C --serve --allow S-1-5-18"#));
        assert!(is_serve_cmdline("rs.exe --serve"));
        assert!(!is_serve_cmdline(r#""C:\kit\rs.exe" --install"#));
        assert!(!is_serve_cmdline("rs.exe --uninstall"));
        assert!(!is_serve_cmdline("rs.exe hosts"));
        assert!(!is_serve_cmdline("rs.exe --install --serve"));
        assert!(!is_serve_cmdline("rs.exe --observer"));
    }

    #[test]
    fn os_component_stores_rank_last_within_a_tie() {
        let (p, total) = query(&sample(), 'C', &["hosts".into()]);
        assert_eq!(total, 2);
        assert_eq!(p, vec!["C:\\Users\\Docs\\hosts", "C:\\WinSxS\\hosts"]);
    }

    #[test]
    fn exe_files_rank_first() {
        let mut idx = sample();
        idx.insert(20, 6, "tool.txt");
        idx.insert(21, 0, "tooling.exe"); // longer name and path than tool.txt, must still be first
        let (p, _) = query(&idx, 'C', &["tool".into()]);
        assert_eq!(p[0], "C:\\tooling.exe");
    }

    #[test]
    fn resolves_paths() {
        assert_eq!(full_path(&sample(), 'C', 7), "C:\\Users\\Docs\\Report Final.TXT");
    }

    #[test]
    fn ranks_exact_then_prefix_and_requires_all_terms() {
        let idx = sample();
        let (p, total) = query(&idx, 'C', &["report".into()]);
        assert_eq!(total, 2);
        assert_eq!(p[0], "C:\\Users\\Docs\\report");
        assert_eq!(p[1], "C:\\Users\\Docs\\Report Final.TXT");
        assert_eq!(query(&idx, 'C', &["report".into(), "txt".into()]).1, 1);
        assert_eq!(query(&idx, 'C', &["nope".into()]).1, 0);
    }
}
