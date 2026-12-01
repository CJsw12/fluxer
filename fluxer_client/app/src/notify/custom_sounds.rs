//! Local custom notification sound storage (`<app_data>/custom_sounds/<sound_type>.<ext>`).
//!
//! Mirrors official `CustomSoundDB.ts` validation rules (allowed extensions and
//! 2 MB size cap) and adds a `rodio::Decoder` check so undecodable files are
//! rejected up front with a user-visible error toast.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Maximum custom notification sound file size (2 MB, matching `MAX_CUSTOM_SOUND_BYTES`).
pub const MAX_CUSTOM_SOUND_BYTES: usize = 2 * 1024 * 1024;

/// Supported audio file extensions (matching `SUPPORTED_AUDIO_FORMATS` in `CustomSoundDB.ts`).
pub const SUPPORTED_AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "ogg", "m4a", "aac", "flac", "opus", "webm"];

const SUBDIR_NAME: &str = "custom_sounds";

static BASE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Sets the app data root directory used by the playback thread to resolve custom sounds.
pub fn set_base_dir(dir: PathBuf) {
    *BASE_DIR.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir);
}

/// Returns the configured app data root directory, if any.
pub fn base_dir() -> Option<PathBuf> {
    BASE_DIR.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// Returns `<base_dir>/custom_sounds`.
pub fn sounds_dir(base: &Path) -> PathBuf {
    base.join(SUBDIR_NAME)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomSoundError {
    TooLarge,
    UnsupportedType,
    EmptyFile,
    DecodeFailed(String),
    Io(String),
}

impl std::fmt::Display for CustomSoundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => write!(f, "File is too large. Maximum size is 2 MB."),
            Self::UnsupportedType => write!(f, "Choose a supported audio file and try again."),
            Self::EmptyFile => write!(f, "Audio file is empty."),
            Self::DecodeFailed(_) => write!(f, "This audio format cannot be decoded for playback."),
            Self::Io(err) => write!(f, "Failed to save custom sound: {err}"),
        }
    }
}

impl std::error::Error for CustomSoundError {}

/// Returns the normalized lowercase extension if supported.
pub fn supported_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    SUPPORTED_AUDIO_EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

/// Sanitizes `sound_id` so it can never escape `custom_sounds/`.
fn is_safe_sound_id(sound_id: &str) -> bool {
    !sound_id.is_empty()
        && sound_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Validates that `bytes` can be decoded either as PCM WAV (`parse_pcm_wav`) or by `rodio::Decoder`.
pub fn validate_decodable(bytes: &[u8]) -> Result<(), String> {
    if let Ok((ch, sr, samples)) = crate::tts::parse_pcm_wav(bytes)
        && ch > 0
        && sr > 0
        && !samples.is_empty()
    {
        return Ok(());
    }
    rodio::Decoder::try_from(Cursor::new(bytes.to_vec()))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Validates, decodes, and copies `source_path` into
/// `<base>/custom_sounds/<sound_id>.<ext>`, replacing any prior custom file for `sound_id`.
pub fn save_custom_sound(base: &Path, sound_id: &str, source_path: &Path) -> Result<PathBuf, CustomSoundError> {
    if !is_safe_sound_id(sound_id) {
        return Err(CustomSoundError::Io("invalid sound id".to_owned()));
    }
    let ext = supported_extension(source_path).ok_or(CustomSoundError::UnsupportedType)?;
    let meta = std::fs::metadata(source_path).map_err(|e| CustomSoundError::Io(e.to_string()))?;
    if meta.len() as usize > MAX_CUSTOM_SOUND_BYTES {
        return Err(CustomSoundError::TooLarge);
    }
    let bytes = std::fs::read(source_path).map_err(|e| CustomSoundError::Io(e.to_string()))?;
    if bytes.is_empty() {
        return Err(CustomSoundError::EmptyFile);
    }
    if bytes.len() > MAX_CUSTOM_SOUND_BYTES {
        return Err(CustomSoundError::TooLarge);
    }
    validate_decodable(&bytes).map_err(CustomSoundError::DecodeFailed)?;

    let dir = sounds_dir(base);
    std::fs::create_dir_all(&dir).map_err(|e| CustomSoundError::Io(e.to_string()))?;
    let _ = remove_custom_sound(base, sound_id);
    let dest = dir.join(format!("{sound_id}.{ext}"));
    std::fs::write(&dest, &bytes).map_err(|e| CustomSoundError::Io(e.to_string()))?;
    Ok(dest)
}

/// Removes any custom sound file for `sound_id`. Returns `true` if at least one file was deleted.
pub fn remove_custom_sound(base: &Path, sound_id: &str) -> Result<bool, CustomSoundError> {
    if !is_safe_sound_id(sound_id) {
        return Ok(false);
    }
    let dir = sounds_dir(base);
    let mut removed = false;
    for ext in SUPPORTED_AUDIO_EXTENSIONS {
        let candidate = dir.join(format!("{sound_id}.{ext}"));
        if candidate.exists() {
            std::fs::remove_file(&candidate).map_err(|e| CustomSoundError::Io(e.to_string()))?;
            removed = true;
        }
    }
    Ok(removed)
}

/// Finds the custom sound file path for `sound_id`, if one exists.
pub fn find_custom_sound(base: &Path, sound_id: &str) -> Option<PathBuf> {
    if !is_safe_sound_id(sound_id) {
        return None;
    }
    let dir = sounds_dir(base);
    for ext in SUPPORTED_AUDIO_EXTENSIONS {
        let candidate = dir.join(format!("{sound_id}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Lists all `sound_id`s that currently have a custom sound file in `<base>/custom_sounds`.
pub fn list_custom_sounds(base: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let dir = sounds_dir(base);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || supported_extension(&path).is_none() {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && is_safe_sound_id(stem)
        {
            out.insert(stem.to_owned());
        }
    }
    out
}

/// Loads custom sound bytes from the globally configured `BASE_DIR`, if a file exists for `sound_id`.
pub fn load_custom_sound_bytes(sound_id: &str) -> Option<(PathBuf, Vec<u8>)> {
    let base = base_dir()?;
    let path = find_custom_sound(&base, sound_id)?;
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_CUSTOM_SOUND_BYTES {
        return None;
    }
    Some((path, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_wav_bytes() -> Vec<u8> {
        let samples = vec![0.0f32; 800];
        crate::client_view::voice_message::encode_mono_pcm16_wav(&samples, 16_000)
    }

    #[test]
    fn save_list_find_and_remove_custom_sound() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let wav_path = tmp.path().join("ding.wav");
        std::fs::write(&wav_path, minimal_wav_bytes()).expect("write wav");

        let saved = save_custom_sound(tmp.path(), "message", &wav_path).expect("save");
        assert!(saved.is_file());
        assert!(find_custom_sound(tmp.path(), "message").is_some());
        assert!(list_custom_sounds(tmp.path()).contains("message"));

        let removed = remove_custom_sound(tmp.path(), "message").expect("remove");
        assert!(removed);
        assert!(find_custom_sound(tmp.path(), "message").is_none());
        assert!(list_custom_sounds(tmp.path()).is_empty());
    }

    #[test]
    fn rejects_unsupported_extension_and_undecodable_and_oversized() {
        let tmp = tempfile::tempdir().expect("tempdir");

        let txt = tmp.path().join("bad.txt");
        std::fs::write(&txt, b"hello").expect("write");
        assert_eq!(save_custom_sound(tmp.path(), "message", &txt), Err(CustomSoundError::UnsupportedType));

        let corrupt = tmp.path().join("corrupt.wav");
        std::fs::write(&corrupt, b"not a real wav file at all").expect("write");
        assert!(matches!(
            save_custom_sound(tmp.path(), "message", &corrupt),
            Err(CustomSoundError::DecodeFailed(_))
        ));

        let big = tmp.path().join("big.wav");
        std::fs::write(&big, vec![0u8; MAX_CUSTOM_SOUND_BYTES + 1]).expect("write");
        assert_eq!(save_custom_sound(tmp.path(), "message", &big), Err(CustomSoundError::TooLarge));
    }
}
