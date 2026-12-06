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
            nih_plug::nih_error!("cannot start the worker thread: {e}");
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

fn bank_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new()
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
    let Some(paths) = rfd::FileDialog::new()
        .set_title("Import audio")
        .add_filter("Audio", &AUDIO_EXTENSIONS)
        .pick_files()
    else {
        return false;
    };
    shared.set_error(None);
    let mut errors = Vec::new();
    let mut added = 0;
    for path in paths {
        match digicore_bank::import_file(&path) {
            Ok(sample) => {
                let mut bank = shared.bank.write().unwrap_or_else(PoisonError::into_inner);
                match check_room(&bank, sample.pcm.len(), None) {
                    Ok(()) => {
                        bank.samples.push(sample);
                        added += 1;
                    }
                    Err(e) => errors.push(format!("{}: {e}", file_name(&path))),
                }
            }
            Err(e) => errors.push(format!("{}: {e}", file_name(&path))),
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
    let Some(path) = rfd::FileDialog::new()
        .set_title("Replace sample")
        .add_filter("Audio", &AUDIO_EXTENSIONS)
        .pick_file()
    else {
        return Ok(false);
    };
    shared.set_error(None);
    let sample: Sample =
        digicore_bank::import_file(&path).map_err(|e| format!("{}: {e}", file_name(&path)))?;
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
    shared.set_error(None);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", file_name(&path)))?;
    let mut bank = Bank::from_dcbank(&bytes).map_err(|e| format!("{}: {e}", file_name(&path)))?;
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

fn write_out(path: &PathBuf, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", file_name(path)))
}

fn save(shared: &Shared) -> Result<bool, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Save bank")
        .add_filter("digicore bank", &["dcbank"])
        .set_file_name(suggested_name(shared, "dcbank"))
        .save_file()
    else {
        return Ok(false);
    };
    shared.set_error(None);
    let bytes = shared
        .bank
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .to_dcbank()
        .map_err(|e| e.to_string())?;
    write_out(&path, &bytes)?;
    Ok(false)
}

fn export(shared: &Shared) -> Result<bool, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Export hardware bank")
        .add_filter("Hardware bank", &["bin"])
        .set_file_name(suggested_name(shared, "bin"))
        .save_file()
    else {
        return Ok(false);
    };
    shared.set_error(None);
    let blob = shared
        .bank
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .to_blob()
        .map_err(|e| e.to_string())?;
    write_out(&path, &blob)?;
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
