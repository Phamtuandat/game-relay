use crate::vdf::atomic_write;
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
use tempfile::TempPath;
use uuid::Uuid;

const FORMAT: u32 = 1;
const MANIFEST: &str = "snapshot.json";
const PAYLOAD: &str = "save";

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

#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct Entry {
    path: String,
    file: Option<FileDigest>,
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
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestoreTarget {
    token: Uuid,
    #[serde(skip)]
    snapshot: Uuid,
    path: PathBuf,
    exists: bool,
}

struct Vault {
    root: PathBuf,
    custom: bool,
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
        recovery: bool,
    ) -> io::Result<SnapshotInfo> {
        require_kind(source, kind)?;
        let stage = tempfile::Builder::new()
            .prefix(".backup-")
            .tempdir_in(&self.root)?;
        let entries = copy_payload(source, &stage.path().join(PAYLOAD))?;
        let file_count = entries.iter().filter(|entry| entry.file.is_some()).count();
        if file_count == 0 && !recovery {
            return Err(io::Error::other("This folder has no files to back up."));
        }
        let info = SnapshotInfo {
            id: Uuid::new_v4(),
            profile,
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            name: source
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
            recovery,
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
        fs::rename(stage.path(), self.root.join(manifest.info.id.to_string()))?;
        Ok(manifest.info)
    }

    fn restore(&self, manifest: &Manifest, target: &RestoreTarget) -> io::Result<()> {
        let parent = target
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Invalid restore location."))?;
        let stage = tempfile::Builder::new()
            .prefix(".game-relay-restore-")
            .tempdir_in(parent)?;
        let staged_save = stage.path().join(PAYLOAD);
        require_kind(
            &self.root.join(manifest.info.id.to_string()),
            SaveKind::Folder,
        )?;
        let source = self.root.join(manifest.info.id.to_string()).join(PAYLOAD);
        if copy_payload(&source, &staged_save)? != manifest.entries {
            return Err(io::Error::other("The backup is damaged or hasn’t finished syncing. The destination was left intact."));
        }

        if exists(&target.path)? != target.exists {
            return Err(io::Error::other(
                "The destination changed. Choose it again before restoring.",
            ));
        }
        if manifest.info.kind == SaveKind::File {
            let staged_save = TempPath::try_from_path(staged_save)?;
            if target.exists {
                self.backup(
                    &target.path,
                    manifest.info.profile.clone(),
                    SaveKind::File,
                    true,
                )?;
                return staged_save
                    .persist(&target.path)
                    .map_err(|error| error.error);
            }
            return staged_save
                .persist_noclobber(&target.path)
                .map_err(|error| error.error);
        }
        if !target.exists {
            return Err(io::Error::other(
                "Choose an existing folder to restore into.",
            ));
        }

        self.backup(
            &target.path,
            manifest.info.profile.clone(),
            manifest.info.kind,
            true,
        )?;
        let previous = stage.path().join("previous");
        fs::rename(&target.path, &previous)?;
        if let Err(error) = fs::rename(staged_save, &target.path) {
            if let Err(rollback) = fs::rename(previous, &target.path) {
                let recovery = stage.keep();
                return Err(io::Error::other(format!(
                    "Restore failed ({error}) and the previous save couldn’t be moved back ({rollback}). It is backed up in Save Vault and also at {}.",
                    recovery.join("previous").display()
                )));
            }
            return Err(error);
        }
        Ok(())
    }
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

fn require_kind(path: &Path, expected: SaveKind) -> io::Result<()> {
    if entry_kind(path, &fs::symlink_metadata(path)?)? != expected {
        return Err(io::Error::other(format!(
            "{} has the wrong file type.",
            path.display()
        )));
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
    match entry_kind(source, &metadata)? {
        SaveKind::Folder => {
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
            entries.push(Entry { path, file: None });
        }
        SaveKind::File => {
            let mut input = File::open(source)?;
            let mut output = File::create_new(destination)?;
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

#[tauri::command]
pub(crate) async fn save_vault(app: AppHandle) -> Result<VaultView, String> {
    access(app, |_, app_data, _| Vault::open(app_data)?.view()).await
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
) -> Result<Option<SnapshotInfo>, String> {
    access(app, move |app, app_data, _| {
        let profile = profile.trim();
        if !valid_profile(profile) {
            return Err(io::Error::other(
                "Enter a profile name between 1 and 160 characters.",
            ));
        }
        let vault = Vault::open(app_data)?;
        let source = match kind {
            SaveKind::File => picker(app, "Choose a game save file").blocking_pick_file(),
            SaveKind::Folder => picker(app, "Choose a game save folder").blocking_pick_folder(),
        };
        let Some(source) = picked(source)? else {
            return Ok(None);
        };
        let (source, _) = save_path(app, &vault, app_data, &source, kind, false)?;
        vault
            .backup(&source, profile.to_owned(), kind, false)
            .map(Some)
    })
    .await
}

#[tauri::command]
pub(crate) async fn choose_restore_target(
    app: AppHandle,
    snapshot_id: Uuid,
) -> Result<Option<RestoreTarget>, String> {
    access(app, move |app, app_data, pending| {
        *pending = None;
        let vault = Vault::open(app_data)?;
        let info = vault.manifest(snapshot_id)?.info;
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
        vault.restore(&manifest, &target)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore(vault: &Vault, snapshot: &SnapshotInfo, path: &Path) -> io::Result<()> {
        vault.restore(
            &vault.manifest(snapshot.id)?,
            &RestoreTarget {
                token: Uuid::new_v4(),
                snapshot: snapshot.id,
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
            .backup(&source, "Same game".into(), SaveKind::Folder, false)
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
            .backup(&source, "My profile".into(), SaveKind::File, false)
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
            .backup(&source, "My profile".into(), SaveKind::Folder, false)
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
            .backup(&source, "My profile".into(), SaveKind::Folder, false)
            .is_err());
        assert_eq!(fs::read_dir(vault.root).unwrap().count(), 0);
    }
}
