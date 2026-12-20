#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_update;
mod artwork;
mod clients;
mod downloads;
mod launch_engine;
mod library;
mod platform;
mod saves;
mod steam_auth;
mod steam_launch;
mod vdf;

use library::{Cache, Snapshot};
use platform::Steam;
use serde::Serialize;
use std::{collections::BTreeMap, fs, io, path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

#[derive(Default)]
struct State {
    launch: Mutex<()>,
    cache: Mutex<()>,
    scan: Mutex<()>,
    launch_targets: Mutex<BTreeMap<String, clients::LaunchTarget>>,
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

fn ensure_account(app: &AppHandle, id: &str) -> Result<(), String> {
    if read_cache(&cache_path(app)?)?
        .relay_accounts
        .contains_key(id)
    {
        return Ok(());
    }
    let accounts = library::saved_accounts(&detected()?).map_err(|error| error.to_string())?;
    accounts
        .iter()
        .any(|account| account.id == id)
        .then_some(())
        .ok_or_else(|| "Sign in to this account in Game Relay or Steam first.".into())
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
        let cache = match cache_path(&app).and_then(|path| read_cache(&path)) {
            Ok(cache) => cache,
            Err(error) => {
                notices.push(error);
                Cache::default()
            }
        };
        let steam = Steam::detect();
        let mut snapshot = library::snapshot(steam.as_ref(), &cache);
        notices.extend(snapshot.notice.take());
        if let Some(steam) = steam {
            for game in &snapshot.games {
                if let Some(id) = game.app_id.filter(|_| game.download.is_some()) {
                    steam_launch::watch(&app, steam.clone(), id, steam_launch::Watch::Download);
                }
            }
        }
        let (installed, notice) = clients::installed();
        notices.extend(notice);
        snapshot.clients = clients::supported();
        snapshot
            .games
            .extend(installed.iter().map(library::Game::installed));
        if let Err(error) = launch_engine::populate(&app, &mut snapshot.games) {
            notices.push(error);
        }
        if let Err(error) = downloads::populate(&app, &mut snapshot.games) {
            notices.push(error);
        }
        snapshot.notice = (!notices.is_empty()).then(|| notices.join("\n"));
        let targets = installed
            .into_iter()
            .map(|game| (game.id, game.launch))
            .collect();
        *state
            .launch_targets
            .lock()
            .map_err(|_| "The installed game list is unavailable.")? = targets;
        artwork::populate(&app, &mut snapshot.games);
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
    ensure_account(&app, &account_id)?;
    let games = library::fetch_owned(&api_key, &account_id).await?;
    let ids: Vec<_> = games.iter().map(|game| game.appid).collect();
    let count = games.len();
    update_cache(&app, |cache| {
        cache.synced.insert(account_id, games);
    })?;
    artwork::enqueue(&app, ids);
    Ok(count)
}

#[tauri::command]
async fn import_games(app: AppHandle, account_id: String, input: String) -> Result<usize, String> {
    ensure_account(&app, &account_id)?;
    let games = library::parse_manual(&input)?;
    let ids: Vec<_> = games.iter().map(|game| game.appid).collect();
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
    artwork::enqueue(&app, ids);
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
            .foreground()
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
        "openttd" => "https://github.com/OpenTTD/OpenTTD/releases/tag/15.3",
        "support" => "https://gamerelay.taskhub.io.vn/support.html",
        _ => return Err("Unknown download or help page.".into()),
    };
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn launch_game(
    app: AppHandle,
    game_id: String,
    mode_override: Option<launch_engine::Mode>,
) -> Result<launch_engine::LaunchResult, launch_engine::LaunchError> {
    tauri::async_runtime::spawn_blocking(move || launch(&app, &game_id, mode_override))
        .await
        .map_err(|error| error.to_string())?
}

fn launch(
    app: &AppHandle,
    game_id: &str,
    mode_override: Option<launch_engine::Mode>,
) -> Result<launch_engine::LaunchResult, launch_engine::LaunchError> {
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
    launch_engine::run(app, game_id, mode_override, progress)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(State::default())
        .manage(app_update::State::default())
        .manage(artwork::State::default())
        .manage(steam_launch::State::default())
        .manage(steam_auth::State::default())
        .manage(downloads::State::default())
        .manage(launch_engine::Sessions::default())
        .manage(saves::State::default())
        .setup(|app| {
            saves::recover_on_startup(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            library_snapshot,
            sync_library,
            import_games,
            open_steam,
            open_steam_page,
            app_update::check_app_update,
            app_update::install_app_update,
            launch_game,
            steam_auth::begin_steam_auth,
            steam_auth::steam_auth_progress,
            steam_auth::submit_steam_guard,
            steam_auth::cancel_steam_auth,
            steam_auth::sync_steam_account,
            steam_auth::remove_steam_account,
            downloads::independent_status,
            downloads::check_independent_content,
            downloads::start_independent_download,
            downloads::stop_independent_download,
            downloads::open_independent_installation,
            launch_engine::launch_options,
            launch_engine::set_launch_mode,
            launch_engine::choose_standalone,
            saves::save_vault,
            saves::set_save_vault,
            saves::backup_save,
            saves::choose_restore_target,
            saves::restore_save
        ])
        .run(tauri::generate_context!())
        .expect("Could not start Game Relay");
}
