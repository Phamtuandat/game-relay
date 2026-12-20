// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
use crate::{library, platform, saves, steam_auth, vdf};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    process::Child,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;
use uuid::Uuid;

const REGISTRY: &str = "independent-installs.json";
const STORE: &str = "steam-content";
const LEASE: &str = ".download.lock";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Plan {
    build: u32,
    bytes: u64,
    packages: Vec<u32>,
    depots: Vec<Depot>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Depot {
    id: u32,
    manifest: String,
}

impl Plan {
    fn validate(&self) -> Result<(), String> {
        if self.build == 0
            || self.packages.is_empty()
            || self.depots.is_empty()
            || self.depots.iter().any(|depot| {
                depot.id == 0 || depot.manifest.parse::<u64>().map_or(true, |id| id == 0)
            })
        {
            return Err("Steam returned an incomplete download plan.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Installation {
    slot: Uuid,
    payload: String,
    plan: Plan,
    account_id: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    slot: Uuid,
    account_id: String,
}

#[derive(Default, Deserialize, Serialize)]
struct Record {
    #[serde(default)]
    name: Option<String>,
    installed: Option<Installation>,
    pending: Option<Pending>,
}

type Registry = BTreeMap<u32, Record>;

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Pausing,
    Cancelling,
    Paused,
    Error,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Stop {
    Pause,
    Cancel,
}

struct Job {
    slot: Uuid,
    phase: Phase,
    bytes: u64,
    total: u64,
    stop: Option<Stop>,
    child: Option<Arc<Mutex<Child>>>,
}

#[derive(Default)]
struct Runtime {
    jobs: BTreeMap<u32, Job>,
    errors: BTreeMap<u32, String>,
}

#[derive(Default)]
pub(crate) struct State(Mutex<Runtime>);

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.0
            .lock()
            .map_or(true, |runtime| !runtime.jobs.is_empty())
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    app_id: u32,
    phase: Phase,
    bytes: u64,
    total: u64,
    pending_account_id: Option<String>,
    installed: Option<Installed>,
    error: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Installed {
    build: u32,
    depots: Vec<Depot>,
    bytes: u64,
    account_id: String,
}

fn app_data(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|error| error.to_string())
}

fn read(data: &Path) -> Result<Registry, String> {
    match fs::read(data.join(REGISTRY)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Could not read the independent installation registry.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Registry::default()),
        Err(error) => Err(format!(
            "Could not read the independent installation registry. {error}"
        )),
    }
}

fn write(data: &Path, registry: &Registry) -> Result<(), String> {
    let bytes = serde_json::to_vec(registry).map_err(|error| error.to_string())?;
    fs::create_dir_all(data)
        .and_then(|_| vdf::atomic_write(&data.join(REGISTRY), &bytes))
        .map_err(|error| format!("Could not save the independent installation registry. {error}"))
}

fn overlaps(first: &Path, second: &Path) -> bool {
    first.starts_with(second) || second.starts_with(first)
}

fn disjoint_store(root: &Path, steam_roots: impl IntoIterator<Item = PathBuf>) -> bool {
    !root
        .components()
        .any(|component| component.as_os_str().eq_ignore_ascii_case("steamapps"))
        && !steam_roots.into_iter().any(|steam| overlaps(root, &steam))
}

fn store_root(data: &Path) -> Result<PathBuf, String> {
    let data = dunce::canonicalize(data).map_err(|error| error.to_string())?;
    let root = data.join(STORE);
    let root = match fs::symlink_metadata(&root) {
        Ok(_) => {
            saves::require_kind(&root, saves::SaveKind::Folder)
                .map_err(|error| error.to_string())?;
            dunce::canonicalize(&root).map_err(|error| error.to_string())?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => root,
        Err(error) => return Err(error.to_string()),
    };
    if let Some(steam) = platform::Steam::detect() {
        let roots = std::iter::once(steam.root.clone())
            .chain(library::library_folders(&steam.root))
            .map(|folder| dunce::canonicalize(&folder).unwrap_or(folder));
        if !disjoint_store(&root, roots) {
            return Err(
                "Game Relay’s independent download folder overlaps a Steam library.".into(),
            );
        }
    } else if !disjoint_store(&root, []) {
        return Err(
            "Game Relay’s independent download folder must be outside Steam’s library.".into(),
        );
    }
    Ok(root)
}

fn slot_path(data: &Path, id: u32, slot: Uuid, create: bool) -> Result<PathBuf, String> {
    let root = store_root(data)?;
    let game = root.join(id.to_string());
    let slot = game.join(slot.to_string());
    for path in [&root, &game, &slot] {
        if create {
            match fs::create_dir(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(format!(
                        "Could not create the independent download folder. {error}"
                    ))
                }
            }
        }
        saves::require_kind(path, saves::SaveKind::Folder)
            .map_err(|error| format!("Could not use the independent download folder. {error}"))?;
    }
    Ok(slot)
}

fn payload(slot: &Path, name: &str) -> Result<PathBuf, String> {
    if name.len() != 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err("The downloader returned an invalid installation location.".into());
    }
    let directory = slot.join(name);
    saves::require_kind(&directory, saves::SaveKind::Folder)
        .map_err(|error| format!("The independent installation is unavailable. {error}"))?;
    Ok(directory)
}

fn download_lease(slot: &Path) -> Result<fs::File, String> {
    let path = slot.join(LEASE);
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0x4); // FILE_SHARE_DELETE permits cancellation while the lease is held.
    }
    let file = match options.clone().create_new(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            saves::require_kind(&path, saves::SaveKind::File).map_err(|error| error.to_string())?;
            options
                .open(&path)
                .map_err(|_| "The previous downloader is still closing. Try again.")?
        }
        Err(error) => return Err(format!("Could not reserve the download folder. {error}")),
    };
    file.try_lock()
        .map_err(|error| format!("Could not reserve the download folder. {error}"))?;
    Ok(file)
}

fn installed_path(data: &Path, id: u32, installed: &Installation) -> Result<PathBuf, String> {
    payload(
        &slot_path(data, id, installed.slot, false)?,
        &installed.payload,
    )
}

fn view(data: &Path, runtime: &Runtime, app_id: u32, record: Option<&Record>) -> Status {
    let job = runtime.jobs.get(&app_id);
    let pending = record.and_then(|record| record.pending.as_ref());
    let installation = record.and_then(|record| record.installed.as_ref());
    let installed = installation.filter(|item| installed_path(data, app_id, item).is_ok());
    let error = runtime.errors.get(&app_id).cloned().or_else(|| {
        (installation.is_some() && installed.is_none())
            .then(|| "The independent installation folder is missing or inaccessible.".into())
    });
    let phase = job.map(|job| job.phase).unwrap_or_else(|| {
        if error.is_some() {
            Phase::Error
        } else if pending.is_some() {
            Phase::Paused
        } else {
            Phase::Idle
        }
    });
    Status {
        app_id,
        phase,
        bytes: job.map_or(0, |job| job.bytes),
        total: job.map_or(0, |job| job.total),
        pending_account_id: pending.map(|pending| pending.account_id.clone()),
        installed: installed.map(|item| Installed {
            build: item.plan.build,
            depots: item.plan.depots.clone(),
            bytes: item.plan.bytes,
            account_id: item.account_id.clone(),
        }),
        error,
    }
}

pub(crate) fn populate(app: &AppHandle, games: &mut Vec<library::Game>) -> Result<(), String> {
    let state = app.state::<State>();
    let runtime = state
        .0
        .lock()
        .map_err(|_| "Independent downloads are unavailable.")?;
    let data = app_data(app)?;
    let records = read(&data)?;
    let existing: BTreeSet<_> = games.iter().filter_map(|game| game.app_id).collect();
    for game in games.iter_mut() {
        if let Some(id) = game.app_id {
            if let Some(record) = records.get(&id) {
                game.independent_content = Some(view(&data, &runtime, id, Some(record)));
            }
        }
    }
    for (id, record) in records {
        if !existing.contains(&id) && (record.pending.is_some() || record.installed.is_some()) {
            games.push(library::Game {
                id: format!("steam:{id}"),
                app_id: Some(id),
                name: record
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("Steam App {id}")),
                independent_content: Some(view(&data, &runtime, id, Some(&record))),
                ..library::Game::default()
            });
        }
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn independent_status(app: AppHandle, app_id: u32) -> Result<Status, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<State>();
        let runtime = state
            .0
            .lock()
            .map_err(|_| "Independent downloads are unavailable.")?;
        let data = app_data(&app)?;
        Ok(view(&data, &runtime, app_id, read(&data)?.get(&app_id)))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) async fn check_independent_content(
    app: AppHandle,
    app_id: u32,
    account_id: String,
) -> Result<Plan, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if app_id == 0 {
            return Err("Invalid Steam App ID.".into());
        }
        let mut session = steam_auth::connect_account(
            &app,
            &account_id,
            "inspect",
            Some(steam_auth::ContentRequest {
                app_id,
                work: None,
                previous: None,
            }),
        )?;
        let steam_auth::Reply::ContentPlan { plan } = session.next()? else {
            return Err("Steam did not return a download plan.".into());
        };
        plan.validate()?;
        Ok(plan)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) async fn start_independent_download(
    app: AppHandle,
    app_id: u32,
    account_id: String,
) -> Result<Status, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if app_id == 0 {
            return Err("Invalid Steam App ID.".into());
        }
        let cache = crate::read_cache(&crate::cache_path(&app)?)?;
        if !cache.relay_accounts.contains_key(&account_id) {
            return Err("Sign in to this Steam account in Game Relay first.".into());
        }
        let name = [&cache.relay_games, &cache.synced, &cache.manual].into_iter()
            .filter_map(|games| games.get(&account_id)).flatten()
            .find(|game| game.appid == app_id && !game.name.is_empty())
            .map(|game| game.name.clone());
        let state = app.state::<State>();
        let mut runtime = state.0.lock().map_err(|_| "Independent downloads are unavailable.")?;
        if runtime.jobs.contains_key(&app_id) {
            return Err("This game already has a download in progress.".into());
        }
        let data = app_data(&app)?;
        fs::create_dir_all(&data).map_err(|error| error.to_string())?;
        let mut registry = read(&data)?;
        let record = registry.entry(app_id).or_default();
        if name.is_some() { record.name = name; }
        let pending = record.pending.get_or_insert_with(|| Pending { slot: Uuid::new_v4(), account_id: account_id.clone() });
        if pending.account_id != account_id {
            return Err("Resume with the original account, or cancel this download before choosing another account.".into());
        }
        let slot = pending.slot;
        if record.installed.as_ref().is_some_and(|installed| installed.slot == slot) {
            return Err("The independent installation registry has conflicting locations.".into());
        }
        let work = slot_path(&data, app_id, slot, true)?;
        drop(download_lease(&work)?);
        let previous = record.installed.as_ref().and_then(|installed| installed_path(&data, app_id, installed).ok());
        write(&data, &registry)?;
        runtime.errors.remove(&app_id);
        runtime.jobs.insert(app_id, Job {
            slot, phase: Phase::Checking, bytes: 0, total: 0, stop: None, child: None,
        });
        let status = view(&data, &runtime, app_id, registry.get(&app_id));
        let _ = app.emit("independent-content", &status);
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let result = transfer(&app, &data, app_id, slot, &account_id, &work, previous.as_deref());
            finish(&app, &data, app_id, slot, result);
        });
        Ok(status)
    }).await.map_err(|error| error.to_string())?
}

fn transfer(
    app: &AppHandle,
    data: &Path,
    app_id: u32,
    slot: Uuid,
    account_id: &str,
    work: &Path,
    previous: Option<&Path>,
) -> Result<Installation, String> {
    let mut session = steam_auth::connect_account(
        app,
        account_id,
        "download",
        Some(steam_auth::ContentRequest {
            app_id,
            work: Some(work),
            previous,
        }),
    )?;
    let state = app.state::<State>();
    {
        let mut runtime = state
            .0
            .lock()
            .map_err(|_| "Independent downloads are unavailable.")?;
        let job = active(&mut runtime, app_id, slot)?;
        job.child = Some(session.child.clone());
    }
    let steam_auth::Reply::ContentPlan { plan } = session.next()? else {
        return Err("Steam did not return a download plan.".into());
    };
    plan.validate()?;
    progress(app, data, app_id, slot, 0, plan.bytes)?;
    loop {
        match session.next()? {
            steam_auth::Reply::ContentProgress { bytes, total }
                if total == plan.bytes && bytes <= total =>
            {
                progress(app, data, app_id, slot, bytes, total)?;
            }
            steam_auth::Reply::ContentReady { payload: name } => {
                let location = payload(work, &name)?;
                saves::validate_plain_tree(&location).map_err(|error| error.to_string())?;
                return Ok(Installation {
                    slot,
                    payload: name,
                    plan,
                    account_id: account_id.to_owned(),
                });
            }
            _ => return Err("The independent downloader returned an invalid message.".into()),
        }
    }
}

fn active(runtime: &mut Runtime, app_id: u32, slot: Uuid) -> Result<&mut Job, String> {
    runtime
        .jobs
        .get_mut(&app_id)
        .filter(|job| job.slot == slot && job.stop.is_none())
        .ok_or_else(|| "This download was stopped.".into())
}

fn progress(
    app: &AppHandle,
    data: &Path,
    app_id: u32,
    slot: Uuid,
    bytes: u64,
    total: u64,
) -> Result<(), String> {
    let state = app.state::<State>();
    let mut runtime = state
        .0
        .lock()
        .map_err(|_| "Independent downloads are unavailable.")?;
    let job = active(&mut runtime, app_id, slot)?;
    job.phase = Phase::Downloading;
    job.bytes = bytes;
    job.total = total;
    if let Ok(registry) = read(data) {
        let _ = app.emit(
            "independent-content",
            view(data, &runtime, app_id, registry.get(&app_id)),
        );
    }
    Ok(())
}

fn commit(
    registry: &mut Registry,
    app_id: u32,
    next: Installation,
) -> Result<Option<Installation>, String> {
    let record = registry
        .get_mut(&app_id)
        .ok_or("The pending download is missing.")?;
    if record
        .pending
        .as_ref()
        .is_none_or(|pending| pending.slot != next.slot || pending.account_id != next.account_id)
    {
        return Err("The download changed before the installation was recorded.".into());
    }
    record.pending = None;
    Ok(record.installed.replace(next))
}

fn finish(
    app: &AppHandle,
    data: &Path,
    app_id: u32,
    slot: Uuid,
    result: Result<Installation, String>,
) {
    let state = app.state::<State>();
    let Ok(mut runtime) = state.0.lock() else {
        return;
    };
    let Some(job) = runtime.jobs.remove(&app_id) else {
        return;
    };
    let outcome = match (job.stop, result) {
        (Some(Stop::Pause), _) => Ok(()),
        (Some(Stop::Cancel), _) => cancel(data, app_id, slot),
        (None, Ok(installed)) => (|| {
            installed_path(data, app_id, &installed)?;
            let mut registry = read(data)?;
            let old = commit(&mut registry, app_id, installed)?;
            write(data, &registry)?;
            if let Ok(current) = slot_path(data, app_id, slot, false) {
                let _ = fs::remove_dir_all(current.join("scratch"));
            }
            if let Some(old) = old {
                if let Ok(path) = slot_path(data, app_id, old.slot, false) {
                    if !platform::process_in_directory(&path) {
                        let _ = fs::remove_dir_all(path);
                    }
                }
            }
            Ok(())
        })(),
        (None, Err(error)) => Err(error),
    };
    if let Err(error) = outcome {
        runtime.errors.insert(app_id, error);
    }
    if let Ok(registry) = read(data) {
        let _ = app.emit(
            "independent-content",
            view(data, &runtime, app_id, registry.get(&app_id)),
        );
    }
}

fn cancel(data: &Path, app_id: u32, slot: Uuid) -> Result<(), String> {
    let mut registry = read(data)?;
    let record = registry
        .get_mut(&app_id)
        .ok_or("This download is no longer pending.")?;
    if record
        .pending
        .as_ref()
        .is_none_or(|pending| pending.slot != slot)
        || record
            .installed
            .as_ref()
            .is_some_and(|installed| installed.slot == slot)
    {
        return Err("The pending download no longer matches its installation record.".into());
    }
    let path = store_root(data)?
        .join(app_id.to_string())
        .join(slot.to_string());
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            let path = slot_path(data, app_id, slot, false)?;
            let _lease = download_lease(&path)?;
            fs::remove_dir_all(path)
                .map_err(|error| format!("Could not remove the partial download. {error}"))?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not inspect the partial download. {error}")),
    }
    record.pending = None;
    if record.installed.is_none() {
        registry.remove(&app_id);
    }
    write(data, &registry)
}

#[tauri::command]
pub(crate) async fn stop_independent_download(
    app: AppHandle,
    app_id: u32,
    action: Stop,
) -> Result<Status, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<State>();
        let mut runtime = state
            .0
            .lock()
            .map_err(|_| "Independent downloads are unavailable.")?;
        let data = app_data(&app)?;
        let registry = read(&data)?;
        if let Some(job) = runtime.jobs.get_mut(&app_id) {
            if job.stop.is_none() {
                job.stop = Some(action);
                job.phase = match action {
                    Stop::Pause => Phase::Pausing,
                    Stop::Cancel => Phase::Cancelling,
                };
                if let Some(child) = &job.child {
                    if let Ok(mut child) = child.lock() {
                        steam_auth::stop(&mut child);
                    }
                }
            }
        } else if action == Stop::Cancel {
            if let Some(pending) = registry
                .get(&app_id)
                .and_then(|record| record.pending.as_ref())
            {
                cancel(&data, app_id, pending.slot)?;
                runtime.errors.remove(&app_id);
            }
        }
        let status = view(&data, &runtime, app_id, read(&data)?.get(&app_id));
        let _ = app.emit("independent-content", &status);
        Ok(status)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) fn open_independent_installation(app: AppHandle, app_id: u32) -> Result<(), String> {
    let data = app_data(&app)?;
    let registry = read(&data)?;
    let installation = registry
        .get(&app_id)
        .and_then(|record| record.installed.as_ref())
        .ok_or("This game has no independent installation.")?;
    let directory = installed_path(&data, app_id, installation)?;
    app.opener()
        .open_path(directory.to_string_lossy(), None::<&str>)
        .map_err(|error| error.to_string())
}

pub(crate) fn error_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "LicensesUnavailable" => "Steam did not return this account’s licenses. Try again.",
        "NoOwnedLicense" => "This account has no eligible owned license for this game.",
        "PlatformUnsupported" => "Steam does not list a native build for this platform.",
        "NoPublicManifest" => "Steam did not offer a current public manifest for the game.",
        "NoAuthorizedDepots" | "DepotDenied" | "ManifestDenied" => "Steam did not grant this account access to the game’s depots for this platform.",
        "ProductUnavailable" => "Steam did not return product information for this game.",
        "NoSecureContentServer" | "ContentUnavailable" => "Steam’s secure content servers are unavailable. Try again.",
        "InvalidManifest" | "Integrity" => "The downloaded content could not be verified. Resume to retry.",
        "UnsafePaths" | "UnsupportedFiles" | "OverlappingDepots" => "This game’s depot layout is unsupported for independent installation.",
        "DiskSpace" => "There is not enough disk space for the download and its temporary files.",
        "DiskSpaceUnavailable" => "Game Relay could not check available disk space.",
        "DownloadBusy" => "The previous downloader is still closing. Try again.",
        "UnexpectedFiles" => "The partial installation contains unexpected files. Cancel it and start a new download.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installation(slot: Uuid, account: &str, build: u32) -> Installation {
        Installation {
            slot,
            payload: "a".repeat(64),
            plan: Plan {
                build,
                bytes: 20,
                packages: vec![100],
                depots: vec![Depot {
                    id: 101,
                    manifest: "18446744073709551615".into(),
                }],
            },
            account_id: account.into(),
        }
    }

    #[test]
    fn steam_library_paths_are_never_valid_independent_stores() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let steam = root.join("steam");
        let shared = root.join("library/steamapps");
        assert!(!disjoint_store(
            &steam.join("steam-content"),
            [steam.clone()]
        ));
        assert!(!disjoint_store(&root.join("library"), [shared.clone()]));
        assert!(!disjoint_store(&shared.join("common"), []));
        assert!(disjoint_store(&root.join(STORE), [steam, shared]));
    }

    #[test]
    fn an_interrupted_update_keeps_the_previous_installation_until_commit() {
        let data = tempfile::tempdir().unwrap();
        let old = Uuid::new_v4();
        let new = Uuid::new_v4();
        let mut registry = BTreeMap::from([(
            123,
            Record {
                name: Some("A game".into()),
                installed: Some(installation(old, "account-a", 1)),
                pending: Some(Pending {
                    slot: new,
                    account_id: "account-b".into(),
                }),
            },
        )]);
        write(data.path(), &registry).unwrap();
        let mut reloaded = read(data.path()).unwrap();
        assert_eq!(reloaded[&123].installed.as_ref().unwrap().slot, old);
        assert_eq!(reloaded[&123].pending.as_ref().unwrap().slot, new);
        assert!(commit(&mut reloaded, 123, installation(new, "wrong-account", 2)).is_err());
        assert_eq!(reloaded[&123].installed.as_ref().unwrap().slot, old);

        let retired = commit(&mut registry, 123, installation(new, "account-b", 2))
            .unwrap()
            .unwrap();
        assert_eq!(retired.slot, old);
        write(data.path(), &registry).unwrap();
        let installed = read(data.path()).unwrap();
        assert_eq!(installed[&123].installed.as_ref().unwrap().plan.build, 2);
        assert!(installed[&123].pending.is_none());
    }

    #[test]
    fn cancellation_cannot_remove_a_published_version() {
        let data = tempfile::tempdir().unwrap();
        let old = Uuid::new_v4();
        let work = Uuid::new_v4();
        let installed = slot_path(data.path(), 123, old, true).unwrap();
        let staging = slot_path(data.path(), 123, work, true).unwrap();
        fs::write(installed.join("game"), "previous version").unwrap();
        fs::write(staging.join("part"), "unfinished").unwrap();
        let registry = BTreeMap::from([(
            123,
            Record {
                name: None,
                installed: Some(installation(old, "owner", 1)),
                pending: Some(Pending {
                    slot: work,
                    account_id: "owner".into(),
                }),
            },
        )]);
        write(data.path(), &registry).unwrap();
        assert!(cancel(data.path(), 123, old).is_err());
        let active = download_lease(&staging).unwrap();
        assert!(cancel(data.path(), 123, work).is_err());
        drop(active);
        cancel(data.path(), 123, work).unwrap();
        assert!(installed.join("game").is_file());
        assert!(!staging.exists());
        assert!(read(data.path()).unwrap()[&123].pending.is_none());
    }

    #[test]
    fn rejects_invalid_payload_names_and_unsafe_manifest_ids() {
        let data = tempfile::tempdir().unwrap();
        assert!(payload(data.path(), "../elsewhere").is_err());
        assert!(payload(data.path(), "C:\\Games").is_err());
        let mut plan = installation(Uuid::new_v4(), "owner", 1).plan;
        assert!(plan.validate().is_ok());
        plan.depots[0].manifest = "18446744073709551616".into();
        assert!(plan.validate().is_err());
    }
}
