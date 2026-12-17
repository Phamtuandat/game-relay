use crate::{launch_engine, vdf::atomic_write};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder, FilePath};
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

const FORMAT: u32 = 1;
const MANIFEST: &str = "snapshot.json";
const PAYLOAD: &str = "save";
const PREVIOUS: &str = "previous";
const RESTORE_COMMITTED: &str = "committed";
const RESTORE_STAGE: &str = ".game-relay-restore-";
const RESTORE_JOURNAL: &str = "save-restore.json";

#[derive(Default)]
pub(crate) struct State(Mutex<Option<RestoreTarget>>);

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SaveKind {
    File,
    Folder,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotInfo {
    id: Uuid,
    profile: String,
    created_at: u64,
    name: String,
    kind: SaveKind,
    file_count: usize,
    bytes: u64,
    recovery: bool,
}

#[derive(Deserialize, Serialize)]
struct Manifest {
    format: u32,
    info: SnapshotInfo,
    entries: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    path: String,
    file: Option<FileDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct FileDigest {
    bytes: u64,
    sha256: [u8; 32],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VaultView {
    path: PathBuf,
    custom: bool,
    snapshots: Vec<SnapshotInfo>,
    unreadable: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery_error: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestoreTarget {
    token: Uuid,
    #[serde(skip)]
    snapshot: Uuid,
    #[serde(skip)]
    silent_app_id: Option<u32>,
    path: PathBuf,
    exists: bool,
}

struct Vault {
    root: PathBuf,
    custom: bool,
}

#[derive(Deserialize, Serialize)]
struct RestoreJournal {
    target: PathBuf,
    stage: PathBuf,
}

impl RestoreJournal {
    fn record(&self, app_data: &Path) -> io::Result<()> {
        atomic_write(&app_data.join(RESTORE_JOURNAL), &serde_json::to_vec(self)?)
    }
}

impl Vault {
    fn open(app_data: &Path) -> io::Result<Self> {
        let config = app_data.join("save-vault-location.json");
        match fs::read(config) {
            Ok(bytes) => Self::at(serde_json::from_slice(&bytes)?, true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::local(app_data),
            Err(error) => Err(error),
        }
    }

    fn local(app_data: &Path) -> io::Result<Self> {
        let root = app_data.join("save-vault");
        fs::create_dir_all(&root)?;
        Self::at(root, false)
    }

    fn at(root: PathBuf, custom: bool) -> io::Result<Self> {
        require_kind(&root, SaveKind::Folder).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "Could not open the save vault at {}. {error}",
                    root.display()
                ),
            )
        })?;
        Ok(Self {
            root: dunce::canonicalize(root)?,
            custom,
        })
    }

    fn view(&self) -> io::Result<VaultView> {
        let mut snapshots = Vec::new();
        let mut unreadable = 0;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let Some(id) = entry.file_name().to_str().and_then(|name| {
                let id = Uuid::parse_str(name).ok()?;
                (id.to_string() == name).then_some(id)
            }) else {
                continue;
            };
            match self.manifest(id) {
                Ok(manifest) => snapshots.push(manifest.info),
                Err(_) => unreadable += 1,
            }
        }
        snapshots.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(VaultView {
            path: self.root.clone(),
            custom: self.custom,
            snapshots,
            unreadable,
            recovery_error: None,
        })
    }

    fn manifest(&self, id: Uuid) -> io::Result<Manifest> {
        let folder = self.root.join(id.to_string());
        require_kind(&folder, SaveKind::Folder)?;
        let path = folder.join(MANIFEST);
        require_kind(&path, SaveKind::File)?;
        let manifest: Manifest = serde_json::from_reader(File::open(path)?)?;
        if manifest.format != FORMAT
            || manifest.info.id != id
            || manifest.info.created_at > 8_640_000_000_000_000
            || !valid_profile(&manifest.info.profile)
        {
            return Err(io::Error::other(
                "This backup has an invalid or unsupported format.",
            ));
        }
        require_kind(&folder.join(PAYLOAD), manifest.info.kind)?;
        Ok(manifest)
    }

    fn backup(
        &self,
        source: &Path,
        profile: String,
        kind: SaveKind,
        recovery_for: Option<&Path>,
    ) -> io::Result<SnapshotInfo> {
        require_kind(source, kind)?;
        let stage = tempfile::Builder::new()
            .prefix(".backup-")
            .tempdir_in(&self.root)?;
        let entries = copy_payload(source, &stage.path().join(PAYLOAD))?;
        let file_count = entries.iter().filter(|entry| entry.file.is_some()).count();
        if file_count == 0 && recovery_for.is_none() {
            return Err(io::Error::other("This folder has no files to back up."));
        }
        let info = SnapshotInfo {
            id: Uuid::new_v4(),
            profile,
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            name: recovery_for
                .unwrap_or(source)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            kind,
            file_count,
            bytes: entries
                .iter()
                .filter_map(|entry| entry.file.as_ref())
                .map(|file| file.bytes)
                .sum(),
            recovery: recovery_for.is_some(),
        };
        let manifest = Manifest {
            format: FORMAT,
            info,
            entries,
        };
        atomic_write(
            &stage.path().join(MANIFEST),
            &serde_json::to_vec(&manifest)?,
        )?;
        sync_directory(stage.path())?;
        fs::rename(stage.path(), self.root.join(manifest.info.id.to_string()))?;
        sync_directory(&self.root)?;
        Ok(manifest.info)
    }

    fn restore(
        &self,
        app_data: &Path,
        manifest: &Manifest,
        target: &RestoreTarget,
    ) -> io::Result<()> {
        recover_restore(app_data)?;
        let parent = target
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Invalid restore location."))?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(RESTORE_STAGE);
        #[cfg(unix)]
        builder.permissions(fs::Permissions::from_mode(0o700));
        let stage = builder.tempdir_in(parent)?;
        let staged_save = stage.path().join(PAYLOAD);
        require_kind(
            &self.root.join(manifest.info.id.to_string()),
            SaveKind::Folder,
        )?;
        let source = self.root.join(manifest.info.id.to_string()).join(PAYLOAD);
        let copied = copy_payload(&source, &staged_save)?;
        if !copied
            .iter()
            .map(|entry| (&entry.path, &entry.file))
            .eq(manifest
                .entries
                .iter()
                .map(|entry| (&entry.path, &entry.file)))
        {
            return Err(io::Error::other("The backup is damaged or hasn’t finished syncing. The destination was left intact."));
        }

        if exists(&target.path)? != target.exists {
            return Err(io::Error::other(
                "The destination changed. Choose it again before restoring.",
            ));
        }
        if !target.exists {
            if manifest.info.kind != SaveKind::File {
                return Err(io::Error::other(
                    "Choose an existing folder to restore into.",
                ));
            }
            #[cfg(unix)]
            apply_save_modes(&staged_save, &manifest.entries, None)?;
            rename_to_empty(&staged_save, &target.path)?;
            return sync_directory(parent);
        }

        let journal = RestoreJournal {
            target: target.path.clone(),
            stage: stage.path().to_owned(),
        };
        sync_directory(&journal.stage)?;
        sync_directory(parent)?;
        journal.record(app_data)?;
        let _ = stage.keep();

        let result = (|| {
            sync_directory(app_data)?;
            require_kind(&target.path, manifest.info.kind)?;
            let previous = journal.stage.join(PREVIOUS);
            rename_to_empty(&target.path, &previous)?;
            sync_directory(&journal.stage)?;
            sync_directory(parent)?;

            // New writes through the original path can no longer change this copy.
            self.backup(
                &previous,
                manifest.info.profile.clone(),
                manifest.info.kind,
                Some(&target.path),
            )?;
            #[cfg(unix)]
            apply_save_modes(&staged_save, &manifest.entries, Some(&previous))?;
            rename_to_empty(&staged_save, &target.path)
        })();
        match (result, recover_restore(app_data)) {
            (Ok(()), recovery) | (recovery, Ok(())) => recovery,
            (Err(error), Err(recovery)) => Err(io::Error::other(format!("{error} {recovery}"))),
        }
    }
}

fn recover_restore(app_data: &Path) -> io::Result<()> {
    let path = app_data.join(RESTORE_JOURNAL);
    let journal: RestoreJournal = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let parent = journal
        .target
        .parent()
        .filter(|parent| {
            journal.target.is_absolute()
                && journal.stage.parent() == Some(*parent)
                && journal
                    .stage
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(RESTORE_STAGE))
                && journal.stage != journal.target
        })
        .ok_or_else(|| io::Error::other("The save restore record has an invalid location."))?;
    let previous = journal.stage.join(PREVIOUS);
    let recovery_error = |error: io::Error| {
        io::Error::other(format!(
            "Could not finish save recovery for {}. The previous save location is {}. {error}",
            journal.target.display(),
            previous.display()
        ))
    };

    (|| {
        require_kind(parent, SaveKind::Folder)?;
        if exists(&journal.stage)? {
            require_kind(&journal.stage, SaveKind::Folder)?;
            let committed = journal.stage.join(RESTORE_COMMITTED);
            if !exists(&committed)? && exists(&previous)? {
                if !exists(&journal.target)? {
                    rename_to_empty(&previous, &journal.target)?;
                } else if exists(&journal.stage.join(PAYLOAD))? {
                    return Err(io::Error::other(
                        "Move the newly created destination aside, then reopen Save Vault to recover the previous save.",
                    ));
                } else {
                    // Keep this marker until the previous tree is fully removed.
                    sync_directory(parent)?;
                    atomic_write(&committed, b"")?;
                }
                sync_directory(parent)?;
                sync_directory(&journal.stage)?;
            }
            if exists(&previous)? {
                remove_restore_tree(&previous)?;
                sync_directory(&journal.stage)?;
            }
            remove_restore_tree(&journal.stage)?;
        }
        sync_directory(parent)?;
        fs::remove_file(path)?;
        sync_directory(app_data)
    })()
    .map_err(recovery_error)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn rename_to_empty(source: &Path, target: &Path) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    Ok(renameat_with(
        CWD,
        source,
        CWD,
        target,
        RenameFlags::NOREPLACE,
    )?)
}

#[cfg(windows)]
fn rename_to_empty(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::PCWSTR,
        Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH},
    };

    fn native_path(path: &Path) -> io::Result<Vec<u16>> {
        let (parent, name) = path
            .parent()
            .zip(path.file_name())
            .ok_or(io::ErrorKind::InvalidInput)?;
        // Canonicalizing the parent supplies a verbatim path for long and UNC paths.
        Ok(fs::canonicalize(parent)?
            .join(name)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect())
    }

    let source = native_path(source)?;
    let target = native_path(target)?;
    // Without REPLACE_EXISTING, a concurrent writer's file or folder is left alone.
    unsafe {
        MoveFileExW(
            PCWSTR(source.as_ptr()),
            PCWSTR(target.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(io::Error::other)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn rename_to_empty(source: &Path, target: &Path) -> io::Result<()> {
    if exists(target)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(source, target)
}

fn sync_directory(_path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    match File::open(_path)?.sync_all() {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) => {}
        result => result?,
    }
    Ok(())
}

fn remove_restore_tree(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fn allow_directory_removal(path: &Path) -> io::Result<()> {
        let permissions = fs::symlink_metadata(path)?.permissions();
        if permissions.mode() & 0o700 != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(permissions.mode() | 0o700))?;
        }
        for child in fs::read_dir(path)? {
            let child = child?;
            if child.file_type()?.is_dir() {
                allow_directory_removal(&child.path())?;
            }
        }
        Ok(())
    }

    if !fs::symlink_metadata(path)?.is_dir() {
        return fs::remove_file(path);
    }
    match fs::remove_dir_all(path) {
        #[cfg(unix)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            allow_directory_removal(path)?;
            fs::remove_dir_all(path)
        }
        result => result,
    }
}

#[cfg(unix)]
fn apply_save_modes(root: &Path, entries: &[Entry], previous: Option<&Path>) -> io::Result<()> {
    // Apply directory permissions after their children, while the tree is still accessible.
    for entry in entries.iter().rev() {
        let under = |root: &Path| {
            if entry.path.is_empty() {
                root.to_owned()
            } else {
                root.join(&entry.path)
            }
        };
        let folder = entry.file.is_none();
        let mode = entry
            .mode
            .or_else(|| {
                let metadata = fs::symlink_metadata(under(previous?)).ok()?;
                if (folder && metadata.is_dir()) || (!folder && metadata.is_file()) {
                    Some(metadata.permissions().mode())
                } else {
                    None
                }
            })
            .unwrap_or(if folder { 0o700 } else { 0o600 });
        let staged = File::open(under(root))?;
        staged.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        staged.sync_all()?;
    }
    Ok(())
}

fn entry_kind(path: &Path, metadata: &Metadata) -> io::Result<SaveKind> {
    let file_type = metadata.file_type();
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    if !reparse && file_type.is_file() {
        return Ok(SaveKind::File);
    }
    if !reparse && file_type.is_dir() {
        return Ok(SaveKind::Folder);
    }
    Err(io::Error::other(format!(
        "{} is a link or special file. Choose ordinary save files or folders.",
        path.display()
    )))
}

pub(crate) fn require_kind(path: &Path, expected: SaveKind) -> io::Result<()> {
    if entry_kind(path, &fs::symlink_metadata(path)?)? != expected {
        return Err(io::Error::other(format!(
            "{} has the wrong file type.",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn validate_plain_tree(path: &Path) -> io::Result<()> {
    if entry_kind(path, &fs::symlink_metadata(path)?)? == SaveKind::Folder {
        for entry in fs::read_dir(path)? {
            validate_plain_tree(&entry?.path())?;
        }
    }
    Ok(())
}

pub(crate) fn check_silent_restore(path: &Path, app_data: &Path) -> io::Result<()> {
    let journal = match fs::read(app_data.join(RESTORE_JOURNAL)) {
        Ok(bytes) => serde_json::from_slice::<RestoreJournal>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if overlaps(path, &journal.target) {
        return Err(io::Error::other(
            "Open Save Vault to finish recovering the Silent saves.",
        ));
    }
    Ok(())
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn copy_payload(source: &Path, destination: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    copy_entry(source, destination, String::new(), &mut entries)?;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

fn copy_entry(
    source: &Path,
    destination: &Path,
    path: String,
    entries: &mut Vec<Entry>,
) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    #[cfg(unix)]
    let mode = Some(metadata.permissions().mode() & 0o777);
    #[cfg(not(unix))]
    let mode = None;
    match entry_kind(source, &metadata)? {
        SaveKind::Folder => {
            #[cfg(unix)]
            fs::DirBuilder::new()
                .mode(mode.unwrap_or_default() | 0o700)
                .create(destination)?;
            #[cfg(not(unix))]
            fs::create_dir(destination)?;
            for child in fs::read_dir(source)? {
                let child = child?;
                let name = child.file_name();
                let name = name
                    .to_str()
                    .ok_or_else(|| io::Error::other("A save file name is not valid Unicode."))?;
                let child_path = if path.is_empty() {
                    name.to_owned()
                } else {
                    format!("{path}/{name}")
                };
                copy_entry(&child.path(), &destination.join(name), child_path, entries)?;
            }
            sync_directory(destination)?;
            entries.push(Entry {
                path,
                file: None,
                mode,
            });
        }
        SaveKind::File => {
            let mut input = File::open(source)?;
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(mode.unwrap_or_default() | 0o600);
            let mut output = options.open(destination)?;
            let mut buffer = vec![0; 64 * 1024];
            let mut hasher = Sha256::new();
            let mut bytes = 0;
            loop {
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                hasher.update(&buffer[..count]);
                output.write_all(&buffer[..count])?;
                bytes += count as u64;
            }
            if bytes != metadata.len() || input.metadata()?.modified()? != metadata.modified()? {
                return Err(io::Error::other(format!(
                    "{} changed during copying. Close the game and try again.",
                    source.display()
                )));
            }
            output.sync_all()?;
            entries.push(Entry {
                path,
                file: Some(FileDigest {
                    bytes,
                    sha256: hasher.finalize().into(),
                }),
                mode,
            });
        }
    }
    Ok(())
}

fn overlaps(first: &Path, second: &Path) -> bool {
    first.starts_with(second) || second.starts_with(first)
}

fn valid_profile(profile: &str) -> bool {
    !profile.is_empty() && profile.chars().count() <= 160 && !profile.contains(char::is_control)
}

fn save_path(
    app: &AppHandle,
    vault: &Vault,
    app_data: &Path,
    path: &Path,
    kind: SaveKind,
    allow_new: bool,
) -> io::Result<(PathBuf, bool)> {
    let present = exists(path)?;
    let path = if !present && allow_new {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Choose a location inside an existing folder."))?;
        dunce::canonicalize(parent)?.join(
            path.file_name()
                .ok_or_else(|| io::Error::other("Choose a file name."))?,
        )
    } else {
        require_kind(path, kind)?;
        dunce::canonicalize(path)?
    };
    let home = app
        .path()
        .home_dir()
        .ok()
        .and_then(|path| dunce::canonicalize(path).ok());
    if path.parent().is_none()
        || home.as_deref() == Some(path.as_path())
        || overlaps(&path, app_data)
        || overlaps(&path, &vault.root)
    {
        return Err(io::Error::other(
            "Choose a dedicated game save location outside Game Relay’s data and vault folders.",
        ));
    }
    Ok((path, present))
}

fn picker(app: &AppHandle, title: &str) -> FileDialogBuilder<tauri::Wry> {
    let dialog = app.dialog().file().set_title(title);
    match app.get_webview_window("main") {
        Some(window) => dialog.set_parent(&window),
        None => dialog,
    }
}

fn picked(path: Option<FilePath>) -> io::Result<Option<PathBuf>> {
    path.map(|path| path.into_path().map_err(io::Error::other))
        .transpose()
}

async fn access<T: Send + 'static>(
    app: AppHandle,
    action: impl FnOnce(&AppHandle, &Path, &mut Option<RestoreTarget>) -> io::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<State>();
        let mut pending = state.0.lock().map_err(|_| {
            "Save Vault is unavailable. Restart Game Relay and try again.".to_owned()
        })?;
        let app_data = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        fs::create_dir_all(&app_data).map_err(|error| error.to_string())?;
        let app_data = dunce::canonicalize(app_data).map_err(|error| error.to_string())?;
        action(&app, &app_data, &mut pending).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) fn recover_on_startup(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        // Save Vault retries and displays the error if this attempt needs user action.
        let _ = access(app, |_, app_data, _| recover_restore(app_data)).await;
    });
}

#[tauri::command]
pub(crate) async fn save_vault(app: AppHandle) -> Result<VaultView, String> {
    access(app, |_, app_data, _| {
        let recovery_error = recover_restore(app_data)
            .err()
            .map(|error| error.to_string());
        let mut view = Vault::open(app_data)?.view()?;
        view.recovery_error = recovery_error;
        Ok(view)
    })
    .await
}

#[tauri::command]
pub(crate) async fn set_save_vault(
    app: AppHandle,
    custom: bool,
) -> Result<Option<VaultView>, String> {
    access(app, move |app, app_data, pending| {
        let config = app_data.join("save-vault-location.json");
        let view = if custom {
            let Some(folder) = picked(
                picker(app, "Choose where to keep Game Relay Saves").blocking_pick_folder(),
            )?
            else {
                return Ok(None);
            };
            let folder = dunce::canonicalize(folder)?.join("Game Relay Saves");
            if overlaps(&folder, app_data) {
                return Err(io::Error::other(
                    "Choose a folder outside Game Relay’s application data.",
                ));
            }
            fs::create_dir_all(&folder)?;
            let view = Vault::at(folder, true)?.view()?;
            atomic_write(&config, &serde_json::to_vec(&view.path)?)?;
            view
        } else {
            let view = Vault::local(app_data)?.view()?;
            if exists(&config)? {
                fs::remove_file(config)?;
            }
            view
        };
        *pending = None;
        Ok(Some(view))
    })
    .await
}

#[tauri::command]
pub(crate) async fn backup_save(
    app: AppHandle,
    profile: String,
    kind: SaveKind,
    silent_app_id: Option<u32>,
) -> Result<Option<SnapshotInfo>, String> {
    access(app, move |app, app_data, _| {
        let vault = Vault::open(app_data)?;
        if let Some(app_id) = silent_app_id {
            let state = app.state::<crate::State>();
            let _launch = state
                .launch
                .try_lock()
                .map_err(|_| io::Error::other("A game is loading."))?;
            recover_restore(app_data)?;
            let source = silent_save_path(app, &vault, app_data, app_id)?;
            return vault
                .backup(
                    &source,
                    launch_engine::SILENT_SAVE_PROFILE.into(),
                    SaveKind::Folder,
                    None,
                )
                .map(Some);
        }
        let profile = profile.trim();
        if !valid_profile(profile) {
            return Err(io::Error::other(
                "Enter a profile name between 1 and 160 characters.",
            ));
        }
        let source = match kind {
            SaveKind::File => picker(app, "Choose a game save file").blocking_pick_file(),
            SaveKind::Folder => picker(app, "Choose a game save folder").blocking_pick_folder(),
        };
        let Some(source) = picked(source)? else {
            return Ok(None);
        };
        let (source, _) = save_path(app, &vault, app_data, &source, kind, false)?;
        vault
            .backup(&source, profile.to_owned(), kind, None)
            .map(Some)
    })
    .await
}

#[tauri::command]
pub(crate) async fn choose_restore_target(
    app: AppHandle,
    snapshot_id: Uuid,
    silent_app_id: Option<u32>,
) -> Result<Option<RestoreTarget>, String> {
    access(app, move |app, app_data, pending| {
        *pending = None;
        let vault = Vault::open(app_data)?;
        let info = vault.manifest(snapshot_id)?.info;
        if let Some(app_id) = silent_app_id {
            let state = app.state::<crate::State>();
            let _launch = state
                .launch
                .try_lock()
                .map_err(|_| io::Error::other("A game is loading."))?;
            recover_restore(app_data)?;
            validate_silent_backup(&info)?;
            let target = RestoreTarget {
                token: Uuid::new_v4(),
                snapshot: snapshot_id,
                silent_app_id: Some(app_id),
                path: silent_save_path(app, &vault, app_data, app_id)?,
                exists: true,
            };
            *pending = Some(target.clone());
            return Ok(Some(target));
        }
        let destination = match info.kind {
            SaveKind::File => picker(app, "Choose where to restore the save file")
                .set_file_name(
                    Path::new(&info.name)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("save"),
                )
                .blocking_save_file(),
            SaveKind::Folder => {
                picker(app, "Choose the game save folder to replace").blocking_pick_folder()
            }
        };
        let Some(destination) = picked(destination)? else {
            return Ok(None);
        };
        let (path, exists) = save_path(
            app,
            &vault,
            app_data,
            &destination,
            info.kind,
            info.kind == SaveKind::File,
        )?;
        let target = RestoreTarget {
            token: Uuid::new_v4(),
            snapshot: snapshot_id,
            silent_app_id: None,
            path,
            exists,
        };
        *pending = Some(target.clone());
        Ok(Some(target))
    })
    .await
}

#[tauri::command]
pub(crate) async fn restore_save(app: AppHandle, token: Uuid) -> Result<(), String> {
    access(app, move |app, app_data, pending| {
        let target = pending
            .take()
            .filter(|target| target.token == token)
            .ok_or_else(|| io::Error::other("Choose the restore location again."))?;
        let vault = Vault::open(app_data)?;
        let manifest = vault.manifest(target.snapshot)?;
        if let Some(app_id) = target.silent_app_id {
            let state = app.state::<crate::State>();
            let _launch = state
                .launch
                .try_lock()
                .map_err(|_| io::Error::other("A game is loading."))?;
            recover_restore(app_data)?;
            validate_silent_backup(&manifest.info)?;
            if silent_save_path(app, &vault, app_data, app_id)? != target.path {
                return Err(io::Error::other(
                    "The Silent save location changed. Choose it again.",
                ));
            }
            return vault.restore(app_data, &manifest, &target);
        }
        let (path, present) = save_path(
            app,
            &vault,
            app_data,
            &target.path,
            manifest.info.kind,
            manifest.info.kind == SaveKind::File,
        )?;
        if path != target.path || present != target.exists {
            return Err(io::Error::other(
                "The destination changed. Choose it again before restoring.",
            ));
        }
        vault.restore(app_data, &manifest, &target)
    })
    .await
}

fn validate_silent_backup(info: &SnapshotInfo) -> io::Result<()> {
    if info.kind != SaveKind::Folder || info.profile != launch_engine::SILENT_SAVE_PROFILE {
        return Err(io::Error::other(
            "Choose a folder backup for the OpenTTD Silent profile.",
        ));
    }
    Ok(())
}

fn silent_save_path(
    app: &AppHandle,
    vault: &Vault,
    data: &Path,
    app_id: u32,
) -> io::Result<PathBuf> {
    let path = launch_engine::silent_vault_path(app, data, app_id)?;
    if overlaps(&path, &vault.root) {
        return Err(io::Error::other(
            "Choose a vault outside the Silent save folder.",
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore(vault: &Vault, snapshot: &SnapshotInfo, path: &Path) -> io::Result<()> {
        vault.restore(
            path.parent().unwrap(),
            &vault.manifest(snapshot.id)?,
            &RestoreTarget {
                token: Uuid::new_v4(),
                snapshot: snapshot.id,
                silent_app_id: None,
                path: path.to_owned(),
                exists: exists(path)?,
            },
        )
    }

    #[test]
    fn restores_a_folder_and_preserves_the_previous_playthrough() {
        let work = tempfile::tempdir().unwrap();
        let vault = Vault::local(work.path()).unwrap();
        let source = work.path().join("Store A");
        let destination = work.path().join("Store B");
        fs::create_dir_all(source.join("slots/empty")).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(source.join("slots/café.sav"), b"first playthrough").unwrap();
        fs::write(destination.join("old.sav"), b"second playthrough").unwrap();

        let snapshot = vault
            .backup(&source, "Same game".into(), SaveKind::Folder, None)
            .unwrap();
        restore(&vault, &snapshot, &destination).unwrap();

        assert_eq!(
            fs::read(destination.join("slots/café.sav")).unwrap(),
            b"first playthrough"
        );
        assert!(destination.join("slots/empty").is_dir());
        assert!(!destination.join("old.sav").exists());
        let versions = vault.view().unwrap().snapshots;
        let previous = versions.iter().find(|item| item.recovery).unwrap();
        assert_eq!(previous.profile, snapshot.profile);
        restore(&vault, previous, &destination).unwrap();
        assert_eq!(
            fs::read(destination.join("old.sav")).unwrap(),
            b"second playthrough"
        );
        assert_eq!(
            fs::read(source.join("slots/café.sav")).unwrap(),
            b"first playthrough"
        );
    }

    #[test]
    fn restores_a_file_from_a_relocated_vault() {
        let work = tempfile::tempdir().unwrap();
        let vault = Vault::local(work.path()).unwrap();
        let source = work.path().join("account1.sav");
        let destination = work.path().join("account2.sav");
        fs::write(&source, b"my save").unwrap();
        let snapshot = vault
            .backup(&source, "My profile".into(), SaveKind::File, None)
            .unwrap();

        let moved = work.path().join("Game Relay Saves");
        fs::rename(vault.root, &moved).unwrap();
        let vault = Vault::at(moved, true).unwrap();
        assert_eq!(vault.view().unwrap().snapshots[0].id, snapshot.id);
        restore(&vault, &snapshot, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"my save");

        fs::write(&destination, b"existing progress").unwrap();
        restore(&vault, &snapshot, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"my save");
        let previous = vault
            .view()
            .unwrap()
            .snapshots
            .into_iter()
            .find(|item| item.recovery)
            .unwrap();
        restore(&vault, &previous, &destination).unwrap();
        assert_eq!(fs::read(destination).unwrap(), b"existing progress");
    }

    #[test]
    fn an_incomplete_or_modified_snapshot_cannot_replace_progress() {
        let work = tempfile::tempdir().unwrap();
        let vault = Vault::local(work.path()).unwrap();
        let source = work.path().join("source");
        let destination = work.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(source.join("save.dat"), b"original").unwrap();
        fs::write(source.join("slot.dat"), b"second slot").unwrap();
        fs::write(destination.join("save.dat"), b"current progress").unwrap();
        let snapshot = vault
            .backup(&source, "My profile".into(), SaveKind::Folder, None)
            .unwrap();

        let payload = vault.root.join(snapshot.id.to_string()).join(PAYLOAD);
        fs::write(payload.join("save.dat"), b"modified").unwrap();
        assert!(restore(&vault, &snapshot, &destination).is_err());
        fs::write(payload.join("save.dat"), b"original").unwrap();
        fs::remove_file(payload.join("slot.dat")).unwrap();
        assert!(restore(&vault, &snapshot, &destination).is_err());

        assert_eq!(
            fs::read(destination.join("save.dat")).unwrap(),
            b"current progress"
        );
        assert_eq!(vault.view().unwrap().snapshots.len(), 1);
    }

    fn interrupted_folder_restore(root: &Path) -> RestoreJournal {
        let target = root.join("live");
        let stage = root.join(format!("{RESTORE_STAGE}test"));
        fs::create_dir(&target).unwrap();
        fs::write(target.join("progress.sav"), b"latest progress").unwrap();
        fs::create_dir_all(stage.join(PAYLOAD)).unwrap();
        fs::write(stage.join(PAYLOAD).join("progress.sav"), b"old progress").unwrap();
        let journal = RestoreJournal { target, stage };
        journal.record(root).unwrap();
        rename_to_empty(&journal.target, &journal.stage.join(PREVIOUS)).unwrap();
        journal
    }

    #[test]
    fn interrupted_restore_rolls_back_without_the_vault() {
        let work = tempfile::tempdir().unwrap();
        let journal = interrupted_folder_restore(work.path());

        recover_restore(work.path()).unwrap();
        recover_restore(work.path()).unwrap();

        assert_eq!(
            fs::read(journal.target.join("progress.sav")).unwrap(),
            b"latest progress"
        );
        assert!(!journal.stage.exists());
        assert!(!work.path().join(RESTORE_JOURNAL).exists());
    }

    #[test]
    fn a_recreated_destination_does_not_replace_either_save() {
        let work = tempfile::tempdir().unwrap();
        let journal = interrupted_folder_restore(work.path());
        fs::create_dir(&journal.target).unwrap();

        assert!(rename_to_empty(&journal.stage.join(PAYLOAD), &journal.target).is_err());
        assert!(recover_restore(work.path()).is_err());
        assert!(journal.target.is_dir());
        assert_eq!(
            fs::read(journal.stage.join(PREVIOUS).join("progress.sav")).unwrap(),
            b"latest progress"
        );

        fs::remove_dir(&journal.target).unwrap();
        recover_restore(work.path()).unwrap();
        assert_eq!(
            fs::read(journal.target.join("progress.sav")).unwrap(),
            b"latest progress"
        );
    }

    #[test]
    fn restart_keeps_a_restore_that_has_already_been_installed() {
        let work = tempfile::tempdir().unwrap();
        let journal = interrupted_folder_restore(work.path());
        rename_to_empty(&journal.stage.join(PAYLOAD), &journal.target).unwrap();

        recover_restore(work.path()).unwrap();

        assert_eq!(
            fs::read(journal.target.join("progress.sav")).unwrap(),
            b"old progress"
        );
        assert!(!journal.stage.exists());
        assert!(!work.path().join(RESTORE_JOURNAL).exists());
    }

    #[cfg(unix)]
    #[test]
    fn recovery_backup_failure_puts_the_original_folder_back() {
        let work = tempfile::tempdir().unwrap();
        let vault = Vault::local(work.path()).unwrap();
        let source = work.path().join("source");
        let target = work.path().join("live");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join("progress.sav"), b"backup progress").unwrap();
        fs::write(target.join("progress.sav"), b"latest progress").unwrap();
        std::os::unix::fs::symlink(source.join("progress.sav"), target.join("link")).unwrap();
        let snapshot = vault
            .backup(&source, "My profile".into(), SaveKind::Folder, None)
            .unwrap();

        assert!(restore(&vault, &snapshot, &target).is_err());

        assert_eq!(
            fs::read(target.join("progress.sav")).unwrap(),
            b"latest progress"
        );
        assert!(fs::symlink_metadata(target.join("link"))
            .unwrap()
            .is_symlink());
        assert_eq!(vault.view().unwrap().snapshots.len(), 1);
        assert!(!work.path().join(RESTORE_JOURNAL).exists());
    }

    #[cfg(unix)]
    #[test]
    fn restore_uses_the_snapshot_modes_even_if_payload_modes_have_changed() {
        let work = tempfile::tempdir().unwrap();
        let vault = Vault::local(work.path()).unwrap();
        let source = work.path().join("source");
        let target = work.path().join("live");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join("progress.sav"), b"backup progress").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            source.join("progress.sav"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let snapshot = vault
            .backup(&source, "My profile".into(), SaveKind::Folder, None)
            .unwrap();
        let payload = vault.root.join(snapshot.id.to_string()).join(PAYLOAD);
        fs::set_permissions(&payload, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(
            payload.join("progress.sav"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();

        restore(&vault, &snapshot, &target).unwrap();

        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(target.join("progress.sav"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn legacy_snapshot_keeps_the_destination_mode() {
        let work = tempfile::tempdir().unwrap();
        let vault = Vault::local(work.path()).unwrap();
        let source = work.path().join("source.sav");
        let target = work.path().join("live.sav");
        fs::write(&source, b"backup progress").unwrap();
        fs::write(&target, b"latest progress").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let snapshot = vault
            .backup(&source, "My profile".into(), SaveKind::File, None)
            .unwrap();
        let mut manifest = vault.manifest(snapshot.id).unwrap();
        manifest.entries[0].mode = None;
        let manifest_path = vault.root.join(snapshot.id.to_string()).join(MANIFEST);
        atomic_write(&manifest_path, &serde_json::to_vec(&manifest).unwrap()).unwrap();

        restore(&vault, &snapshot, &target).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"backup progress");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_a_save_folder_cannot_publish_a_backup() {
        let work = tempfile::tempdir().unwrap();
        let vault = Vault::local(work.path()).unwrap();
        let outside = work.path().join("outside");
        let source = work.path().join("source");
        fs::write(&outside, b"outside the selected folder").unwrap();
        fs::create_dir(&source).unwrap();
        std::os::unix::fs::symlink(&outside, source.join("link")).unwrap();

        assert!(vault
            .backup(&source, "My profile".into(), SaveKind::Folder, None)
            .is_err());
        assert_eq!(fs::read_dir(vault.root).unwrap().count(), 0);
    }
}
