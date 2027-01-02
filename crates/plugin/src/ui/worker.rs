//! The editor's worker thread: file dialogs, audio import, bank files, and handing new banks to
//! the audio thread. Jobs run one at a time in the order they were sent, so a later bank edit
//! always wins.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use digicore_bank::{Bank, CAPACITY_BYTES, MAX_SAMPLES, Sample};
#[cfg(not(target_os = "macos"))]
use rfd::FileDialog;
#[cfg(target_os = "macos")]
use zerosize_dialog::FileDialog;

use crate::params::DigicoreParams;
use crate::shared::{Command, Shared};

/// Audio formats the importer reads.
pub const AUDIO_EXTENSIONS: [&str; 7] = ["wav", "wave", "aif", "aiff", "flac", "mp3", "ogg"];

/// zstd level for the bank saved with the project.
const ZSTD_LEVEL: i32 = 9;

/// Work for the worker thread.
#[derive(Debug)]
pub enum Job {
    /// Ask for audio files and append them to the bank.
    Import,
    /// Ask for one audio file and put it in place of sample `index`.
    Replace(usize),
    /// Ask for a `.dcbank` (or hardware `.bin`) and load it.
    Open,
    /// Ask where to save the bank as `.dcbank`.
    Save,
    /// Ask where to write the hardware bank blob.
    Export,
    /// Replace the bank with the factory bank.
    Factory,
    /// Send the current bank to the audio thread and save it with the project.
    Push,
    /// Fill an empty bank page from the project (or the factory bank) without touching the audio.
    Restore,
}

/// Handle to the worker thread. The thread ends when this is dropped.
pub struct Worker {
    tx: Sender<Job>,
}

impl Worker {
    #[must_use]
    pub fn spawn(params: Arc<DigicoreParams>, shared: Arc<Shared>) -> Self {
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("digicore-worker".into())
            .spawn(move || run(&params, &shared, &rx));
        if let Err(e) = spawned {
            nice_plug::nice_error!("cannot start the worker thread: {e}");
        }
        Self { tx }
    }

    pub fn send(&self, job: Job) {
        // The thread only goes away with the editor state, so a failed send has nowhere to go.
        let _ = self.tx.send(job);
    }
}

fn run(params: &DigicoreParams, shared: &Shared, rx: &Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        let mut job = job;
        // Several pushes in a row collapse into one: each reads the bank as it is now.
        if matches!(job, Job::Push) {
            while let Ok(next) = rx.try_recv() {
                if matches!(next, Job::Push) {
                    continue;
                }
                push(params, shared);
                job = next;
                break;
            }
        }
        shared.busy.store(true, Ordering::Release);
        let result = match job {
            Job::Import => Ok(import(shared)),
            Job::Replace(i) => replace(shared, i),
            Job::Open => open(shared),
            Job::Save => save(shared),
            Job::Export => export(shared),
            Job::Factory => {
                set_bank(shared, digicore_bank::factory_bank(0));
                Ok(true)
            }
            Job::Push => Ok(true),
            Job::Restore => {
                restore(params, shared);
                Ok(false)
            }
        };
        match result {
            Ok(true) => push(params, shared),
            Ok(false) => {}
            Err(e) => shared.set_error(Some(e)),
        }
        shared.busy.store(false, Ordering::Release);
    }
}

fn bank_dialog() -> FileDialog {
    FileDialog::new()
        .add_filter("digicore bank", &["dcbank"])
        .add_filter("Hardware bank", &["bin"])
}

fn set_bank(shared: &Shared, bank: Bank) {
    *shared.bank.write().unwrap_or_else(PoisonError::into_inner) = bank;
    shared.bump_bank();
}

/// Room left for one more sample of `len` bytes, replacing `replacing` bytes.
fn check_room(bank: &Bank, len: usize, replacing: Option<usize>) -> Result<(), String> {
    if replacing.is_none() && bank.samples.len() >= MAX_SAMPLES {
        return Err(format!("The bank is full ({MAX_SAMPLES} samples)."));
    }
    let used = bank.audio_bytes() - replacing.unwrap_or(0);
    if used + len > CAPACITY_BYTES {
        return Err(format!(
            "Not enough room: the sample needs {}, {} left.",
            human_bytes(len),
            human_bytes(CAPACITY_BYTES.saturating_sub(used))
        ));
    }
    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn import(shared: &Shared) -> bool {
    let Some(paths) = FileDialog::new()
        .set_title("Import audio")
        .add_filter("Audio", &AUDIO_EXTENSIONS)
        .pick_files()
    else {
        return false;
    };
    import_paths(shared, &paths)
}

/// Appends each audio file to the bank, as far as there is room; failures are reported together.
fn import_paths(shared: &Shared, paths: &[PathBuf]) -> bool {
    shared.set_error(None);
    let mut errors = Vec::new();
    let mut added = 0;
    for path in paths {
        match digicore_bank::import_file(path) {
            Ok(sample) => {
                let mut bank = shared.bank.write().unwrap_or_else(PoisonError::into_inner);
                match check_room(&bank, sample.pcm.len(), None) {
                    Ok(()) => {
                        bank.samples.push(sample);
                        added += 1;
                    }
                    Err(e) => errors.push(format!("{}: {e}", file_name(path))),
                }
            }
            Err(e) => errors.push(format!("{}: {e}", file_name(path))),
        }
    }
    if added > 0 {
        shared.bump_bank();
    }
    if !errors.is_empty() {
        shared.set_error(Some(errors.join("\n")));
    }
    added > 0
}

fn replace(shared: &Shared, index: usize) -> Result<bool, String> {
    let Some(path) = FileDialog::new()
        .set_title("Replace sample")
        .add_filter("Audio", &AUDIO_EXTENSIONS)
        .pick_file()
    else {
        return Ok(false);
    };
    replace_path(shared, index, &path)
}

/// Puts the audio file in place of sample `index`.
fn replace_path(shared: &Shared, index: usize, path: &Path) -> Result<bool, String> {
    shared.set_error(None);
    let sample: Sample =
        digicore_bank::import_file(path).map_err(|e| format!("{}: {e}", file_name(path)))?;
    let mut bank = shared.bank.write().unwrap_or_else(PoisonError::into_inner);
    let Some(old) = bank.samples.get(index).map(|s| s.pcm.len()) else {
        return Ok(false);
    };
    check_room(&bank, sample.pcm.len(), Some(old))?;
    bank.samples[index] = sample;
    drop(bank);
    shared.bump_bank();
    Ok(true)
}

fn open(shared: &Shared) -> Result<bool, String> {
    let Some(path) = bank_dialog().set_title("Open bank").pick_file() else {
        return Ok(false);
    };
    open_path(shared, &path)
}

/// Loads a `.dcbank` or a hardware `.bin` bank file.
fn open_path(shared: &Shared, path: &Path) -> Result<bool, String> {
    shared.set_error(None);
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", file_name(path)))?;
    let mut bank = Bank::from_dcbank(&bytes).map_err(|e| format!("{}: {e}", file_name(path)))?;
    if bank.name.is_empty() {
        bank.name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_uppercase())
            .unwrap_or_default();
    }
    set_bank(shared, bank);
    Ok(true)
}

fn suggested_name(shared: &Shared, ext: &str) -> String {
    let bank = shared.bank.read().unwrap_or_else(PoisonError::into_inner);
    let base: String = bank
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let base = if base.trim_matches('-').is_empty() {
        "bank".to_string()
    } else {
        base
    };
    format!("{base}.{ext}")
}

fn write_out(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", file_name(path)))
}

fn save(shared: &Shared) -> Result<bool, String> {
    let Some(path) = FileDialog::new()
        .set_title("Save bank")
        .add_filter("digicore bank", &["dcbank"])
        .set_file_name(suggested_name(shared, "dcbank"))
        .save_file()
    else {
        return Ok(false);
    };
    save_to(shared, &path)
}

/// Writes the bank as a `.dcbank` file.
fn save_to(shared: &Shared, path: &Path) -> Result<bool, String> {
    shared.set_error(None);
    let bytes = shared
        .bank
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .to_dcbank()
        .map_err(|e| e.to_string())?;
    write_out(path, &bytes)?;
    Ok(false)
}

fn export(shared: &Shared) -> Result<bool, String> {
    let Some(path) = FileDialog::new()
        .set_title("Export hardware bank")
        .add_filter("Hardware bank", &["bin"])
        .set_file_name(suggested_name(shared, "bin"))
        .save_file()
    else {
        return Ok(false);
    };
    export_to(shared, &path)
}

/// Writes the hardware bank blob.
fn export_to(shared: &Shared, path: &Path) -> Result<bool, String> {
    shared.set_error(None);
    let blob = shared
        .bank
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .to_blob()
        .map_err(|e| e.to_string())?;
    write_out(path, &blob)?;
    Ok(false)
}

fn restore(params: &DigicoreParams, shared: &Shared) {
    if !shared
        .bank
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .samples
        .is_empty()
    {
        return;
    }
    let saved = params
        .state
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .bank_zstd_b64
        .clone();
    let bank = if saved.is_empty() {
        digicore_bank::factory_bank(0)
    } else {
        match decode_bank(&saved) {
            Ok(bank) => bank,
            Err(e) => {
                shared.set_error(Some(format!("The saved bank could not be read: {e}")));
                return;
            }
        }
    };
    let mut current = shared.bank.write().unwrap_or_else(PoisonError::into_inner);
    if current.samples.is_empty() {
        *current = bank;
        drop(current);
        shared.bump_bank();
    }
}

/// Sends the current bank to the audio thread and saves it with the project.
fn push(params: &DigicoreParams, shared: &Shared) {
    let blob = match shared
        .bank
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .to_blob()
    {
        Ok(b) => b,
        Err(e) => {
            shared.set_error(Some(e.to_string()));
            return;
        }
    };
    let encoded = match encode_blob(&blob) {
        Ok(s) => s,
        Err(e) => {
            shared.set_error(Some(e));
            return;
        }
    };
    let mut cmd = Command::SetBank(blob.into_boxed_slice());
    // The ring is short; give the audio thread a moment if it is momentarily full. If it is not
    // running at all the bank still reaches it through the saved state.
    for _ in 0..50 {
        match shared.send(cmd) {
            Ok(()) => break,
            Err(back) => {
                cmd = back;
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    params
        .state
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .bank_zstd_b64 = encoded;
}

/// Compresses a hardware bank blob for the project state: zstd, then base64.
///
/// # Errors
/// The compressor failed.
pub fn encode_blob(blob: &[u8]) -> Result<String, String> {
    let z = zstd::encode_all(blob, ZSTD_LEVEL).map_err(|e| e.to_string())?;
    Ok(B64.encode(z))
}

/// Saves `bank` in [`crate::params::PersistedState::bank_zstd_b64`] so the project keeps it.
///
/// # Errors
/// The bank does not fit the hardware format.
pub fn persist_bank(params: &DigicoreParams, bank: &Bank) -> Result<(), String> {
    let blob = bank.to_blob().map_err(|e| e.to_string())?;
    let encoded = encode_blob(&blob)?;
    params
        .state
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .bank_zstd_b64 = encoded;
    Ok(())
}

/// Reads a hardware bank blob back from [`encode_blob`]'s text.
///
/// # Errors
/// Not base64, not zstd, or not a bank.
pub fn decode_blob(text: &str) -> Result<Vec<u8>, String> {
    let z = B64.decode(text.trim()).map_err(|e| e.to_string())?;
    zstd::decode_all(z.as_slice()).map_err(|e| e.to_string())
}

/// Reads a bank saved by [`persist_bank`].
///
/// # Errors
/// As [`decode_blob`], or a malformed blob.
pub fn decode_bank(text: &str) -> Result<Bank, String> {
    let blob = decode_blob(text)?;
    Bank::from_blob(&blob).map_err(|e| e.to_string())
}

/// `12.3 MB` style sizes (MiB, shown as MB like the hardware tools).
#[must_use]
pub fn human_bytes(n: usize) -> String {
    let mb = n as f64 / (1024.0 * 1024.0);
    if mb >= 1.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{:.0} KB", n as f64 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the system temp folder, removed when dropped.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "digicore-worker-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Writes a 16-bit mono WAV of `seconds` of a decaying tone.
    fn write_wav(path: &Path, seconds: f32, rate: u32) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let frames = (seconds * rate as f32) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + frames * 2).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(frames * 2).to_le_bytes());
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            let v = (t * 220.0 * std::f32::consts::TAU).sin() * (-(t % 0.25) * 12.0).exp();
            #[allow(clippy::cast_possible_truncation)]
            bytes.extend_from_slice(&((v * 20_000.0) as i16).to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn shared() -> (Shared, crate::shared::AudioEnds) {
        Shared::new()
    }

    fn error(shared: &Shared) -> Option<String> {
        shared.last_error.lock().unwrap().clone()
    }

    #[test]
    fn importing_audio_appends_samples_named_after_the_files() {
        let dir = TempDir::new("import");
        let a = dir.path("Amen bpm136.wav");
        let b = dir.path("hit.wav");
        write_wav(&a, 2.0, 44_100);
        write_wav(&b, 0.5, 48_000);
        let (shared, _ends) = shared();
        let serial = shared.bank_serial.load(Ordering::Relaxed);
        assert!(import_paths(&shared, &[a, b]));
        let bank = shared.bank.read().unwrap();
        assert_eq!(bank.samples.len(), 2);
        assert!(bank.samples[0].name.to_lowercase().contains("amen"));
        assert_eq!(bank.samples[0].source_bpm, 136, "BPM taken from the name");
        assert!(bank.samples.iter().all(|s| !s.pcm.is_empty() && s.peak > 0));
        assert_ne!(shared.bank_serial.load(Ordering::Relaxed), serial);
        assert_eq!(error(&shared), None);
    }

    #[test]
    fn a_bad_file_is_reported_and_the_good_ones_still_import() {
        let dir = TempDir::new("bad");
        let good = dir.path("good.wav");
        let bad = dir.path("bad.wav");
        write_wav(&good, 0.5, 44_100);
        std::fs::write(&bad, b"RIFF not really a wav").unwrap();
        let missing = dir.path("missing.wav");
        let (shared, _ends) = shared();
        assert!(import_paths(&shared, &[bad, good, missing]));
        assert_eq!(shared.bank.read().unwrap().samples.len(), 1);
        let msg = error(&shared).expect("errors reported");
        assert!(
            msg.contains("bad.wav") && msg.contains("missing.wav"),
            "{msg}"
        );
        assert!(!msg.contains("good.wav"));
    }

    #[test]
    fn nothing_imported_reports_and_changes_nothing() {
        let dir = TempDir::new("none");
        let bad = dir.path("bad.flac");
        std::fs::write(&bad, b"nope").unwrap();
        let (shared, _ends) = shared();
        let serial = shared.bank_serial.load(Ordering::Relaxed);
        assert!(!import_paths(&shared, &[bad]));
        assert_eq!(shared.bank_serial.load(Ordering::Relaxed), serial);
        assert!(error(&shared).is_some());
    }

    #[test]
    fn a_full_bank_refuses_more_samples() {
        let dir = TempDir::new("full");
        let wav = dir.path("x.wav");
        write_wav(&wav, 0.2, 44_100);
        let (shared, _ends) = shared();
        shared.bank.write().unwrap().samples = vec![
            Sample {
                name: "s".into(),
                source_bpm: 120,
                beats: 1,
                peak: 1,
                pcm: vec![128],
            };
            MAX_SAMPLES
        ];
        assert!(!import_paths(&shared, &[wav]));
        assert!(error(&shared).unwrap().contains("full"));
    }

    #[test]
    fn replace_swaps_one_sample_and_ignores_a_missing_index() {
        let dir = TempDir::new("replace");
        let wav = dir.path("New One.wav");
        write_wav(&wav, 0.5, 44_100);
        let (shared, _ends) = shared();
        *shared.bank.write().unwrap() = digicore_bank::factory_bank(0);
        let before = shared.bank.read().unwrap().samples.clone();
        assert_eq!(replace_path(&shared, 1, &wav), Ok(true));
        let after = shared.bank.read().unwrap().samples.clone();
        assert_eq!(after.len(), before.len());
        assert_ne!(after[1], before[1]);
        assert!(after[1].name.to_lowercase().contains("new one"));
        assert_eq!(after[0], before[0]);
        assert_eq!(replace_path(&shared, 999, &wav), Ok(false));
        assert!(replace_path(&shared, 0, &dir.path("missing.wav")).is_err());
    }

    #[test]
    fn a_saved_bank_opens_again() {
        let dir = TempDir::new("save");
        let path = dir.path("my-bank.dcbank");
        let (shared, _ends) = shared();
        let mut bank = digicore_bank::factory_bank(3);
        bank.name = "MY-BANK".into();
        *shared.bank.write().unwrap() = bank.clone();
        assert_eq!(
            save_to(&shared, &path),
            Ok(false),
            "saving does not touch the audio"
        );
        assert_eq!(suggested_name(&shared, "dcbank"), "my-bank.dcbank");

        let (other, _ends2) = Shared::new();
        assert_eq!(open_path(&other, &path), Ok(true));
        let opened = other.bank.read().unwrap().clone();
        assert_eq!(opened.samples, bank.samples);
        assert_eq!(opened.name, "MY-BANK");
    }

    #[test]
    fn an_exported_hardware_bank_opens_and_matches_the_blob() {
        let dir = TempDir::new("export");
        let path = dir.path("Drums.bin");
        let (shared, _ends) = shared();
        let mut bank = digicore_bank::factory_bank(0);
        bank.name.clear();
        *shared.bank.write().unwrap() = bank.clone();
        assert_eq!(export_to(&shared, &path), Ok(false));
        assert_eq!(std::fs::read(&path).unwrap(), bank.to_blob().unwrap());

        let (other, _ends2) = Shared::new();
        assert_eq!(open_path(&other, &path), Ok(true));
        let opened = other.bank.read().unwrap().clone();
        assert_eq!(opened.samples, bank.samples);
        assert_eq!(
            opened.name, "DRUMS",
            "an unnamed bank takes the file's name"
        );
    }

    #[test]
    fn a_broken_bank_file_is_refused() {
        let dir = TempDir::new("broken");
        let path = dir.path("junk.dcbank");
        std::fs::write(&path, b"junk").unwrap();
        let (shared, _ends) = shared();
        *shared.bank.write().unwrap() = digicore_bank::factory_bank(0);
        let err = open_path(&shared, &path).unwrap_err();
        assert!(err.contains("junk.dcbank"), "{err}");
        assert_eq!(
            shared.bank.read().unwrap().samples,
            digicore_bank::factory_bank(0).samples,
            "the bank is unchanged"
        );
        assert!(open_path(&shared, &dir.path("missing.dcbank")).is_err());
        assert!(save_to(&shared, &dir.path("no-dir/x.dcbank")).is_err());
    }

    #[test]
    fn unnamed_banks_get_a_plain_file_name() {
        let (shared, _ends) = shared();
        assert_eq!(suggested_name(&shared, "bin"), "bank.bin");
        shared.bank.write().unwrap().name = "Breaks / Vol 2!".into();
        assert_eq!(suggested_name(&shared, "bin"), "breaks---vol-2-.bin");
    }

    /// Waits until the worker has finished everything sent so far.
    fn settle(shared: &Shared, serial_before: u32) {
        for _ in 0..500 {
            std::thread::sleep(Duration::from_millis(10));
            if !shared.busy.load(Ordering::Acquire)
                && shared.bank_serial.load(Ordering::Relaxed) != serial_before
            {
                std::thread::sleep(Duration::from_millis(50));
                return;
            }
        }
        panic!("worker did not finish");
    }

    #[test]
    fn the_worker_thread_sends_and_saves_the_factory_bank() {
        let params = Arc::new(DigicoreParams::default());
        let (shared, mut ends) = Shared::new();
        let shared = Arc::new(shared);
        let worker = Worker::spawn(params.clone(), shared.clone());
        let serial = shared.bank_serial.load(Ordering::Relaxed);
        worker.send(Job::Factory);
        settle(&shared, serial);

        let sent = ends
            .commands
            .pop()
            .expect("the bank was sent to the audio thread");
        let Command::SetBank(blob) = sent else {
            panic!("expected a bank");
        };
        let factory = digicore_bank::factory_bank(0);
        assert_eq!(&*blob, factory.to_blob().unwrap().as_slice());
        let saved = params.state.read().unwrap().bank_zstd_b64.clone();
        assert_eq!(decode_bank(&saved).unwrap().samples, factory.samples);
    }

    #[test]
    fn pushes_send_the_bank_and_save_it() {
        let params = Arc::new(DigicoreParams::default());
        let (shared, mut ends) = Shared::new();
        let shared = Arc::new(shared);
        *shared.bank.write().unwrap() = digicore_bank::factory_bank(0);
        let worker = Worker::spawn(params.clone(), shared.clone());
        for _ in 0..5 {
            worker.send(Job::Push);
        }
        // Restore leaves a non-empty bank alone but marks the end of the queue.
        worker.send(Job::Restore);
        std::thread::sleep(Duration::from_millis(500));
        let mut sends = 0;
        while ends.commands.pop().is_ok() {
            sends += 1;
        }
        // How many collapse depends on how fast the thread picks them up; at most one per push.
        assert!((1..=5).contains(&sends), "{sends} sends");
        let saved = params.state.read().unwrap().bank_zstd_b64.clone();
        assert_eq!(
            decode_bank(&saved).unwrap().samples,
            shared.bank.read().unwrap().samples
        );
    }

    #[test]
    fn restore_fills_an_empty_bank_from_the_project() {
        let params = Arc::new(DigicoreParams::default());
        let mut saved = digicore_bank::factory_bank(0);
        saved.samples.truncate(2);
        persist_bank(&params, &saved).unwrap();
        let (shared, mut ends) = Shared::new();
        let shared = Arc::new(shared);
        let worker = Worker::spawn(params, shared.clone());
        let serial = shared.bank_serial.load(Ordering::Relaxed);
        worker.send(Job::Restore);
        settle(&shared, serial);
        assert_eq!(shared.bank.read().unwrap().samples, saved.samples);
        assert!(
            ends.commands.pop().is_err(),
            "restoring does not touch the audio"
        );
    }

    #[test]
    fn restore_reports_an_unreadable_project_bank() {
        let params = Arc::new(DigicoreParams::default());
        params.state.write().unwrap().bank_zstd_b64 = "garbage".into();
        let (shared, _ends) = Shared::new();
        restore(&params, &shared);
        assert_eq!(shared.bank.read().unwrap().samples.len(), 0);
        assert!(error(&shared).unwrap().contains("saved bank"));
    }

    #[test]
    fn decoding_rejects_text_that_is_not_a_bank() {
        assert!(decode_blob("%%%").is_err(), "not base64");
        assert!(decode_blob(&B64.encode(b"not zstd")).is_err());
        let not_a_bank = encode_blob(b"zstd but not a bank").unwrap();
        assert!(decode_bank(&not_a_bank).is_err());
    }

    #[test]
    fn blob_round_trips_through_the_project_encoding() {
        let blob: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let text = encode_blob(&blob).unwrap();
        assert!(text.len() < blob.len());
        assert_eq!(decode_blob(&text).unwrap(), blob);
    }

    #[test]
    fn room_check_counts_capacity_and_slots() {
        let mut bank = Bank::default();
        assert!(check_room(&bank, 1000, None).is_ok());
        assert!(check_room(&bank, CAPACITY_BYTES + 1, None).is_err());
        bank.samples = vec![
            Sample {
                name: String::new(),
                source_bpm: 120,
                beats: 4,
                peak: 0,
                pcm: vec![128],
            };
            MAX_SAMPLES
        ];
        assert!(check_room(&bank, 1, None).is_err());
        assert!(check_room(&bank, 1, Some(1)).is_ok());
    }

    #[test]
    fn sizes_read_as_megabytes() {
        assert_eq!(human_bytes(CAPACITY_BYTES), "15.5 MB");
        assert_eq!(human_bytes(2048), "2 KB");
    }
}
