// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
use crate::{library, platform, saves, steam_launch, vdf, State};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::Mutex,
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, FilePath};

const OPENTTD: u32 = 1_536_610;
const ACTIVE_GAME: &str =
    "Close the running OpenTTD session before opening another or changing its Silent saves.";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    NativeSteam,
    Silent,
}

#[derive(Default)]
pub struct Sessions(Mutex<BTreeSet<u32>>);

impl Sessions {
    pub(crate) fn is_active(&self) -> bool {
        self.0.lock().map_or(true, |sessions| !sessions.is_empty())
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Preference {
    #[serde(default)]
    mode: Mode,
    standalone: Option<PathBuf>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    mode: Mode,
    standalone: Option<PathBuf>,
    setup: Option<Setup>,
    silent_unavailable: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
struct Setup {
    archive: &'static str,
    executable: &'static str,
    #[serde(skip)]
    sha256: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchResult {
    pub account_id: Option<String>,
    pub installed: bool,
    pub mode: Option<Mode>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchError {
    message: String,
    native_fallback: bool,
}

impl From<String> for LaunchError {
    fn from(message: String) -> Self {
        Self {
            message,
            native_fallback: false,
        }
    }
}

impl From<&str> for LaunchError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl LaunchError {
    fn fallback(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            native_fallback: true,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionEvent {
    app_id: u32,
    running: bool,
    error: Option<String>,
}

fn setup(app_id: u32) -> Option<Setup> {
    if app_id != OPENTTD {
        return None;
    }
    // Hashes of the executables extracted from the publisher's verified 15.3 archives.
    let (archive, executable, sha256) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => (
            "windows-win64.zip",
            "openttd.exe",
            "360f615cb74cafcedf0486398a396577e8f1470e0f8158f66b7e29557fdb711d",
        ),
        ("windows", "aarch64") => (
            "windows-arm64.zip",
            "openttd.exe",
            "9dba4103c9490d3d119971c3c3df5f502b3adb7879a7c9113ea02fc13d33f9e3",
        ),
        ("linux", "x86_64") => (
            "linux-generic-amd64.tar.xz",
            "openttd",
            "276d5b698a6b706154f3af588f6f885b3aebe518f4ecc8f869abf71383b1904c",
        ),
        _ => return None,
    };
    Some(Setup {
        archive,
        executable,
        sha256,
    })
}

fn unsupported(app_id: u32) -> &'static str {
    if app_id == OPENTTD {
        "A Silent build is unavailable for this platform. Use Native Steam."
    } else {
        "Game Relay has no verified standalone build for this game. Use Native Steam."
    }
}

fn parse_id(game_id: &str) -> Result<Option<u32>, String> {
    let Some(id) = game_id.strip_prefix("steam:") else {
        return Ok(None);
    };
    id.parse::<u32>()
        .ok()
        .filter(|parsed| *parsed > 0 && parsed.to_string() == id)
        .map(Some)
        .ok_or_else(|| "Invalid Steam App ID.".into())
}

fn app_data(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|error| error.to_string())
}

fn read_preferences(data: &Path) -> Result<BTreeMap<u32, Preference>, String> {
    match fs::read(data.join("launch-preferences.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("Could not read launch preferences. {error}")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(format!("Could not read launch preferences. {error}")),
    }
}

fn write_preferences(data: &Path, preferences: &BTreeMap<u32, Preference>) -> Result<(), String> {
    fs::create_dir_all(data)
        .and_then(|_| {
            vdf::atomic_write(
                &data.join("launch-preferences.json"),
                &serde_json::to_vec(preferences)?,
            )
        })
        .map_err(|error| format!("Could not save launch preferences. {error}"))
}

fn launch_mode(preference: Option<&Preference>, mode_override: Option<Mode>) -> Mode {
    mode_override.unwrap_or_else(|| preference.map_or(Mode::NativeSteam, |entry| entry.mode))
}

pub fn populate(app: &AppHandle, games: &mut [library::Game]) -> Result<(), String> {
    let preferences = read_preferences(&app_data(app)?)?;
    let sessions = app.state::<Sessions>();
    let running = sessions
        .0
        .lock()
        .map_err(|_| "Game sessions are unavailable.")?;
    for game in games {
        if let Some(id) = game.app_id {
            game.launch_mode = Some(launch_mode(preferences.get(&id), None));
            game.silent_running = running.contains(&id);
        }
    }
    Ok(())
}

fn options(app_id: u32, preference: &Preference) -> Options {
    let setup = setup(app_id);
    let silent_unavailable = match (setup, &preference.standalone) {
        (None, _) => Some(unsupported(app_id).into()),
        (Some(_), None) => {
            Some("Choose the official standalone build to enable Silent mode.".into())
        }
        (Some(setup), Some(path)) => validate_runtime(setup, path).err(),
    };
    Options {
        mode: preference.mode,
        standalone: preference.standalone.clone(),
        setup,
        silent_unavailable,
    }
}

#[tauri::command]
pub async fn launch_options(app: AppHandle, app_id: u32) -> Result<Options, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut preferences = read_preferences(&app_data(&app)?)?;
        Ok(options(
            app_id,
            &preferences.remove(&app_id).unwrap_or_default(),
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn set_launch_mode(app: AppHandle, app_id: u32, mode: Mode) -> Result<Options, String> {
    edit_preference(app, app_id, move |_, preference| {
        if mode == Mode::Silent {
            if let Some(reason) = options(app_id, preference).silent_unavailable {
                return Err(reason);
            }
        }
        preference.mode = mode;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn choose_standalone(app: AppHandle, app_id: u32) -> Result<Option<Options>, String> {
    let setup = setup(app_id).ok_or_else(|| unsupported(app_id).to_owned())?;
    // Keep the launch lock free while the native picker is open.
    let picker_app = app.clone();
    let path = tauri::async_runtime::spawn_blocking(move || {
        let picker = picker_app
            .dialog()
            .file()
            .set_title(format!("Choose OpenTTD 15.3 ({})", setup.executable));
        let picker = match picker_app.get_webview_window("main") {
            Some(window) => picker.set_parent(&window),
            None => picker,
        };
        match picker.blocking_pick_file() {
            Some(FilePath::Path(path)) => Ok(Some(path)),
            Some(_) => Err("Choose an executable on this computer."),
            None => Ok(None),
        }
    })
    .await
    .map_err(|error| error.to_string())??;
    let Some(path) = path else { return Ok(None) };
    edit_preference(app, app_id, move |app, preference| {
        if silent_running(app, app_id)? || platform::process_named(setup.executable) {
            return Err(ACTIVE_GAME.into());
        }
        preference.standalone = Some(validate_runtime(setup, &path)?);
        preference.mode = Mode::Silent;
        Ok(())
    })
    .await
    .map(Some)
}

async fn edit_preference(
    app: AppHandle,
    app_id: u32,
    edit: impl FnOnce(&AppHandle, &mut Preference) -> Result<(), String> + Send + 'static,
) -> Result<Options, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if app_id == 0 {
            return Err("Invalid Steam App ID.".into());
        }
        let state = app.state::<State>();
        let _guard = state
            .launch
            .try_lock()
            .map_err(|_| "A game is already loading.")?;
        let data = app_data(&app)?;
        let mut preferences = read_preferences(&data)?;
        let preference = preferences.entry(app_id).or_default();
        edit(&app, preference)?;
        let view = options(app_id, preference);
        write_preferences(&data, &preferences)?;
        Ok(view)
    })
    .await
    .map_err(|error| error.to_string())?
}

pub fn run(
    app: &AppHandle,
    game_id: &str,
    mode_override: Option<Mode>,
    progress: impl Fn(u8),
) -> Result<LaunchResult, LaunchError> {
    let Some(app_id) = parse_id(game_id)? else {
        if mode_override.is_some() {
            return Err("This game uses its own game client.".into());
        }
        let state = app.state::<State>();
        let target = state
            .launch_targets
            .lock()
            .map_err(|_| "The installed game list is unavailable.")?
            .get(game_id)
            .cloned()
            .ok_or("This game is no longer in the library. Refresh and try again.")?;
        progress(3);
        target
            .open()
            .map_err(|error| format!("The game client couldn’t open this installation. {error}"))?;
        return Ok(LaunchResult {
            account_id: None,
            installed: true,
            mode: None,
        });
    };
    // An explicit Native Steam request still works if a preference file is unreadable.
    let data = app_data(app)?;
    let preferences = read_preferences(&data);
    let preference = match (&preferences, mode_override) {
        (Ok(preferences), _) => preferences.get(&app_id),
        (Err(_), Some(Mode::NativeSteam)) => None,
        (Err(error), _) => return Err(LaunchError::fallback(error.clone())),
    };
    dispatch(
        launch_mode(preference, mode_override),
        || run_silent(app, app_id, &data, preference, &progress),
        || {
            if silent_running(app, app_id)?
                || preference
                    .and_then(|entry| entry.standalone.as_deref())
                    .is_some_and(platform::process_executable)
            {
                return Err(ACTIVE_GAME.into());
            }
            let steam = crate::detected()?;
            let cache = crate::read_cache(&crate::cache_path(app)?).unwrap_or_default();
            steam_launch::run(app, &steam, &cache, app_id, &progress).map_err(Into::into)
        },
    )
}

fn dispatch<T>(
    mode: Mode,
    silent: impl FnOnce() -> Result<T, LaunchError>,
    native: impl FnOnce() -> Result<T, LaunchError>,
) -> Result<T, LaunchError> {
    match mode {
        Mode::Silent => silent(),
        Mode::NativeSteam => native(),
    }
}

fn validate_runtime(setup: Setup, input: &Path) -> Result<PathBuf, String> {
    validate_runtime_at(setup, input, platform::Steam::detect().as_ref())
}

fn validate_runtime_at(
    setup: Setup,
    input: &Path,
    steam: Option<&platform::Steam>,
) -> Result<PathBuf, String> {
    let verify = || -> io::Result<PathBuf> {
        let path = dunce::canonicalize(input)?;
        if path.file_name() != Some(OsStr::new(setup.executable))
            || !fs::metadata(&path)?.is_file()
            || !outside_steam(&path, steam)
        {
            return Err(io::Error::other(
                "Choose the official standalone executable outside the Steam library.",
            ));
        }
        let directory = path
            .parent()
            .ok_or_else(|| io::Error::other("Invalid executable location."))?;
        for asset in ["lang/english.lng", "baseset/openttd.grf"] {
            if !directory.join(asset).is_file() {
                return Err(io::Error::other(
                    "Extract the full OpenTTD archive before selecting the executable.",
                ));
            }
        }
        require_no_plugins(directory)?;
        if cfg!(windows) {
            require_no_dlls(directory)?;
        }
        let mut file = File::open(&path)?;
        let mut digest = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        let hash: String = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if hash != setup.sha256 {
            return Err(io::Error::other(format!(
                "Select the executable from the official OpenTTD 15.3 {} archive.",
                setup.archive
            )));
        }
        Ok(path)
    };
    verify().map_err(|error| format!("The standalone build is unavailable. {error}"))
}

fn outside_steam(path: &Path, steam: Option<&platform::Steam>) -> bool {
    let steamapps = |path: &Path| {
        path.iter()
            .any(|part| part.eq_ignore_ascii_case("steamapps"))
    };
    !steamapps(path)
        && steam.is_none_or(|steam| {
            !path.starts_with(&steam.root)
                && !library::library_folders(&steam.root)
                    .into_iter()
                    .any(|folder| {
                        dunce::canonicalize(folder).is_ok_and(|folder| path.starts_with(folder))
                    })
        })
}

fn require_no_plugins(base: &Path) -> io::Result<()> {
    let empty = match fs::read_dir(base.join("social_integration")) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    if empty {
        Ok(())
    } else {
        Err(io::Error::other(
            "Use a standalone build and Silent profile without social integration plugins.",
        ))
    }
}

fn require_no_dlls(base: &Path) -> io::Result<()> {
    for entry in fs::read_dir(base)? {
        if entry?
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        {
            return Err(io::Error::other(
                "Use a clean extraction of the official standalone archive.",
            ));
        }
    }
    Ok(())
}

fn profile_dir(data: &Path, app_id: u32, steam: Option<&platform::Steam>) -> io::Result<PathBuf> {
    let directory = dunce::canonicalize(data)?
        .join("launch-profiles")
        .join(app_id.to_string());
    if !outside_steam(&directory, steam) {
        return Err(io::Error::other(
            "The Silent profile must be outside Steam’s library.",
        ));
    }
    for path in [directory.parent().expect("profile parent"), &directory] {
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        saves::require_kind(path, saves::SaveKind::Folder)?;
    }
    Ok(directory)
}

fn standalone_command(executable: &Path, profile: &Path) -> Command {
    let mut command = Command::new(executable);
    command
        .current_dir(profile)
        .arg("-X")
        .arg("-c")
        .arg("openttd.cfg")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if ["STEAM", "LD_", "DYLD_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            command.env_remove(key);
        }
    }
    #[cfg(windows)]
    if let Some(windows) = std::env::var_os("SystemRoot") {
        command.env("PATH", PathBuf::from(windows).join("System32"));
    }
    command
}

fn silent_running(app: &AppHandle, app_id: u32) -> Result<bool, String> {
    app.state::<Sessions>()
        .0
        .lock()
        .map(|running| running.contains(&app_id))
        .map_err(|_| "Game sessions are unavailable. Restart Game Relay and try again.".into())
}

fn conflict(
    app: &AppHandle,
    app_id: u32,
    setup: Setup,
    steam: Option<&platform::Steam>,
) -> Result<bool, String> {
    if silent_running(app, app_id)? || steam_launch::pending(app, app_id) {
        return Ok(true);
    }
    if let Some(steam) = steam {
        let manifest = library::manifest(&steam.root, app_id);
        let marked_running = steam.running_app() == Some(app_id)
            || manifest.as_ref().is_some_and(library::AppManifest::running);
        if (marked_running && steam.status().running)
            || steam.game_processes(
                &[app_id],
                manifest
                    .as_ref()
                    .and_then(|item| item.install_dir.as_deref()),
            )
        {
            return Ok(true);
        }
    }
    Ok(platform::process_named(setup.executable))
}

fn run_silent(
    app: &AppHandle,
    app_id: u32,
    data: &Path,
    preference: Option<&Preference>,
    progress: impl Fn(u8),
) -> Result<LaunchResult, LaunchError> {
    let setup = setup(app_id).ok_or_else(|| LaunchError::fallback(unsupported(app_id)))?;
    let steam = platform::Steam::detect();
    if conflict(app, app_id, setup, steam.as_ref())? {
        return Err(ACTIVE_GAME.into());
    }
    let executable = preference
        .and_then(|entry| entry.standalone.as_deref())
        .ok_or_else(|| {
            LaunchError::fallback(
                "Choose the official standalone build in Launch options to use Silent mode.",
            )
        })?;
    let executable =
        validate_runtime_at(setup, executable, steam.as_ref()).map_err(LaunchError::fallback)?;
    progress(2);
    let profile = profile_dir(data, app_id, steam.as_ref())
        .and_then(|profile| {
            if executable.starts_with(&profile) {
                return Err(io::Error::other(
                    "Choose a standalone installation and profile outside Steam’s library.",
                ));
            }
            saves::check_silent_restore(&profile.join("save"), data)?;
            saves::validate_plain_tree(&profile)?;
            require_no_plugins(&profile)?;
            require_no_plugins(&profile.join("content_download"))?;
            if cfg!(windows) {
                require_no_dlls(&profile)?;
            }
            Ok(profile)
        })
        .map_err(|error| {
            LaunchError::fallback(format!("Could not prepare the Silent profile. {error}"))
        })?;
    if platform::process_named(setup.executable) {
        return Err(ACTIVE_GAME.into());
    }
    let sessions = app.state::<Sessions>();
    let mut running = sessions
        .0
        .lock()
        .map_err(|_| "Game sessions are unavailable.")?;
    progress(3);
    let child = standalone_command(&executable, &profile)
        .spawn()
        .map_err(|error| {
            LaunchError::fallback(format!("Could not start the standalone game. {error}"))
        })?;
    running.insert(app_id);
    emit_session(app, app_id, true, None);
    monitor(app.clone(), app_id, child);
    Ok(LaunchResult {
        account_id: None,
        installed: true,
        mode: Some(Mode::Silent),
    })
}

fn emit_session(app: &AppHandle, app_id: u32, running: bool, error: Option<String>) {
    let _ = app.emit(
        "silent-session",
        SessionEvent {
            app_id,
            running,
            error,
        },
    );
}

fn exit_error(status: ExitStatus) -> Option<String> {
    (!status.success()).then(|| format!("The standalone game exited unexpectedly ({status})."))
}

fn monitor(app: AppHandle, app_id: u32, mut child: Child) {
    tauri::async_runtime::spawn(async move {
        let error = loop {
            match child.try_wait() {
                Ok(Some(status)) => break exit_error(status),
                Ok(None) => tokio::time::sleep(Duration::from_millis(500)).await,
                Err(error) => {
                    break Some(format!("Could not monitor the standalone game. {error}"))
                }
            }
        };
        if let Ok(mut running) = app.state::<Sessions>().0.lock() {
            running.remove(&app_id);
            emit_session(&app, app_id, false, error);
        }
    });
}

pub fn silent_vault_path(app: &AppHandle, data: &Path, app_id: u32) -> io::Result<PathBuf> {
    let setup = setup(app_id).ok_or_else(|| io::Error::other(unsupported(app_id)))?;
    let steam = platform::Steam::detect();
    // The managed folder is independent of Native Steam and its saves.
    if silent_running(app, app_id).map_err(io::Error::other)?
        || platform::process_named(setup.executable)
    {
        return Err(io::Error::other(ACTIVE_GAME));
    }
    let profile = profile_dir(data, app_id, steam.as_ref())?;
    let path = profile.join("save");
    match fs::create_dir(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    saves::require_kind(&path, saves::SaveKind::Folder)?;
    Ok(path)
}

pub const SILENT_SAVE_PROFILE: &str = "OpenTTD · Silent";

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SETUP: Setup = Setup {
        archive: "test",
        executable: "standalone.exe",
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };

    #[test]
    fn preferences_survive_restart_and_a_native_override_does_not_change_them() {
        let data = tempfile::tempdir().unwrap();
        assert_eq!(launch_mode(None, None), Mode::NativeSteam);

        let standalone = data.path().join(TEST_SETUP.executable);
        let preferences = BTreeMap::from([(
            OPENTTD,
            Preference {
                mode: Mode::Silent,
                standalone: Some(standalone.clone()),
            },
        )]);
        write_preferences(data.path(), &preferences).unwrap();
        let loaded = read_preferences(data.path()).unwrap();
        assert_eq!(loaded[&OPENTTD].standalone.as_ref(), Some(&standalone));
        assert_eq!(launch_mode(loaded.get(&OPENTTD), None), Mode::Silent);
        assert_eq!(
            launch_mode(loaded.get(&OPENTTD), Some(Mode::NativeSteam)),
            Mode::NativeSteam
        );
        assert_eq!(
            read_preferences(data.path()).unwrap()[&OPENTTD].mode,
            Mode::Silent
        );
    }

    #[test]
    fn compatible_binary_must_be_standalone_and_unmodified() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join(TEST_SETUP.executable);
        fs::write(&executable, b"abc").unwrap();
        assert!(validate_runtime_at(TEST_SETUP, &executable, None).is_err());
        for asset in ["lang/english.lng", "baseset/openttd.grf"] {
            let path = temp.path().join(asset);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"verified installation fixture").unwrap();
        }
        assert!(validate_runtime_at(TEST_SETUP, &executable, None).is_ok());

        let steam_install = temp.path().join("sTeAmApPs/common/OpenTTD");
        fs::create_dir_all(&steam_install).unwrap();
        let steam_binary = steam_install.join(TEST_SETUP.executable);
        fs::copy(&executable, &steam_binary).unwrap();
        assert!(validate_runtime_at(TEST_SETUP, &steam_binary, None).is_err());

        let plugins = temp.path().join("social_integration");
        fs::create_dir(&plugins).unwrap();
        fs::write(plugins.join("steam-plugin"), b"plugin").unwrap();
        assert!(validate_runtime_at(TEST_SETUP, &executable, None).is_err());
        fs::remove_dir_all(plugins).unwrap();

        fs::write(&executable, b"modified build").unwrap();
        assert!(validate_runtime_at(TEST_SETUP, &executable, None).is_err());
        assert!(setup(42).is_none());
    }

    #[test]
    fn silent_failure_requires_an_explicit_native_retry() {
        let error = dispatch(
            Mode::Silent,
            || Err::<(), _>(LaunchError::fallback("Missing standalone build")),
            || panic!("Silent failure must never launch Steam"),
        )
        .unwrap_err();
        assert!(error.native_fallback);

        let result = dispatch(
            Mode::NativeSteam,
            || panic!("An explicit Native Steam retry must only launch Steam"),
            || Ok("native request"),
        )
        .unwrap();
        assert_eq!(result, "native request");
    }

    #[cfg(unix)]
    #[test]
    fn silent_child_runs_with_its_own_profile_while_another_steam_account_is_active() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let steam = temp.path().join("Steam");
        fs::create_dir(&steam).unwrap();
        let login = steam.join("loginusers.vdf");
        fs::write(&login, b"Active account: other-user").unwrap();
        let game = temp.path().join("standalone");
        fs::write(&game, b"#!/bin/sh\nprintf '%s\\n' \"$@\" > arguments\nmkdir save\nprintf 'silent' > save/test.sav\n").unwrap();
        fs::set_permissions(&game, fs::Permissions::from_mode(0o700)).unwrap();
        let profile = profile_dir(temp.path(), OPENTTD, None).unwrap();
        let mut steam_session = Command::new("/bin/sleep").arg("20").spawn().unwrap();

        let result = dispatch(
            Mode::Silent,
            || Ok(standalone_command(&game, &profile).status()),
            || panic!("Native Steam must not switch the active account"),
        );
        let still_running = steam_session.try_wait().unwrap().is_none();
        let _ = steam_session.kill();
        let _ = steam_session.wait();

        assert!(still_running);
        assert!(exit_error(result.unwrap().unwrap()).is_none());
        assert_eq!(fs::read(login).unwrap(), b"Active account: other-user");
        assert_eq!(
            fs::read(profile.join("arguments")).unwrap(),
            b"-X\n-c\nopenttd.cfg\n"
        );
        assert_eq!(fs::read(profile.join("save/test.sav")).unwrap(), b"silent");
    }

    #[cfg(unix)]
    #[test]
    fn silent_profile_refuses_redirected_save_locations() {
        let temp = tempfile::tempdir().unwrap();
        let profile = profile_dir(temp.path(), OPENTTD, None).unwrap();
        std::os::unix::fs::symlink(temp.path(), profile.join("save")).unwrap();
        assert!(saves::validate_plain_tree(&profile).is_err());
    }
}
