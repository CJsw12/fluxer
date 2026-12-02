//! Windows update transaction. The helper is a copy of the installed app.

mod process;

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{ERROR_SHARING_VIOLATION, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileAttributeTagInfo,
    GetFileInformationByHandleEx, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::HSTRING;

use crate::update_manifest::SignedManifest;
use crate::updater::{CURRENT_VERSION, is_newer_version};

pub const APPLY_FLAG: &str = "--apply-update";
pub const START_FLAG: &str = "--update-start";
const EXE: &str = "fluxer_client.exe";
const HELPER: &str = "fluxer_update_helper.exe";
const STATE: &str = ".fluxer-update";
const TRANSACTION: &str = "transaction";
const JOURNAL: &str = "journal.json";
const COMMITTED: &str = "committed";
const FILES: &[&str] = &[EXE, "fluxer_voice_worker.exe", "README.txt"];
const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_REQUEST_BYTES: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct Request {
    parent: usize,
    isolated: bool,
    update: Option<Update>,
}

#[derive(Serialize, Deserialize)]
struct Update {
    zip: PathBuf,
    manifest: SignedManifest,
}

pub struct InstallLock {
    root: PathBuf,
    _ancestors: Vec<File>,
    _lock: File,
}

fn check_tag(info: FILE_ATTRIBUTE_TAG_INFO, directory: bool) -> Result<()> {
    // The Windows IsReparseTagNameSurrogate macro tests bit 29.
    const NAME_SURROGATE: u32 = 1 << 29;
    ensure!(
        info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
            || info.ReparseTag & NAME_SURROGATE == 0,
        "Update path is a name-surrogate reparse point"
    );
    ensure!(
        (info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0) == directory,
        "Unexpected update path type"
    );
    Ok(())
}

fn check_handle(file: &File, directory: bool) -> Result<()> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: The file owns the live handle and the buffer matches FileAttributeTagInfo.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )?;
    }
    check_tag(info, directory)
}

fn directory_guard(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
        .with_context(|| format!("Could not open directory {}", path.display()))?;
    check_handle(&file, true).with_context(|| format!("Unsafe directory: {}", path.display()))?;
    Ok(file)
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Could not inspect {}", path.display())),
    }
}

fn checked_file(path: &Path) -> Result<bool> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path);
    match file {
        Ok(file) => {
            check_handle(&file, false)
                .with_context(|| format!("Unsafe file: {}", path.display()))?;
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("Could not inspect {}", path.display())),
    }
}

fn open_read(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .with_context(|| format!("Could not open {}", path.display()))?;
    check_handle(&file, false).with_context(|| format!("Unsafe file: {}", path.display()))?;
    Ok(file)
}

impl InstallLock {
    fn acquire(root: &Path) -> Result<Self> {
        Self::try_acquire(root)?
            .context("Could not lock the installation; another update is running")
    }

    fn try_acquire(root: &Path) -> Result<Option<Self>> {
        let mut paths: Vec<_> = root.ancestors().collect();
        paths.reverse();
        // Skip the bare drive prefix; open the root and then each directory without delete sharing.
        let mut ancestors = paths
            .into_iter()
            .filter(|p| p.has_root())
            .map(directory_guard)
            .collect::<Result<Vec<_>>>()?;
        let state = root.join(STATE);
        match fs::create_dir(&state) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err).context("Could not create the updater directory"),
        }
        ancestors.push(directory_guard(&state)?);

        let path = state.join("lock");
        let mut opts = OpenOptions::new();
        opts.read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
        let lock = match opts.open(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                match opts.clone().write(true).create_new(true).open(&path) {
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => opts.open(&path),
                    result => result,
                }
            }
            result => result,
        };
        let lock = match lock {
            Err(err) if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => {
                return Ok(None);
            }
            result => result.context("Could not open the update lock")?,
        };
        check_handle(&lock, false)?;
        Ok(Some(Self {
            root: root.to_owned(),
            _ancestors: ancestors,
            _lock: lock,
        }))
    }

    pub fn state(&self) -> PathBuf {
        self.root.join(STATE)
    }

    fn transaction(&self) -> PathBuf {
        self.state().join(TRANSACTION)
    }
}

fn installed_root(exe: &Path) -> Result<&Path> {
    ensure!(
        exe.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(EXE)),
        "Updates require {EXE}"
    );
    exe.parent()
        .context("Could not locate the install directory")
}

fn helper_root(exe: &Path) -> Result<&Path> {
    let state = exe.parent().context("Missing helper directory")?;
    ensure!(
        exe.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(HELPER))
            && state
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(STATE)),
        "The helper must run from its installation's updater directory"
    );
    state.parent().context("Missing install directory")
}

pub fn lock_for_download() -> Result<InstallLock> {
    let exe = std::env::current_exe()?;
    let lock = InstallLock::acquire(installed_root(&exe)?)?;
    ensure!(
        metadata(&lock.transaction())?.is_none(),
        "An earlier update needs recovery"
    );
    Ok(lock)
}

fn hash(file: &mut File) -> Result<String> {
    let mut hasher = Sha256::new();
    io::copy(file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn replace(source: &Path, dest: &Path) -> Result<()> {
    checked_file(source)?
        .then_some(())
        .context("Staged file is missing")?;
    checked_file(dest)?;
    move_path(source, dest, true)
}

fn move_path(source: &Path, dest: &Path, replace: bool) -> Result<()> {
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    // SAFETY: NUL-terminated path buffers are live for this synchronous call.
    unsafe { MoveFileExW(&HSTRING::from(source), &HSTRING::from(dest), flags) }
        .with_context(|| format!("Could not move {} to {}", source.display(), dest.display()))
}

fn copy_to_new(source: &Path, dest: &Path) -> Result<()> {
    let mut input = open_read(source)?;
    let mut output = File::create_new(dest)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

fn unpack(mut file: File, expected: &str, stage: &Path) -> Result<Vec<String>> {
    ensure!(
        file.metadata()?.len() <= MAX_ARCHIVE_BYTES,
        "Update ZIP exceeds the size limit"
    );
    ensure!(hash(&mut file)? == expected, "Update ZIP SHA-256 mismatch");
    file.rewind()?;
    let mut archive = zip::ZipArchive::new(file).context("Invalid update ZIP")?;
    ensure!(
        archive.len() <= FILES.len(),
        "Too many entries in the update ZIP"
    );
    let mut files = Vec::new();
    let mut remaining = MAX_UNPACKED_BYTES;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name()?.into_owned();
        ensure!(
            entry.is_file() && !entry.is_symlink(),
            "Unexpected archive entry: {name}"
        );
        let canonical = FILES
            .iter()
            .find(|known| known.eq_ignore_ascii_case(&name))
            .with_context(|| format!("Unexpected archive filename: {name}"))?;
        ensure!(
            !files.iter().any(|f| f == canonical),
            "Duplicate archive filename: {name}"
        );
        let mut output = File::create_new(stage.join(format!("{canonical}.new")))?;
        let bytes = io::copy(&mut (&mut entry).take(remaining + 1), &mut output)?;
        ensure!(bytes <= remaining, "Unpacked update exceeds the size limit");
        remaining -= bytes;
        output.sync_all()?;
        files.push((*canonical).to_owned());
    }
    ensure!(
        files.iter().any(|f| f == EXE),
        "Update ZIP is missing {EXE}"
    );
    Ok(files)
}

#[derive(Deserialize, Serialize)]
struct Entry {
    name: String,
    had_original: bool,
}

fn prepare(
    lock: &InstallLock,
    update: &Update,
    verify: impl FnOnce(&SignedManifest) -> Result<()>,
) -> Result<()> {
    verify(&update.manifest)?;
    ensure!(
        is_newer_version(CURRENT_VERSION, &update.manifest.version),
        "Update is not newer than the installed app"
    );
    let stage = tempfile::Builder::new()
        .prefix("prepare-")
        .tempdir_in(lock.state())?;
    let guard = directory_guard(stage.path())?;
    let names = unpack(
        open_read(&update.zip)?,
        &update.manifest.sha256,
        stage.path(),
    )?;
    let mut entries = Vec::new();
    for name in names {
        let current = lock.root.join(&name);
        let had_original = checked_file(&current)?;
        ensure!(
            name != EXE || had_original,
            "The installed executable is missing"
        );
        if had_original {
            copy_to_new(&current, &stage.path().join(format!("{name}.old")))?;
        }
        entries.push(Entry { name, had_original });
    }
    let mut journal = File::create_new(stage.path().join(JOURNAL))?;
    serde_json::to_writer(&mut journal, &entries)?;
    journal.sync_all()?;
    drop(journal);
    drop(guard);
    // Publish the entire journal, backups and staging before touching any installed file.
    move_path(stage.path(), &lock.transaction(), false)
        .context("Could not publish the update journal")?;
    Ok(())
}

fn journal(path: &Path) -> Result<Vec<Entry>> {
    let entries: Vec<Entry> = serde_json::from_reader(open_read(&path.join(JOURNAL))?.take(4096))?;
    ensure!(
        entries.len() <= FILES.len() && entries.iter().any(|e| e.name == EXE && e.had_original),
        "Invalid update journal"
    );
    for (i, entry) in entries.iter().enumerate() {
        ensure!(
            FILES.contains(&entry.name.as_str())
                && !entries[..i].iter().any(|p| p.name == entry.name),
            "Unexpected update journal entry"
        );
    }
    Ok(entries)
}

fn install(lock: &InstallLock) -> Result<()> {
    let transaction = lock.transaction();
    let _guard = directory_guard(&transaction)?;
    let mut entries = journal(&transaction)?;
    // Publish the app last so an interrupted launch can always find its normal executable.
    entries.sort_by_key(|entry| entry.name == EXE);
    for entry in entries {
        replace(
            &transaction.join(format!("{}.new", entry.name)),
            &lock.root.join(&entry.name),
        )?;
    }
    Ok(())
}

fn rollback(lock: &InstallLock, path: &Path) -> Result<()> {
    let mut entries = journal(path)?;
    entries.sort_by_key(|entry| entry.name != EXE);
    let restore = tempfile::Builder::new()
        .prefix("restore-")
        .tempdir_in(lock.state())?;
    let _guard = directory_guard(restore.path())?;
    for entry in entries {
        if checked_file(&path.join(format!("{}.new", entry.name)))? {
            // The atomic replace did not consume this file; its destination was never changed.
            continue;
        }
        let dest = lock.root.join(&entry.name);
        if entry.had_original {
            let backup = path.join(format!("{}.old", entry.name));
            let staged = restore.path().join(&entry.name);
            copy_to_new(&backup, &staged)?;
            replace(&staged, &dest)?;
        } else if checked_file(&dest)? {
            fs::remove_file(&dest)?;
        }
    }
    Ok(())
}

fn recover(lock: &InstallLock) -> Result<()> {
    let transaction = lock.transaction();
    if metadata(&transaction)?.is_none() {
        return Ok(());
    }
    let retired = (|| -> Result<tempfile::TempDir> {
        {
            let _guard = directory_guard(&transaction)?;
            if !checked_file(&transaction.join(COMMITTED))? {
                rollback(lock, &transaction)?;
            }
        }
        // Retire the finished journal atomically before deleting pieces of it.
        let retired = tempfile::Builder::new()
            .prefix("retired-")
            .tempdir_in(lock.state())?;
        let guard = directory_guard(retired.path())?;
        move_path(&transaction, &retired.path().join(TRANSACTION), false)?;
        drop(guard);
        Ok(retired)
    })()
    .with_context(|| {
        format!(
            "Could not recover the update; backups are in {}",
            transaction.display()
        )
    })?;
    let retired_path = retired.path().to_owned();
    retired.close().with_context(|| {
        format!(
            "Update recovery finished, but cleanup failed in {}",
            retired_path.display()
        )
    })
}

fn install_and_start(lock: &InstallLock, isolated: bool) -> Result<()> {
    install(lock)?;
    let job = process::StartupJob::new()?;
    let mut cmd = process::command(&lock.root.join(EXE), &lock.root, false);
    cmd.arg(START_FLAG);
    if isolated {
        cmd.arg("--no-os-integration");
    }
    let mut child = job
        .spawn(&mut cmd)
        .context("Could not launch the updated app")?;
    let ready =
        process::wait_ready(&mut child, process::READY_TIMEOUT).and_then(|()| mark_committed(lock));
    if let Err(err) = ready {
        process::stop(&mut child)
            .with_context(|| format!("Could not stop the updated app after {err:#}"))?;
        return Err(err);
    }
    if let Err(err) = job.release() {
        process::stop(&mut child)
            .with_context(|| format!("Could not stop the updated app after {err:#}"))?;
        return Err(err).context("Could not release the updated app from startup supervision");
    }
    Ok(())
}

fn mark_committed(lock: &InstallLock) -> Result<()> {
    let _guard = directory_guard(&lock.transaction())?;
    let marker = tempfile::NamedTempFile::new_in(lock.state())?;
    marker.as_file().sync_all()?;
    let marker = marker.into_temp_path();
    move_path(&marker, &lock.transaction().join(COMMITTED), false)
}

fn cleanup_committed(lock: &InstallLock) {
    if let Err(err) = recover(lock) {
        tracing::warn!(error = %format!("{err:#}"), "Could not retire the committed update");
    }
    if let Err(err) = prune_staging(lock) {
        tracing::warn!(error = %format!("{err:#}"), "Could not clean up update staging");
    }
}

fn prune_staging(lock: &InstallLock) -> Result<()> {
    for entry in fs::read_dir(lock.state())? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let attempt = ["download-", "prepare-", "retired-"]
            .iter()
            .find_map(|prefix| name.strip_prefix(prefix));
        if attempt.is_some_and(|suffix| {
            suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }) && entry.file_type()?.is_dir()
        {
            let path = entry.path();
            if let Err(err) = fs::remove_dir_all(&path) {
                tracing::warn!(error = %err, path = %path.display(), "Could not remove update staging directory");
            }
        }
    }
    Ok(())
}

pub fn run_helper() -> Result<()> {
    process::ensure_unelevated()?;
    let helper = std::env::current_exe()?;
    let lock = InstallLock::acquire(helper_root(&helper)?)?;
    let request: Request = serde_json::from_reader(io::stdin().lock().take(MAX_REQUEST_BYTES))
        .context("Could not read the update request")?;
    let exe = lock.root.join(EXE);
    let parent = process::Parent::from_request(request.parent, &exe)?;
    process::send_ready()?;
    parent.wait()?;

    let Some(update) = request.update else {
        recover(&lock)?;
        let mut restart = process::command(&exe, &lock.root, request.isolated);
        drop(lock);
        restart.spawn()?;
        return Ok(());
    };
    ensure!(
        metadata(&lock.transaction())?.is_none(),
        "An earlier update needs recovery"
    );
    ensure!(
        hash(&mut open_read(&exe)?)? == hash(&mut open_read(&helper)?)?,
        "Installed app changed before applying the update"
    );
    let result = prepare(&lock, &update, SignedManifest::verify)
        .and_then(|()| install_and_start(&lock, request.isolated));
    if let Err(err) = result {
        recover(&lock).with_context(|| format!("Update failed: {err:#}"))?;
        // The only fallback is the fixed installed executable after recovery has succeeded.
        let mut restart = process::command(&exe, &lock.root, request.isolated);
        drop(lock);
        restart
            .spawn()
            .with_context(|| format!("Could not restart the installed app after {err:#}"))?;
        return Err(err);
    }
    cleanup_committed(&lock);
    Ok(())
}

fn spawn_helper_at(exe: &Path, update: Option<Update>, isolated: bool) -> Result<bool> {
    let root = installed_root(exe)?;
    let lock = if update.is_some() {
        InstallLock::acquire(root)?
    } else {
        let Some(lock) = InstallLock::try_acquire(root)? else {
            return Ok(false);
        };
        lock
    };
    let pending = metadata(&lock.transaction())?.is_some();
    if update.is_none() {
        if !pending {
            return Ok(false);
        }
        let transaction = lock.transaction();
        let guard = directory_guard(&transaction)?;
        if checked_file(&transaction.join(COMMITTED))? {
            drop(guard);
            cleanup_committed(&lock);
            return Ok(false);
        }
    } else {
        ensure!(!pending, "An earlier update needs recovery");
    }
    process::ensure_unelevated()?;
    let state = lock.state();
    let helper = state.join(HELPER);
    let stage = tempfile::tempdir_in(&state)?;
    let _guard = directory_guard(stage.path())?;
    let copy = stage.path().join(HELPER);
    copy_to_new(exe, &copy)?;
    replace(&copy, &helper)?;
    drop(lock);

    let mut child = process::command(&helper, &state, false)
        .arg(APPLY_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let accepted = (|| -> Result<()> {
        let request = Request {
            parent: process::duplicate_parent(&child)?,
            isolated,
            update,
        };
        serde_json::to_writer(
            child.stdin.take().context("Missing update request pipe")?,
            &request,
        )?;
        process::wait_ready(&mut child, Duration::from_secs(5))
    })();
    if let Err(err) = accepted {
        process::stop(&mut child)
            .with_context(|| format!("Could not stop the update helper after {err:#}"))?;
        return Err(err);
    }
    Ok(true)
}

/// `isolated` mirrors `--no-os-integration` (the restarted app skips OS integration).
pub fn spawn_helper(zip: &Path, manifest: SignedManifest, isolated: bool) -> Result<()> {
    ensure!(!cfg!(test), "The update helper is disabled in tests");
    manifest.verify()?;
    spawn_helper_at(
        &std::env::current_exe()?,
        Some(Update {
            zip: zip.to_owned(),
            manifest,
        }),
        isolated,
    )
    .map(|_| ())
}

/// A normal startup must recover a pending transaction before initializing the app.
pub fn recover_on_startup(isolated: bool) -> Result<bool> {
    let exe = std::env::current_exe()?;
    recover_at_startup(&exe, isolated)
}

fn recover_at_startup(exe: &Path, isolated: bool) -> Result<bool> {
    let Ok(root) = installed_root(exe) else {
        return Ok(false);
    };
    if metadata(&root.join(STATE).join(TRANSACTION))?.is_none() {
        return Ok(false);
    }
    spawn_helper_at(exe, None, isolated)
}

pub fn wait_for_start() -> Result<()> {
    process::receive_start()
}

pub fn signal_ready() {
    if let Err(err) = process::send_ready() {
        tracing::error!(error = %err, "Could not signal update readiness");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair as _;
    use std::io::Write as _;

    fn archive(root: &Path, entries: &[(&str, &[u8])]) -> PathBuf {
        let path = root.join("mock.zip");
        let mut zip = zip::ZipWriter::new(File::create_new(&path).unwrap());
        for (name, data) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn signed(zip: PathBuf, key: &ring::signature::Ed25519KeyPair) -> Update {
        let digest = hash(&mut open_read(&zip).unwrap()).unwrap();
        let manifest = SignedManifest::signed("999.0.0", &digest, key);
        Update { zip, manifest }
    }

    #[test]
    fn rejects_forgery_and_wrong_hash_before_publishing_journal() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join(EXE);
        fs::write(&exe, "original").unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        let trusted = crate::update_manifest::test_key();
        let other = crate::update_manifest::test_key();
        let verify = |m: &SignedManifest| m.verify_with_key(trusted.public_key().as_ref());
        let mut update = signed(archive(root.path(), &[(EXE, b"new")]), &other);
        let err = prepare(&lock, &update, verify).unwrap_err();
        assert!(err.to_string().contains("signature"));
        update.manifest = SignedManifest::signed("999.0.0", &"00".repeat(32), &trusted);
        let err = prepare(&lock, &update, verify).unwrap_err();
        assert!(err.to_string().contains("SHA-256 mismatch"));
        assert!(!lock.transaction().exists());
        assert_eq!(fs::read(&exe).unwrap(), b"original");
    }

    #[test]
    fn rejects_case_collisions_and_unlisted_paths() {
        for (bad, expected) in [
            ("FLUXER_CLIENT.EXE", "Duplicate"),
            ("../README.txt", "Unexpected"),
            ("subdir/README.txt", "Unexpected"),
            ("README.txt:stream", "Unexpected"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let stage = tempfile::tempdir().unwrap();
            let path = archive(root.path(), &[(EXE, b"first"), (bad, b"second")]);
            let mut file = open_read(&path).unwrap();
            let digest = hash(&mut file).unwrap();
            file.rewind().unwrap();
            let err = unpack(file, &digest, stage.path()).unwrap_err();
            assert!(err.to_string().contains(expected), "{bad}: {err:#}");
        }
    }

    #[test]
    fn rejects_junction_in_destination_components() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let junction = root.path().join("junction");
        let status = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&junction)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(
            format!("{:#}", InstallLock::acquire(&junction).err().unwrap()).contains("reparse")
        );
        assert!(!outside.path().join(STATE).exists());

        let state_link = root.path().join(STATE);
        let status = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&state_link)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(
            format!("{:#}", InstallLock::acquire(root.path()).err().unwrap()).contains("reparse")
        );
        assert!(!outside.path().join("lock").exists());
    }

    #[test]
    fn rejects_concurrent_update_and_releases_lock_on_exit() {
        let root = tempfile::tempdir().unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        assert!(InstallLock::acquire(root.path()).is_err());
        drop(lock);
        assert!(InstallLock::acquire(root.path()).is_ok());
    }

    #[test]
    fn startup_skips_recovery_while_another_process_holds_the_lock() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join(EXE);
        let lock = InstallLock::acquire(root.path()).unwrap();
        assert!(!recover_at_startup(&exe, false).unwrap());
        fs::create_dir(lock.transaction()).unwrap();
        assert!(!recover_at_startup(&exe, false).unwrap());
        assert!(lock.transaction().is_dir());
        drop(lock);
        fs::remove_file(root.path().join(STATE).join("lock")).unwrap();
        fs::create_dir(root.path().join(STATE).join("lock")).unwrap();
        assert!(recover_at_startup(&exe, false).is_err());
    }

    #[test]
    fn reparse_checks_only_reject_name_surrogates() {
        for directory in [false, true] {
            let attributes = FILE_ATTRIBUTE_REPARSE_POINT.0
                | if directory {
                    FILE_ATTRIBUTE_DIRECTORY.0
                } else {
                    0
                };
            let tag = |value| FILE_ATTRIBUTE_TAG_INFO {
                FileAttributes: attributes,
                ReparseTag: value,
            };
            assert!(check_tag(tag(0x9000_001A), directory).is_ok()); // IO_REPARSE_TAG_CLOUD
            assert!(check_tag(tag(0xA000_0003), directory).is_err()); // IO_REPARSE_TAG_MOUNT_POINT
            assert!(check_tag(tag(0xA000_000C), directory).is_err()); // IO_REPARSE_TAG_SYMLINK
        }
    }

    #[test]
    fn committed_update_survives_failed_retirement_and_prunes_only_staging() {
        let root = tempfile::tempdir().unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        prepare_mock(root.path(), &lock);
        install(&lock).unwrap();
        mark_committed(&lock).unwrap();
        let stale = ["download-Zw56aB", "prepare-56AsxD", "retired-w458G0"];
        for name in stale {
            fs::create_dir(lock.state().join(name)).unwrap();
        }
        let keep = lock.state().join("download-user-notes");
        fs::create_dir(&keep).unwrap();
        let blocked = directory_guard(&lock.transaction()).unwrap();
        cleanup_committed(&lock);
        assert!(lock.transaction().join(COMMITTED).is_file());
        assert_eq!(fs::read(root.path().join(EXE)).unwrap(), b"new");
        assert!(stale.iter().all(|name| !lock.state().join(name).exists()));
        assert!(keep.is_dir());
        drop(blocked);
        drop(lock);
        assert!(!recover_at_startup(&root.path().join(EXE), false).unwrap());
        assert!(!root.path().join(STATE).join(TRANSACTION).exists());
    }

    #[test]
    fn archive_handle_prevents_write_and_rename() {
        let root = tempfile::tempdir().unwrap();
        let path = archive(root.path(), &[(EXE, b"content")]);
        let file = open_read(&path).unwrap();
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(fs::rename(&path, root.path().join("replaced.zip")).is_err());
        drop(file);
        assert!(fs::rename(&path, root.path().join("replaced.zip")).is_ok());
    }

    fn prepare_mock(root: &Path, lock: &InstallLock) {
        fs::write(root.join(EXE), "old").unwrap();
        fs::write(root.join("README.txt"), "old readme").unwrap();
        let key = crate::update_manifest::test_key();
        let update = signed(
            archive(
                root,
                &[
                    (EXE, b"new"),
                    ("README.txt", b"new readme"),
                    ("fluxer_voice_worker.exe", b"new worker"),
                ],
            ),
            &key,
        );
        prepare(lock, &update, |m| {
            m.verify_with_key(key.public_key().as_ref())
        })
        .unwrap();
    }

    #[test]
    fn interruption_recovers_completed_steps_and_removes_new_files() {
        let root = tempfile::tempdir().unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        prepare_mock(root.path(), &lock);
        let worker = "fluxer_voice_worker.exe";
        replace(
            &lock.transaction().join(format!("{worker}.new")),
            &root.path().join(worker),
        )
        .unwrap();
        replace(
            &lock.transaction().join("README.txt.new"),
            &root.path().join("README.txt"),
        )
        .unwrap();
        drop(lock);
        let lock = InstallLock::acquire(root.path()).unwrap();
        recover(&lock).unwrap();
        recover(&lock).unwrap();
        assert_eq!(fs::read(root.path().join(EXE)).unwrap(), b"old");
        assert_eq!(
            fs::read(root.path().join("README.txt")).unwrap(),
            b"old readme"
        );
        assert!(!root.path().join(worker).exists());
        assert!(!lock.transaction().exists());
    }

    #[test]
    fn early_process_exit_rolls_back_all_replaced_files() {
        let root = tempfile::tempdir().unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        prepare_mock(root.path(), &lock);
        install(&lock).unwrap();
        assert_eq!(fs::read(root.path().join(EXE)).unwrap(), b"new");
        assert!(lock.transaction().join(format!("{EXE}.old")).is_file());

        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "exit", "7"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        assert!(process::wait_ready(&mut child, Duration::from_secs(5)).is_err());
        process::stop(&mut child).unwrap();
        recover(&lock).unwrap();
        assert_eq!(fs::read(root.path().join(EXE)).unwrap(), b"old");
        assert_eq!(
            fs::read(root.path().join("README.txt")).unwrap(),
            b"old readme"
        );
        assert!(!root.path().join("fluxer_voice_worker.exe").exists());
    }

    #[test]
    fn removes_backups_after_commit_and_keeps_installed_files() {
        let root = tempfile::tempdir().unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        prepare_mock(root.path(), &lock);
        install(&lock).unwrap();
        assert!(lock.transaction().join(format!("{EXE}.old")).is_file());
        mark_committed(&lock).unwrap();
        recover(&lock).unwrap();
        assert_eq!(fs::read(root.path().join(EXE)).unwrap(), b"new");
        assert!(!lock.transaction().exists());
    }

    #[test]
    fn reports_backup_location_when_rollback_cannot_replace_a_file() {
        let root = tempfile::tempdir().unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        prepare_mock(root.path(), &lock);
        install(&lock).unwrap();
        let file = open_read(&root.path().join(EXE)).unwrap();
        let err = format!("{:#}", recover(&lock).unwrap_err());
        assert!(err.contains(&lock.transaction().display().to_string()));
        assert!(err.contains("Could not move"));
        assert!(lock.transaction().join(format!("{EXE}.old")).is_file());
        drop(file);
        recover(&lock).unwrap();
        assert_eq!(fs::read(root.path().join(EXE)).unwrap(), b"old");
    }
}
