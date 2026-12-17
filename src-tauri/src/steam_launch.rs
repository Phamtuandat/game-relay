// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
use crate::{
    launch_engine::{LaunchResult, Mode},
    library::{self, AppManifest, Cache, Download},
    platform::{StartupPreference, Steam},
    vdf,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::{Duration, Instant, SystemTime},
};
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;

const LAUNCH_GRACE: Duration = Duration::from_secs(18);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
const SHUTDOWN_QUIET: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct State(Mutex<BTreeMap<u32, Registration>>);

struct Registration {
    ticket: Uuid,
    purpose: Watch,
}

#[derive(Clone, Copy)]
pub enum Watch {
    Play,
    Install,
    Download,
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct GameStatus {
    app_id: u32,
    installed: bool,
    download: Option<Download>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionPrompt {
    app_id: u32,
    opened_steam: bool,
}

pub fn run(
    app: &AppHandle,
    steam: &Steam,
    cache: &Cache,
    app_id: u32,
    progress: impl Fn(u8),
) -> Result<LaunchResult, String> {
    let status = steam.status();
    let accounts = library::saved_accounts(steam)
        .map_err(|error| format!("Could not read Steam’s saved accounts. {error}"))?;
    let current = library::current_account(&status, &accounts);
    let game = library::collect_games(Some(steam), &accounts, cache)
        .into_iter()
        .find(|game| game.app_id == Some(app_id))
        .ok_or("This game is no longer in the library. Refresh and try again.")?;
    let target = library::choose_account(&game, &accounts, current).ok_or(
        "Assign this game to a saved Steam account in Library settings, or sign in to Steam first.",
    )?;
    progress(1);

    with_account(
        current,
        target,
        status.running,
        || play_pending(app) || game_is_running(steam),
        |running| switch_account(app, steam, target, running, &progress),
        || {
            progress(3);
            steam
                .open_game(app_id, game.installed)
                .map_err(|error| format!("Steam couldn’t open {}. {error}", game.name))
        },
    )?;
    watch(
        app,
        steam.clone(),
        app_id,
        if game.installed {
            Watch::Play
        } else {
            Watch::Install
        },
    );
    Ok(LaunchResult {
        account_id: Some(target.id.clone()),
        installed: game.installed,
        mode: Some(Mode::NativeSteam),
    })
}

fn with_account(
    current: Option<&library::SavedAccount>,
    target: &library::SavedAccount,
    client_running: bool,
    game_running: impl FnOnce() -> bool,
    switch: impl FnOnce(bool) -> Result<(), String>,
    open: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if current.is_none_or(|active| active.id != target.id) {
        if !target.remembered {
            return Err(format!(
                "Sign in to {} in Steam and select Remember me, then try again.",
                target.name
            ));
        }
        if client_running && game_running() {
            return Err(
                "Close the game already running in Steam before switching accounts.".into(),
            );
        }
        switch(client_running)?;
    }
    open()
}

fn switch_account(
    app: &AppHandle,
    steam: &Steam,
    target: &library::SavedAccount,
    client_running: bool,
    progress: impl Fn(u8),
) -> Result<(), String> {
    if client_running {
        steam
            .stop()
            .map_err(|error| format!("Could not close Steam. {error}"))?;
    }
    wait_for_shutdown(steam)?;
    if let Ok(mut watchers) = app.state::<State>().0.lock() {
        watchers.retain(|_, registration| matches!(registration.purpose, Watch::Download));
    }
    let (preference, previous) = set_next_account(steam, target)?;
    progress(2);
    if let Err(error) = steam.start(true) {
        let status = steam.status();
        if !status.running && !status.helpers_running {
            let registry = preference.restore();
            let login = vdf::atomic_write(&steam.login_file(), previous.as_bytes());
            if let Err(restore_error) = registry.and(login) {
                return Err(format!("Steam couldn’t start ({error}). Steam’s previous sign-in selection couldn’t be fully restored ({restore_error})."));
            }
        }
        return Err(format!("Steam couldn’t start. {error}"));
    }
    if !wait_for_sign_in(steam, target) {
        let prompt = if steam.foreground().is_ok() {
            "Steam was opened so you can complete sign-in or Steam Guard."
        } else {
            "Open Steam to complete sign-in or Steam Guard."
        };
        return Err(format!(
            "Steam hasn’t confirmed the sign-in for {}. {prompt}",
            target.name
        ));
    }
    Ok(())
}

pub fn pending(app: &AppHandle, app_id: u32) -> bool {
    app.state::<State>().0.lock().map_or(true, |watchers| {
        watchers
            .get(&app_id)
            .is_some_and(|entry| matches!(entry.purpose, Watch::Play | Watch::Install))
    })
}

fn play_pending(app: &AppHandle) -> bool {
    app.state::<State>().0.lock().map_or(true, |watchers| {
        watchers
            .values()
            .any(|entry| matches!(entry.purpose, Watch::Play))
    })
}

fn game_is_running(steam: &Steam) -> bool {
    if steam.running_app().is_some() {
        return true;
    }
    let installed: Vec<_> = library::manifests(&steam.root).collect();
    installed.iter().any(AppManifest::running)
        || steam.game_processes(
            &installed.iter().map(|app| app.app_id).collect::<Vec<_>>(),
            installed
                .iter()
                .filter_map(|app| app.install_dir.as_deref()),
        )
}

fn wait_for_shutdown(steam: &Steam) -> Result<(), String> {
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    let mut previous = None;
    let mut quiet_since = Instant::now();
    while Instant::now() < deadline {
        let status = steam.status();
        let files = [
            file_state(&steam.login_file()),
            file_state(&steam.root.join("logs/cloud_log.txt")),
        ];
        let files = files
            .into_iter()
            .collect::<io::Result<Vec<_>>>()
            .map_err(|error| {
                format!("Could not check whether Steam has finished shutting down. {error}")
            })?;
        if status.running || status.helpers_running || previous.as_ref() != Some(&files) {
            quiet_since = Instant::now();
        } else if quiet_since.elapsed() >= SHUTDOWN_QUIET {
            return Ok(());
        }
        previous = Some(files);
        thread::sleep(Duration::from_millis(500));
    }
    let prompt = if steam.foreground().is_ok() {
        "Check Steam for any cloud sync prompt and try again."
    } else {
        "Open Steam to check for any cloud sync prompt and try again."
    };
    Err(format!("Steam or its helpers are still closing. {prompt}"))
}

fn file_state(path: &Path) -> io::Result<Option<(SystemTime, u64)>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some((metadata.modified()?, metadata.len()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn wait_for_sign_in(steam: &Steam, target: &library::SavedAccount) -> bool {
    let deadline = Instant::now() + LAUNCH_GRACE;
    loop {
        let status = steam.status();
        if status.running {
            if let Some(id) = status.active_user {
                if id == target.local_id {
                    return true;
                }
            } else if let Ok(saved) = library::saved_accounts(steam) {
                if library::current_account(&status, &saved).is_some_and(|account| {
                    account.id == target.id && account.timestamp > target.timestamp
                }) {
                    return true;
                }
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

pub fn watch(app: &AppHandle, steam: Steam, app_id: u32, purpose: Watch) {
    let state = app.state::<State>();
    let Ok(mut watchers) = state.0.lock() else {
        return;
    };
    if matches!(purpose, Watch::Download) && watchers.contains_key(&app_id) {
        return;
    }
    let ticket = Uuid::new_v4();
    watchers.insert(app_id, Registration { ticket, purpose });
    let app = app.clone();
    tauri::async_runtime::spawn(monitor(app, steam, app_id, purpose, ticket));
}

struct Observation {
    manifest: Option<AppManifest>,
    started: bool,
    client_closed: bool,
}

fn observe(
    steam: &Steam,
    path: Option<&Path>,
    app_id: u32,
    purpose: Watch,
    had_download: bool,
) -> Observation {
    let manifest = path
        .and_then(|path| AppManifest::read(path, app_id).ok())
        .or_else(|| library::manifest(&steam.root, app_id));
    let updating = manifest.as_ref().and_then(AppManifest::download).is_some()
        || (manifest.is_none() && had_download);
    let started = matches!(purpose, Watch::Play)
        && (manifest.as_ref().is_some_and(AppManifest::running)
            || (!updating
                && steam.game_started(
                    app_id,
                    manifest
                        .as_ref()
                        .and_then(|item| item.install_dir.as_deref()),
                )));
    Observation {
        manifest,
        started,
        client_closed: updating && !steam.status().running,
    }
}

async fn monitor(app: AppHandle, steam: Steam, app_id: u32, purpose: Watch, ticket: Uuid) {
    let state = app.state::<State>();
    let mut previous = None::<GameStatus>;
    let mut manifest_path = None::<PathBuf>;
    let mut idle_since = Some(Instant::now());
    let mut missing_polls = 0;

    loop {
        let path = manifest_path.clone();
        let client = steam.clone();
        let had_download = previous
            .as_ref()
            .is_some_and(|status| status.download.is_some());
        let observation = tauri::async_runtime::spawn_blocking(move || {
            observe(&client, path.as_deref(), app_id, purpose, had_download)
        })
        .await;
        let Ok(observation) = observation else {
            if let Ok(mut watchers) = state.0.lock() {
                if watchers
                    .get(&app_id)
                    .is_some_and(|entry| entry.ticket == ticket)
                {
                    watchers.remove(&app_id);
                }
            }
            return;
        };
        if let Some(manifest) = &observation.manifest {
            manifest_path = Some(manifest.path.clone());
            missing_polls = 0;
        } else {
            missing_polls += 1;
        }
        // Steam can replace the ACF file while we are reading it.
        let mut status = GameStatus {
            app_id,
            installed: observation
                .manifest
                .as_ref()
                .is_some_and(AppManifest::installed),
            download: observation
                .manifest
                .as_ref()
                .and_then(AppManifest::download),
        };
        if observation.manifest.is_none() && missing_polls <= 2 {
            if let Some(previous) = &previous {
                status = previous.clone();
            }
        }
        let updating = status.download.is_some();
        let finished = observation.started
            || (matches!(purpose, Watch::Install) && status.installed && !updating)
            || (matches!(purpose, Watch::Download)
                && !updating
                && (observation.manifest.is_some() || missing_polls > 2));
        let needs_attention =
            !finished && launch_timed_out(&mut idle_since, Instant::now(), updating);
        let client_closed = updating && observation.client_closed;

        {
            let Ok(mut watchers) = state.0.lock() else {
                return;
            };
            if watchers
                .get(&app_id)
                .is_none_or(|entry| entry.ticket != ticket)
            {
                return;
            }
            if client_closed {
                status.download = None;
            }
            if previous.as_ref() != Some(&status) {
                let _ = app.emit("steam-game-status", &status);
            }
            if finished || client_closed {
                watchers.remove(&app_id);
                return;
            }
            if needs_attention {
                let launch_state = app.state::<crate::State>();
                let launch_guard = launch_state.launch.try_lock();
                if let Ok(_guard) = launch_guard {
                    let opened_steam = steam.foreground().is_ok();
                    let _ = app.emit(
                        "steam-session-prompt",
                        SessionPrompt {
                            app_id,
                            opened_steam,
                        },
                    );
                    watchers.remove(&app_id);
                    return;
                }
            }
        }
        previous = Some(status);
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

fn launch_timed_out(idle_since: &mut Option<Instant>, now: Instant, updating: bool) -> bool {
    if updating {
        *idle_since = None;
        return false;
    }
    now.duration_since(*idle_since.get_or_insert(now)) >= LAUNCH_GRACE
}

fn set_next_account(
    steam: &Steam,
    target: &library::SavedAccount,
) -> Result<(StartupPreference, String), String> {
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
    let status = steam.status();
    if status.running || status.helpers_running {
        return Err("Steam reopened before the account could be switched. Try again.".into());
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn remembered_account(id: &str) -> library::SavedAccount {
        library::SavedAccount {
            id: id.into(),
            local_id: 1,
            username: id.into(),
            name: id.into(),
            remembered: true,
            timestamp: 0,
        }
    }

    #[test]
    fn native_switches_from_the_running_account_before_opening() {
        use std::cell::Cell;
        let active = remembered_account("active");
        let owner = remembered_account("owner");
        let signed_in = Cell::new(false);
        with_account(
            Some(&active),
            &owner,
            true,
            || false,
            |running| {
                assert!(running);
                signed_in.set(true);
                Ok(())
            },
            || {
                assert!(signed_in.get());
                Ok(())
            },
        )
        .unwrap();
    }

    #[test]
    fn native_preserves_an_active_game_and_uses_the_matching_account() {
        let active = remembered_account("active");
        let owner = remembered_account("owner");
        let refused = with_account(
            Some(&active),
            &owner,
            true,
            || true,
            |_| panic!("An active game must block the switch"),
            || panic!("Steam must not open the requested game on the wrong account"),
        );
        assert!(refused.is_err());
        with_account(
            Some(&active),
            &active,
            true,
            || panic!("The active account can launch directly"),
            |_| panic!("A matching account does not need a switch"),
            || Ok(()),
        )
        .unwrap();
    }

    #[test]
    fn native_does_not_open_the_game_when_sign_in_fails() {
        let active = remembered_account("active");
        let owner = remembered_account("owner");
        let result = with_account(
            Some(&active),
            &owner,
            true,
            || false,
            |_| Err("Steam Guard needs attention.".into()),
            || panic!("Wait for a confirmed account before launching or installing"),
        );
        assert_eq!(result.unwrap_err(), "Steam Guard needs attention.");
    }

    #[test]
    fn gives_the_game_a_full_launch_window_after_an_update() {
        let start = Instant::now();
        let mut idle = Some(start);
        assert!(!launch_timed_out(
            &mut idle,
            start + Duration::from_secs(17),
            false
        ));
        assert!(launch_timed_out(
            &mut idle,
            start + Duration::from_secs(18),
            false
        ));

        let update_finished = start + Duration::from_secs(300);
        assert!(!launch_timed_out(
            &mut idle,
            start + Duration::from_secs(19),
            true
        ));
        assert!(!launch_timed_out(&mut idle, update_finished, true));
        assert!(!launch_timed_out(&mut idle, update_finished, false));
        assert!(!launch_timed_out(
            &mut idle,
            update_finished + Duration::from_secs(17),
            false
        ));
        assert!(launch_timed_out(
            &mut idle,
            update_finished + Duration::from_secs(18),
            false
        ));
    }
}
