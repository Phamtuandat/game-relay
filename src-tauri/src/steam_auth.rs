// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
use crate::{library, read_cache, update_cache};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex},
};
use tauri::{path::BaseDirectory, AppHandle, Manager};
use uuid::Uuid;
use zeroize::Zeroizing;

const SERVICE: &str = "com.relaygames.steamrelay.steam-auth";
const PIPE_ERROR: &str = "Game Relay lost contact with the Steam sign-in service.";
const STORE_ERROR: &str =
    "Could not access the operating system’s credential store. Unlock it and try again.";

#[derive(Default)]
pub struct State {
    attempt: Mutex<Option<Attempt>>,
    accounts: Mutex<BTreeSet<String>>,
}

struct Attempt {
    id: Uuid,
    progress: Progress,
    input: ChildStdin,
    child: Arc<Mutex<Child>>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Progress {
    Connecting,
    Qr { url: String },
    MobileConfirmation,
    DeviceCode { incorrect: bool },
    EmailCode { incorrect: bool },
    SignedIn,
    Error { message: String },
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Reply {
    Qr {
        url: String,
    },
    MobileConfirmation,
    DeviceCode {
        incorrect: bool,
    },
    EmailCode {
        incorrect: bool,
    },
    Authenticated {
        id: String,
        account_name: String,
        refresh_token: String,
    },
    Renewed {
        refresh_token: String,
    },
    ContentPlan {
        plan: crate::downloads::Plan,
    },
    ContentProgress {
        bytes: u64,
        total: u64,
    },
    ContentReady {
        payload: String,
    },
    Library {
        games: Vec<library::ImportedGame>,
    },
    Error {
        code: String,
        #[serde(default)]
        restoring: bool,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    action: &'static str,
    prefer_code: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<&'a str>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    content: Option<ContentRequest<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContentRequest<'a> {
    pub app_id: u32,
    pub work: Option<&'a std::path::Path>,
    pub previous: Option<&'a std::path::Path>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Method {
    Qr,
    Credentials,
}

type Pipe = BufReader<ChildStdout>;

fn executable(app: &AppHandle) -> Result<PathBuf, String> {
    let os = match std::env::consts::OS {
        "macos" => "osx",
        "windows" => "win",
        "linux" => "linux",
        _ => return Err("Steam sign-in is unavailable on this platform.".into()),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return Err("Steam sign-in is unavailable on this platform.".into()),
    };
    app.path()
        .resolve(
            format!(
                "auth-bin/{os}-{arch}/GameRelay.SteamAuth{}",
                std::env::consts::EXE_SUFFIX
            ),
            BaseDirectory::Resource,
        )
        .map_err(|_| "Could not locate the Steam sign-in service.".into())
}

fn spawn(app: &AppHandle, request: &Request<'_>) -> Result<(Child, ChildStdin, Pipe), String> {
    let executable = executable(app)?;
    let mut command = Command::new(&executable);
    command
        .current_dir(executable.parent().ok_or(PIPE_ERROR)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (key, _) in std::env::vars_os() {
        let uppercase = key.to_string_lossy().to_ascii_uppercase();
        if [
            "STEAM",
            "LD_",
            "DYLD_",
            "DOTNET_",
            "COMPLUS_",
            "CORECLR_",
            "COREHOST_",
            "COR_",
        ]
        .iter()
        .any(|prefix| uppercase.starts_with(prefix))
        {
            command.env_remove(key);
        }
    }
    command
        .env("DOTNET_EnableDiagnostics", "0")
        .env("DOTNET_DbgEnableMiniDump", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .spawn()
        .map_err(|_| "Could not start the bundled Steam sign-in service.")?;
    let mut input = child.stdin.take().ok_or(PIPE_ERROR)?;
    let output = child.stdout.take().ok_or(PIPE_ERROR)?;
    if serde_json::to_writer(&mut input, request).is_err()
        || input.write_all(b"\n").and_then(|_| input.flush()).is_err()
    {
        stop(&mut child);
        return Err(PIPE_ERROR.into());
    }
    Ok((child, input, BufReader::new(output)))
}

pub(crate) fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn read_reply(pipe: &mut Pipe) -> Result<Reply, String> {
    let mut line = Zeroizing::new(String::new());
    if pipe
        .take(16 * 1024 * 1024)
        .read_line(&mut line)
        .map_err(|_| PIPE_ERROR)?
        == 0
    {
        return Err(PIPE_ERROR.into());
    }
    serde_json::from_str(&line).map_err(|_| PIPE_ERROR.into())
}

fn error_message(code: &str, restoring: bool) -> &'static str {
    if restoring && needs_login(code) {
        return "Steam ended this Game Relay session. Sign in again to sync its library.";
    }
    match code {
        "InvalidPassword" | "AccountNotFound" => "Steam rejected the account name or password.",
        "RateLimitExceeded" | "LimitExceeded" | "AccountLoginDeniedThrottle" => {
            "Steam is limiting sign-in requests. Try again later."
        }
        "Timeout" | "NoConnection" | "ServiceUnavailable" | "TryAnotherCM" => {
            "Steam timed out or was unavailable. Try again."
        }
        "UnsupportedGuard" | "AccountLogonDenied" => {
            "Steam requested a different Steam Guard method. Try QR sign-in."
        }
        "AccessDenied" => "Steam denied this request.",
        _ => "Steam could not complete this request. Try again.",
    }
}

fn needs_login(code: &str) -> bool {
    matches!(
        code,
        "InvalidPassword"
            | "InvalidParam"
            | "Expired"
            | "AccessDenied"
            | "Revoked"
            | "AccountLogonDenied"
            | "InvalidLoginAuthCode"
            | "AccountLoginDeniedNeedTwoFactor"
    )
}

fn credential(id: &str) -> Result<keyring::Entry, String> {
    if !valid_id(id) {
        return Err("Invalid Steam Account ID.".into());
    }
    keyring::Entry::new(SERVICE, id).map_err(|_| STORE_ERROR.into())
}

fn valid_id(id: &str) -> bool {
    id.parse::<u64>().is_ok_and(|number| {
        (1..=u32::MAX.into()).contains(&number.saturating_sub(library::STEAM_ID_BASE))
            && number.to_string() == id
    })
}

fn load_secret(entry: &keyring::Entry) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    match entry.get_secret() {
        Ok(token) => Ok(Some(Zeroizing::new(token))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(STORE_ERROR.into()),
    }
}

fn delete_secret(entry: &keyring::Entry) -> Result<(), String> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(STORE_ERROR.into()),
    }
}

fn restore_secret(entry: &keyring::Entry, previous: Option<&[u8]>) {
    if let Some(token) = previous {
        let _ = entry.set_secret(token);
    } else {
        let _ = delete_secret(entry);
    }
}

#[tauri::command]
pub async fn begin_steam_auth(
    app: AppHandle,
    method: Method,
    account_name: Option<String>,
    password: Option<String>,
    prefer_code: Option<bool>,
) -> Result<Uuid, String> {
    let password = password.map(Zeroizing::new);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<State>();
        let mut attempt = state.attempt.lock().map_err(|_| PIPE_ERROR)?;
        if attempt.as_ref().is_some_and(|item| {
            !matches!(&item.progress, Progress::SignedIn | Progress::Error { .. })
        }) {
            return Err("A Steam sign-in is already in progress.".into());
        }

        let username = account_name.as_deref().map(str::trim);
        let secret = password.as_deref().map(String::as_str);
        let request = match method {
            Method::Qr => Request {
                action: "qr",
                prefer_code: false,
                id: None,
                account_name: None,
                password: None,
                refresh_token: None,
                content: None,
            },
            Method::Credentials => {
                if username.is_none_or(|name| name.is_empty() || name.len() > 128)
                    || secret.is_none_or(|secret| secret.is_empty() || secret.len() > 256)
                {
                    return Err("Enter your Steam account name and password.".into());
                }
                Request {
                    action: "credentials",
                    prefer_code: prefer_code.unwrap_or(false),
                    id: None,
                    account_name: username,
                    password: secret,
                    refresh_token: None,
                    content: None,
                }
            }
        };
        let (child, input, output) = spawn(&app, &request)?;
        let child = Arc::new(Mutex::new(child));
        let id = Uuid::new_v4();
        *attempt = Some(Attempt {
            id,
            progress: Progress::Connecting,
            input,
            child: child.clone(),
        });
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            watch_login(&app, id, output);
            if let Ok(mut child) = child.lock() {
                stop(&mut child);
            }
        });
        Ok(id)
    })
    .await
    .map_err(|_| PIPE_ERROR)?
}

fn watch_login(app: &AppHandle, id: Uuid, mut output: Pipe) {
    let state = app.state::<State>();
    loop {
        let reply = read_reply(&mut output);
        let Ok(mut locked) = state.attempt.lock() else {
            return;
        };
        let Some(attempt) = locked.as_mut().filter(|attempt| attempt.id == id) else {
            return;
        };
        attempt.progress = match reply {
            Ok(Reply::Qr { url }) if url.starts_with("https://s.team/q/") && url.len() <= 512 => {
                Progress::Qr { url }
            }
            Ok(Reply::MobileConfirmation) => Progress::MobileConfirmation,
            Ok(Reply::DeviceCode { incorrect }) => Progress::DeviceCode { incorrect },
            Ok(Reply::EmailCode { incorrect }) => Progress::EmailCode { incorrect },
            Ok(Reply::Authenticated {
                id,
                account_name,
                refresh_token,
            }) => {
                let token = Zeroizing::new(refresh_token);
                match save_account(app, id, account_name, &token) {
                    Ok(()) => Progress::SignedIn,
                    Err(message) => Progress::Error { message },
                }
            }
            Ok(Reply::Error { code, .. }) => Progress::Error {
                message: error_message(&code, false).into(),
            },
            _ => Progress::Error {
                message: PIPE_ERROR.into(),
            },
        };
        if matches!(
            attempt.progress,
            Progress::SignedIn | Progress::Error { .. }
        ) {
            return;
        }
    }
}

fn save_account(app: &AppHandle, id: String, name: String, token: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 128 || token.is_empty() || token.len() > 2048 {
        return Err(PIPE_ERROR.into());
    }
    let _account = AccountOperation::acquire(app, &id)?;
    let entry = credential(&id)?;
    let previous = load_secret(&entry)?;
    entry
        .set_secret(token.as_bytes())
        .map_err(|_| STORE_ERROR)?;
    let saved = update_cache(app, |cache| {
        cache.relay_accounts.insert(
            id,
            library::RelayAccount {
                name,
                needs_login: false,
            },
        );
    });
    if saved.is_err() {
        restore_secret(&entry, previous.as_deref().map(Vec::as_slice));
    }
    saved
}

#[tauri::command]
pub async fn steam_auth_progress(app: AppHandle, attempt_id: Uuid) -> Result<Progress, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<State>();
        let attempts = state.attempt.lock().map_err(|_| PIPE_ERROR)?;
        attempts
            .as_ref()
            .filter(|attempt| attempt.id == attempt_id)
            .map(|attempt| attempt.progress.clone())
            .ok_or_else(|| "This sign-in attempt has ended.".into())
    })
    .await
    .map_err(|_| PIPE_ERROR)?
}

#[tauri::command]
pub fn submit_steam_guard(app: AppHandle, attempt_id: Uuid, code: String) -> Result<(), String> {
    let code = Zeroizing::new(code);
    let code = code.trim();
    if !(4..=10).contains(&code.len()) || !code.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err("Enter the Steam Guard code from the app or email.".into());
    }
    let state = app.state::<State>();
    let mut attempts = state.attempt.lock().map_err(|_| PIPE_ERROR)?;
    let attempt = attempts
        .as_mut()
        .filter(|attempt| attempt.id == attempt_id)
        .ok_or(PIPE_ERROR)?;
    if !matches!(
        &attempt.progress,
        Progress::DeviceCode { .. } | Progress::EmailCode { .. }
    ) {
        return Err("Steam is not waiting for a code.".into());
    }
    writeln!(attempt.input, "{code}")
        .and_then(|_| attempt.input.flush())
        .map_err(|_| PIPE_ERROR)?;
    attempt.progress = Progress::Connecting;
    Ok(())
}

#[tauri::command]
pub fn cancel_steam_auth(app: AppHandle, attempt_id: Uuid) -> Result<(), String> {
    let state = app.state::<State>();
    let mut attempts = state.attempt.lock().map_err(|_| PIPE_ERROR)?;
    if attempts
        .as_ref()
        .is_some_and(|attempt| attempt.id == attempt_id)
    {
        if let Some(attempt) = attempts.take() {
            if let Ok(mut child) = attempt.child.lock() {
                stop(&mut child);
            }
        }
    }
    Ok(())
}

struct AccountOperation {
    app: AppHandle,
    id: String,
}

impl AccountOperation {
    fn acquire(app: &AppHandle, id: &str) -> Result<Self, String> {
        let state = app.state::<State>();
        let mut accounts = state.accounts.lock().map_err(|_| STORE_ERROR)?;
        if !accounts.insert(id.to_owned()) {
            return Err("This Steam account is busy. Pause its download or finish its current request and try again.".into());
        }
        Ok(Self {
            app: app.clone(),
            id: id.to_owned(),
        })
    }
}

impl Drop for AccountOperation {
    fn drop(&mut self) {
        if let Ok(mut accounts) = self.app.state::<State>().accounts.lock() {
            accounts.remove(&self.id);
        }
    }
}

pub(crate) struct Session {
    account: AccountOperation,
    entry: keyring::Entry,
    pub child: Arc<Mutex<Child>>,
    _input: ChildStdin,
    output: Pipe,
}

pub(crate) fn connect_account(
    app: &AppHandle,
    id: &str,
    action: &'static str,
    content: Option<ContentRequest<'_>>,
) -> Result<Session, String> {
    let operation = AccountOperation::acquire(app, id)?;
    let cache = read_cache(&crate::cache_path(app)?)?;
    let account = cache
        .relay_accounts
        .get(id)
        .ok_or("Sign in to this account in Game Relay first.")?;
    let entry = credential(id)?;
    let Some(token) = load_secret(&entry)? else {
        mark_signed_out(app, id)?;
        return Err("Sign in to this Steam account again.".into());
    };
    let (child, input, output) = spawn(
        app,
        &Request {
            action,
            prefer_code: false,
            id: Some(id),
            account_name: Some(&account.name),
            password: None,
            refresh_token: Some(std::str::from_utf8(&token).map_err(|_| STORE_ERROR)?),
            content,
        },
    )?;
    Ok(Session {
        account: operation,
        entry,
        child: Arc::new(Mutex::new(child)),
        _input: input,
        output,
    })
}

impl Session {
    pub(crate) fn next(&mut self) -> Result<Reply, String> {
        loop {
            match read_reply(&mut self.output)? {
                Reply::Renewed { refresh_token } => {
                    let token = Zeroizing::new(refresh_token);
                    if token.is_empty() || token.len() > 2048 {
                        return Err(PIPE_ERROR.into());
                    }
                    self.entry
                        .set_secret(token.as_bytes())
                        .map_err(|_| STORE_ERROR)?;
                }
                Reply::Error { code, restoring } => {
                    if restoring && needs_login(&code) {
                        mark_signed_out(&self.account.app, &self.account.id)?;
                    }
                    return Err(crate::downloads::error_message(&code)
                        .unwrap_or_else(|| error_message(&code, restoring))
                        .into());
                }
                reply => return Ok(reply),
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            stop(&mut child);
        }
    }
}

#[tauri::command]
pub async fn sync_steam_account(app: AppHandle, account_id: String) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut session = connect_account(&app, &account_id, "sync", None)?;
        let Reply::Library { mut games } = session.next()? else {
            return Err(PIPE_ERROR.into());
        };
        games.retain(|game| game.appid > 0);
        games.sort_unstable_by_key(|game| game.appid);
        games.dedup_by_key(|game| game.appid);
        let count = games.len();
        let ids: Vec<_> = games.iter().map(|game| game.appid).collect();
        update_cache(&app, |cache| {
            cache.relay_games.insert(account_id.clone(), games);
            if let Some(account) = cache.relay_accounts.get_mut(&account_id) {
                account.needs_login = false;
            }
        })?;
        crate::artwork::enqueue(&app, ids);
        Ok(count)
    })
    .await
    .map_err(|_| PIPE_ERROR)?
}

fn mark_signed_out(app: &AppHandle, id: &str) -> Result<(), String> {
    update_cache(app, |cache| {
        if let Some(account) = cache.relay_accounts.get_mut(id) {
            account.needs_login = true;
        }
    })
}

#[tauri::command]
pub async fn remove_steam_account(app: AppHandle, account_id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _account = AccountOperation::acquire(&app, &account_id)?;
        let entry = credential(&account_id)?;
        let previous = load_secret(&entry)?;
        delete_secret(&entry)?;
        let saved = update_cache(&app, |cache| {
            cache.relay_accounts.remove(&account_id);
            cache.relay_games.remove(&account_id);
        });
        if saved.is_err() {
            restore_secret(&entry, previous.as_deref().map(Vec::as_slice));
        }
        saved
    })
    .await
    .map_err(|_| PIPE_ERROR)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_canonical_public_individual_steam_ids() {
        for id in [
            "0",
            "76561197960265728",
            "76561202255233024",
            "+76561197960265729",
            "076561197960265729",
            "other-account",
        ] {
            assert!(!valid_id(id));
        }
        assert!(valid_id("76561197960265729"));
        assert!(valid_id("76561202255233023"));
    }

    #[test]
    fn frontend_status_does_not_serialize_tokens_or_upstream_errors() {
        let status = Progress::Error {
            message: error_message("sensitive-upstream-payload", false).into(),
        };
        let json = serde_json::to_value(status).unwrap();
        assert_eq!(json["kind"], "error");
        assert!(!json.to_string().contains("sensitive-upstream-payload"));
        assert!(needs_login("Expired"));
        assert!(!needs_login("ServiceUnavailable"));
    }

    #[test]
    #[ignore = "requires an unlocked OS credential store"]
    fn native_store_round_trips_and_removes_a_session_secret() {
        let entry = keyring::Entry::new(
            "com.relaygames.steamrelay.steam-auth.test",
            &Uuid::new_v4().to_string(),
        )
        .unwrap();
        let secret = b"disposable-test-secret";
        assert!(load_secret(&entry).unwrap().is_none());
        entry.set_secret(secret).unwrap();
        let loaded = load_secret(&entry);
        let removed = delete_secret(&entry);
        assert_eq!(loaded.unwrap().unwrap().as_slice(), secret);
        removed.unwrap();
        assert!(load_secret(&entry).unwrap().is_none());
    }
}
