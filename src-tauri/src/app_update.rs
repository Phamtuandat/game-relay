use serde::Serialize;
use std::time::Duration;
use tauri::{ipc::Channel, AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

#[derive(Default)]
pub(crate) struct State(Mutex<Option<Update>>);

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Availability {
    Managed,
    Current,
    Available { version: String },
}

fn standalone_updates_supported() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::{
            Foundation::APPMODEL_ERROR_NO_PACKAGE,
            Storage::Packaging::Appx::GetCurrentPackageFullName,
        };

        let mut length = 0;
        // A null output buffer is valid for this identity query.
        unsafe { GetCurrentPackageFullName(&mut length, None) == APPMODEL_ERROR_NO_PACKAGE }
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

#[tauri::command]
pub(crate) async fn check_app_update(
    app: AppHandle,
    state: tauri::State<'_, State>,
) -> Result<Availability, String> {
    if !standalone_updates_supported() {
        return Ok(Availability::Managed);
    }

    let mut candidate = state
        .0
        .try_lock()
        .map_err(|_| "An update is already in progress.")?;
    *candidate = None;
    let update = app
        .updater_builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|error| error.to_string())?
        .check()
        .await
        .map_err(|error| format!("Could not check for Game Relay updates. {error}"))?;
    let Some(mut update) = update else {
        return Ok(Availability::Current);
    };
    let version = update.version.clone();
    update.timeout = Some(Duration::from_secs(900));
    *candidate = Some(update);
    Ok(Availability::Available { version })
}

fn ensure_idle(app: &AppHandle) -> Result<(), String> {
    if app.state::<crate::downloads::State>().is_busy() {
        return Err("Pause active independent downloads before installing the update.".into());
    }
    if app.state::<crate::launch_engine::Sessions>().is_active() {
        return Err(
            "Close standalone games launched by Game Relay before installing the update.".into(),
        );
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn install_app_update(
    app: AppHandle,
    state: tauri::State<'_, State>,
    version: String,
    progress: Channel<u8>,
) -> Result<(), String> {
    if !standalone_updates_supported() {
        return Err("Use your installation channel to update Game Relay.".into());
    }
    let candidate = state
        .0
        .try_lock()
        .map_err(|_| "An update is already in progress.")?;
    let update = candidate
        .as_ref()
        .filter(|update| update.version == version)
        .ok_or("Check for updates again before installing.")?;
    ensure_idle(&app)?;

    let mut received = 0u64;
    let mut last = 0;
    let bytes = update
        .download(
            |chunk, total| {
                received = received.saturating_add(chunk as u64);
                if let Some(total) = total.filter(|&total| total > 0) {
                    let percent = (received.saturating_mul(100) / total).min(99) as u8;
                    if percent > last {
                        last = percent;
                        let _ = progress.send(percent);
                    }
                }
            },
            || {},
        )
        .await
        .map_err(|error| format!("Could not download or verify the update. {error}"))?;

    let main_state = app.state::<crate::State>();
    let _launch = main_state
        .launch
        .try_lock()
        .map_err(|_| "Wait for the current game to finish launching.")?;
    ensure_idle(&app)?;
    let _ = progress.send(100);
    update
        .install(bytes)
        .map_err(|error| format!("Could not install the update. {error}"))?;
    app.request_restart();
    Ok(())
}
