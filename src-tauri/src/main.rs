#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clients;
mod library;
mod platform;
mod vdf;

use library::{Cache, Snapshot};
use platform::Steam;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs, io,
    path::PathBuf,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

#[derive(Default)]
struct State {
    launch: Mutex<()>,
    cache: Mutex<()>,
    scan: Mutex<()>,
    launch_targets: Mutex<BTreeMap<String, clients::LaunchTarget>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LaunchResult {
    account_id: Option<String>,
    installed: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    game_id: String,
    stage: u8,
}

fn cache_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("libraries.json"))
        .map_err(|error| error.to_string())
}

fn read_cache(path: &PathBuf) -> Result<Cache, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "The saved Game Relay libraries couldn’t be read.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Cache::default()),
        Err(error) => Err(format!(
            "Could not read Game Relay’s saved libraries. {error}"
        )),
    }
}

fn update_cache(app: &AppHandle, update: impl FnOnce(&mut Cache)) -> Result<(), String> {
    let state = app.state::<State>();
    let _guard = state
        .cache
        .lock()
        .map_err(|_| "The library is unavailable. Restart Game Relay and try again.")?;
    let path = cache_path(app)?;
    let mut cache = read_cache(&path)?;
    update(&mut cache);
    let bytes = serde_json::to_vec(&cache).map_err(|error| error.to_string())?;
    fs::create_dir_all(path.parent().ok_or("Missing Game Relay data directory.")?)
        .and_then(|_| vdf::atomic_write(&path, &bytes))
        .map_err(|error| format!("Could not save Game Relay’s libraries. {error}"))
}

fn detected() -> Result<Steam, String> {
    Steam::detect().ok_or_else(|| "Game Relay couldn’t find the Steam desktop app.".into())
}

fn ensure_account(id: &str) -> Result<(), String> {
    let accounts = library::saved_accounts(&detected()?).map_err(|error| error.to_string())?;
    accounts
        .iter()
        .any(|account| account.id == id)
        .then_some(())
        .ok_or_else(|| "Steam no longer remembers that account on this computer.".into())
}

#[tauri::command]
async fn library_snapshot(app: AppHandle) -> Result<Snapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<State>();
        let _guard = state
            .scan
            .lock()
            .map_err(|_| "The library scan is unavailable.")?;
        let mut notices = Vec::new();
        let mut snapshot = if let Some(steam) = Steam::detect() {
            let cache = match cache_path(&app).and_then(|path| read_cache(&path)) {
                Ok(cache) => cache,
                Err(error) => {
                    notices.push(error);
                    Cache::default()
                }
            };
            match library::snapshot(&steam, &cache) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    notices.push(error);
                    Snapshot {
                        steam_found: true,
                        ..Snapshot::default()
                    }
                }
            }
        } else {
            Snapshot::default()
        };
        let (installed, notice) = clients::installed();
        notices.extend(notice);
        snapshot.clients = clients::supported();
        snapshot
            .games
            .extend(installed.iter().map(library::Game::installed));
        snapshot.notice = (!notices.is_empty()).then(|| notices.join("\n"));
        let targets = installed
            .into_iter()
            .map(|game| (game.id, game.launch))
            .collect();
        *state
            .launch_targets
            .lock()
            .map_err(|_| "The installed game list is unavailable.")? = targets;
        Ok(snapshot)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn sync_library(
    app: AppHandle,
    account_id: String,
    api_key: String,
) -> Result<usize, String> {
    ensure_account(&account_id)?;
    let games = library::fetch_owned(&api_key, &account_id).await?;
    let count = games.len();
    update_cache(&app, |cache| {
        cache.synced.insert(account_id, games);
    })?;
    Ok(count)
}

#[tauri::command]
async fn import_games(app: AppHandle, account_id: String, input: String) -> Result<usize, String> {
    ensure_account(&account_id)?;
    let games = library::parse_manual(&input)?;
    let count = games.len();
    update_cache(&app, |cache| {
        let previous = cache.manual.entry(account_id).or_default();
        for game in games {
            match previous.iter_mut().find(|entry| entry.appid == game.appid) {
                Some(entry) if !game.name.is_empty() => *entry = game,
                None => previous.push(game),
                _ => {}
            }
        }
    })?;
    Ok(count)
}

#[tauri::command]
async fn open_steam(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<State>();
        let _guard = state
            .launch
            .try_lock()
            .map_err(|_| "A game is already loading.")?;
        detected()?
            .start(false)
            .map_err(|error| format!("Could not open Steam. {error}"))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn open_steam_page(app: AppHandle, page: &str) -> Result<(), String> {
    let url = match page {
        "api-key" => "https://steamcommunity.com/dev/apikey",
        "download" => "https://store.steampowered.com/about/",
        _ => return Err("Unknown Steam page.".into()),
    };
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn launch_game(app: AppHandle, game_id: String) -> Result<LaunchResult, String> {
    tauri::async_runtime::spawn_blocking(move || launch(&app, &game_id))
        .await
        .map_err(|error| error.to_string())?
}

fn launch(app: &AppHandle, game_id: &str) -> Result<LaunchResult, String> {
    let state = app.state::<State>();
    let _guard = state
        .launch
        .try_lock()
        .map_err(|_| "A game is already loading.")?;
    let progress = |stage| {
        let _ = app.emit(
            "launch-progress",
            Progress {
                game_id: game_id.to_owned(),
                stage,
            },
        );
    };
    if let Some(id) = game_id.strip_prefix("steam:") {
        let app_id = id
            .parse::<u32>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or("Invalid Steam App ID.")?;
        let steam = detected()?;
        let cache = read_cache(&cache_path(app)?).unwrap_or_default();
        return run_game(&steam, &cache, app_id, progress);
    }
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
    Ok(LaunchResult {
        account_id: None,
        installed: true,
    })
}

fn run_game(
    steam: &Steam,
    cache: &Cache,
    app_id: u32,
    progress: impl Fn(u8),
) -> Result<LaunchResult, String> {
    let status = steam.status();
    let accounts = library::saved_accounts(steam)
        .map_err(|error| format!("Could not read Steam’s saved accounts. {error}"))?;
    let current = library::current_account(&status, &accounts);
    let game = library::collect_games(steam, &accounts, cache)
        .into_iter()
        .find(|game| game.app_id == Some(app_id))
        .ok_or("This game is no longer in the library. Refresh and try again.")?;
    let target = library::choose_account(&game, &accounts, current).ok_or(
        "Assign this game to a saved Steam account in Library settings, or sign in to Steam first.",
    )?;
    progress(1);

    if current.is_none_or(|active| active.id != target.id) {
        if !target.remembered {
            return Err(format!(
                "Sign in to {} in Steam and select Remember me, then try again.",
                target.name
            ));
        }
        if status.running {
            if steam.game_running() {
                return Err("Close the game already running in Steam before launching from another account.".into());
            }
            steam
                .stop()
                .map_err(|error| format!("Could not close Steam. {error}"))?;
            if !wait_for(Duration::from_secs(18), || !steam.status().running) {
                return Err(
                    "Steam is still open. Close any running game or Steam prompt and try again."
                        .into(),
                );
            }
        }
        let (before, login_backup) = set_next_account(steam, target)?;
        progress(2);
        if let Err(error) = steam.start(true) {
            if !steam.status().running {
                let restored = before.restore().and(vdf::atomic_write(
                    &steam.login_file(),
                    login_backup.as_bytes(),
                ));
                if let Err(restore_error) = restored {
                    return Err(format!("Steam couldn’t start ({error}). Steam’s previous sign-in selection couldn’t be fully restored ({restore_error})."));
                }
            }
            return Err(format!("Steam couldn’t start. {error}"));
        }
        let signed_in = wait_for(Duration::from_secs(45), || {
            let status = steam.status();
            if !status.running {
                return false;
            }
            if let Some(id) = status.active_user {
                return id == target.local_id;
            }
            #[cfg(target_os = "macos")]
            if let Ok(saved) = library::saved_accounts(steam) {
                return library::current_account(&status, &saved).is_some_and(|account| {
                    account.id == target.id && account.timestamp > target.timestamp
                });
            }
            false
        });
        if !signed_in {
            return Err(format!("Steam hasn’t confirmed the sign-in for {}. Open Steam to complete any sign-in or Steam Guard prompt, then try again.", target.name));
        }
    }
    progress(3);
    steam
        .open_game(app_id, game.installed)
        .map_err(|error| format!("Steam couldn’t open {}. {error}", game.name))?;
    Ok(LaunchResult {
        account_id: Some(target.id.clone()),
        installed: game.installed,
    })
}

fn set_next_account(
    steam: &Steam,
    target: &library::SavedAccount,
) -> Result<(platform::StartupPreference, String), String> {
    let path = steam.login_file();
    let source = fs::read_to_string(&path)
        .map_err(|error| format!("Could not read Steam’s sign-in settings. {error}"))?;
    let fields = vdf::parse(&source)?;
    let users = vdf::object(&fields, &["users"]).ok_or("Steam has no saved accounts.")?;
    let current_target =
        vdf::object(users, &[&target.id]).ok_or("Steam no longer remembers this account.")?;
    if vdf::text(current_target, "AccountName") != Some(target.username.as_str()) {
        return Err("Steam’s saved account changed. Refresh the library and try again.".into());
    }
    let mut updated = source.clone();
    for user in users
        .iter()
        .filter(|user| user.key.parse::<u64>().is_ok() && user.object().is_some())
    {
        let selected = user.key == target.id;
        updated = vdf::set(
            &updated,
            &["users", &user.key, "MostRecent"],
            if selected { "1" } else { "0" },
        )?;
        if selected {
            updated = vdf::set(&updated, &["users", &user.key, "AllowAutoLogin"], "1")?;
        }
    }
    let preference = steam
        .prepare_autologin(&target.username)
        .map_err(|error| format!("Could not access Steam’s startup settings. {error}"))?;
    vdf::atomic_write(&path, updated.as_bytes())
        .map_err(|error| format!("Could not save Steam’s sign-in settings. {error}"))?;
    if let Err(error) = preference.apply() {
        if let Err(restore) = vdf::atomic_write(&path, source.as_bytes()) {
            return Err(format!("Could not set Steam’s startup account ({error}) or restore its sign-in selection ({restore})."));
        }
        return Err(format!("Could not set Steam’s startup account. {error}"));
    }
    Ok((preference, source))
}

fn wait_for(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .manage(State::default())
        .invoke_handler(tauri::generate_handler![
            library_snapshot,
            sync_library,
            import_games,
            open_steam,
            open_steam_page,
            launch_game
        ])
        .run(tauri::generate_context!())
        .expect("Could not start Game Relay");
}
