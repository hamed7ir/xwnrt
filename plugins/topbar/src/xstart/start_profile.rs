use std::{cell::RefCell, io::Write, path::PathBuf, time::{Duration, Instant}};

#[derive(Clone, Copy)]
#[repr(usize)]
pub(super) enum Phase {
    Fly, Prepare, Present, GpuPresent, Paint, Data, DataRebuild, Win10, Win81, Layout81, Background81, Rebuild81, Icon,
}

const LABELS: [&str; 13] = [
    "fly", "prepare", "present", "gpu-present", "paint", "data", "data-rebuild", "win10", "win81",
    "apps-layout-81", "background-81", "background-rebuild-81", "foreground-icon-load",
];

#[derive(Clone, Copy, Default)]
struct Sample {
    count: u32,
    total_us: u64,
    max_us: u64,
}

struct Profile {
    model: &'static str,
    log: PathBuf,
    since: Instant,
    samples: [Sample; LABELS.len()],
}

thread_local! {
    static PROFILE: RefCell<Option<Profile>> = const { RefCell::new(None) };
}

pub(super) fn begin(model: &'static str) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("WinRust")) else { return };
    if dir.join("start-profile.txt").is_file() {
        PROFILE.set(Some(Profile {
            model, log: dir.join("start-profile.log"), since: Instant::now(), samples: [Sample::default(); LABELS.len()],
        }));
    }
}

pub(super) struct Span(Phase, Instant);

pub(super) fn span(phase: Phase) -> Option<Span> {
    PROFILE.with_borrow(|profile| profile.as_ref().map(|_| Span(phase, Instant::now())))
}

impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed().as_micros() as u64;
        PROFILE.with_borrow_mut(|profile| {
            if let Some(profile) = profile {
                let sample = &mut profile.samples[self.0 as usize];
                sample.count += 1;
                sample.total_us += elapsed;
                sample.max_us = sample.max_us.max(elapsed);
            }
        });
    }
}

pub(super) fn flush(ending: bool) {
    let batch = PROFILE.with_borrow_mut(|profile| {
        let profile = profile.as_mut()?;
        if !ending && profile.since.elapsed() < Duration::from_secs(3) { return None; }
        if profile.samples.iter().all(|sample| sample.count == 0) { return None; }
        let batch = (profile.model, profile.log.clone(), profile.since.elapsed().as_millis(), std::mem::take(&mut profile.samples));
        profile.since = Instant::now();
        Some(batch)
    });
    if ending { PROFILE.set(None); }
    let Some((model, log, elapsed, samples)) = batch else { return };
    let mut output = format!("{model} window_ms={elapsed}\n");
    for (label, sample) in LABELS.into_iter().zip(samples).filter(|(_, sample)| sample.count > 0) {
        use std::fmt::Write as _;
        let _ = writeln!(output, "  {label} n={} avg_us={} max_us={}", sample.count, sample.total_us / u64::from(sample.count), sample.max_us);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = file.write_all(output.as_bytes());
    }
}
