use crate::{
    clients::{Client, InstalledGame},
    platform::{ClientStatus, Steam},
    vdf,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

pub const STEAM_ID_BASE: u64 = 76_561_197_960_265_728;

pub struct SavedAccount {
    pub id: String,
    pub local_id: u32,
    pub username: String,
    pub name: String,
    pub remembered: bool,
    pub timestamp: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub name: String,
    pub remembered: bool,
    pub synced: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ImportedGame {
    pub appid: u32,
    #[serde(default)]
    pub name: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Cache {
    pub synced: BTreeMap<String, Vec<ImportedGame>>,
    pub manual: BTreeMap<String, Vec<ImportedGame>>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub steam_found: bool,
    pub steam_running: bool,
    pub current_account_id: Option<String>,
    pub accounts: Vec<Account>,
    pub clients: Vec<Client>,
    pub games: Vec<Game>,
    pub notice: Option<String>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub id: String,
    pub client: Client,
    pub app_id: Option<u32>,
    pub name: String,
    pub installed: bool,
    pub accounts: Vec<GameAccount>,
    pub last_played: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameAccount {
    pub id: String,
    pub confirmed: bool,
    pub last_played: u64,
}

impl Game {
    pub fn installed(game: &InstalledGame) -> Self {
        Self {
            id: game.id.clone(),
            client: game.client,
            name: game.name.clone(),
            installed: true,
            ..Self::default()
        }
    }

    fn associate(&mut self, id: &str, confirmed: bool, last_played: u64) {
        self.last_played = self.last_played.max(last_played);
        match self.accounts.iter_mut().find(|account| account.id == id) {
            Some(account) => {
                account.confirmed |= confirmed;
                account.last_played = account.last_played.max(last_played);
            }
            None => self.accounts.push(GameAccount {
                id: id.to_owned(),
                confirmed,
                last_played,
            }),
        }
    }
}

pub fn saved_accounts(steam: &Steam) -> io::Result<Vec<SavedAccount>> {
    let fields = match vdf::load(&steam.login_file()) {
        Ok(fields) => fields,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let users = vdf::object(&fields, &["users"])
        .ok_or_else(|| io::Error::other("Expected a users section"))?;
    let mut accounts: Vec<_> = users
        .iter()
        .filter_map(|user| {
            let local_id = user
                .key
                .parse::<u64>()
                .ok()?
                .checked_sub(STEAM_ID_BASE)?
                .try_into()
                .ok()?;
            let fields = user.object()?;
            let username = vdf::text(fields, "AccountName")?.trim();
            if username.is_empty() || local_id == 0 {
                return None;
            }
            let name = vdf::text(fields, "PersonaName")
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(username);
            Some(SavedAccount {
                id: user.key.clone(),
                local_id,
                username: username.to_owned(),
                name: name.to_owned(),
                remembered: vdf::text(fields, "RememberPassword") != Some("0"),
                timestamp: vdf::text(fields, "Timestamp")
                    .and_then(|time| time.parse().ok())
                    .unwrap_or_default(),
            })
        })
        .collect();
    accounts.sort_by(|left, right| {
        right
            .timestamp
            .cmp(&left.timestamp)
            .then(left.id.cmp(&right.id))
    });
    Ok(accounts)
}

pub fn current_account<'a>(
    status: &ClientStatus,
    accounts: &'a [SavedAccount],
) -> Option<&'a SavedAccount> {
    if !status.running {
        return None;
    }
    if let Some(id) = status.active_user {
        return accounts.iter().find(|account| account.local_id == id);
    }
    // Steam on macOS can publish sign-in time without publishing ActiveUser.
    // In that case only a sign-in since the current client started counts.
    #[cfg(target_os = "macos")]
    if status.started != 0 {
        return accounts
            .first()
            .filter(|account| account.timestamp >= status.started);
    }
    None
}

pub fn snapshot(steam: &Steam, cache: &Cache) -> Result<Snapshot, String> {
    let saved = saved_accounts(steam)
        .map_err(|error| format!("Could not read Steam’s saved accounts. {error}"))?;
    let status = steam.status();
    let current = current_account(&status, &saved);
    let games = collect_games(steam, &saved, cache);
    let accounts = saved
        .iter()
        .map(|account| Account {
            id: account.id.clone(),
            name: account.name.clone(),
            remembered: account.remembered,
            synced: cache.synced.contains_key(&account.id),
        })
        .collect();
    Ok(Snapshot {
        steam_found: true,
        steam_running: status.running,
        current_account_id: current.map(|account| account.id.clone()),
        accounts,
        games,
        ..Snapshot::default()
    })
}

pub fn collect_games(steam: &Steam, accounts: &[SavedAccount], cache: &Cache) -> Vec<Game> {
    let mut games = BTreeMap::new();
    for folder in library_folders(&steam.root) {
        let Ok(files) = fs::read_dir(folder) else {
            continue;
        };
        for file in files.flatten() {
            let filename = file.file_name();
            let Some(id) = filename
                .to_str()
                .and_then(|name| {
                    name.strip_prefix("appmanifest_")?
                        .strip_suffix(".acf")?
                        .parse::<u32>()
                        .ok()
                })
                .filter(|id| *id > 0)
            else {
                continue;
            };
            let Ok(manifest) = vdf::load(&file.path()) else {
                continue;
            };
            let Some(app) = vdf::object(&manifest, &["AppState"]) else {
                continue;
            };
            if matches!(vdf::text(app, "appid"), Some(value) if value.parse::<u32>() != Ok(id)) {
                continue;
            }
            let game = entry(&mut games, id);
            if let Some(name) = vdf::text(app, "name").filter(|name| !name.is_empty()) {
                game.name = name.to_owned();
            }
            game.installed |= vdf::text(app, "StateFlags")
                .and_then(|value| value.parse::<u32>().ok())
                .is_some_and(|flags| flags & 4 != 0);
            if let Some(account) = accounts
                .iter()
                .find(|account| Some(account.id.as_str()) == vdf::text(app, "LastOwner"))
            {
                let last = vdf::text(app, "LastPlayed")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or_default();
                game.associate(&account.id, false, last);
            }
        }
    }
    for account in accounts {
        for game in cache
            .synced
            .get(&account.id)
            .into_iter()
            .chain(cache.manual.get(&account.id))
            .flatten()
        {
            let entry = entry(&mut games, game.appid);
            if !game.name.trim().is_empty() {
                entry.name.clone_from(&game.name);
            }
            entry.associate(&account.id, true, 0);
        }
        let local = steam
            .root
            .join("userdata")
            .join(account.local_id.to_string())
            .join("config/localconfig.vdf");
        let Ok(fields) = vdf::load(&local) else {
            continue;
        };
        let Some(apps) = vdf::object(
            &fields,
            &["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"],
        ) else {
            continue;
        };
        for app in apps {
            let Ok(id) = app.key.parse::<u32>() else {
                continue;
            };
            let Some(details) = app.object() else {
                continue;
            };
            let Some(last_played) = vdf::text(details, "LastPlayed")
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|time| *time > 0)
            else {
                continue;
            };
            if id == 0 {
                continue;
            }
            entry(&mut games, id).associate(&account.id, false, last_played);
        }
    }
    let mut games: Vec<_> = games.into_values().collect();
    games.sort_by(|left, right| {
        right
            .last_played
            .cmp(&left.last_played)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then(left.app_id.cmp(&right.app_id))
    });
    games
}

fn entry(games: &mut BTreeMap<u32, Game>, id: u32) -> &mut Game {
    games.entry(id).or_insert_with(|| Game {
        id: format!("steam:{id}"),
        app_id: Some(id),
        name: format!("Steam App {id}"),
        ..Game::default()
    })
}

fn library_folders(root: &Path) -> BTreeSet<PathBuf> {
    let base = root.join("steamapps");
    let mut paths = BTreeSet::from([base.clone()]);
    for list in [
        base.join("libraryfolders.vdf"),
        root.join("config/libraryfolders.vdf"),
    ] {
        let Ok(fields) = vdf::load(&list) else {
            continue;
        };
        let Some(folders) = vdf::object(&fields, &["libraryfolders"]) else {
            continue;
        };
        for folder in folders
            .iter()
            .filter(|field| field.key.parse::<u32>().is_ok())
        {
            let path = folder
                .text()
                .or_else(|| vdf::text(folder.object()?, "path"));
            if let Some(path) = path.map(Path::new).filter(|path| path.is_absolute()) {
                paths.insert(path.join("steamapps"));
            }
        }
    }
    paths
}

pub fn choose_account<'a>(
    game: &Game,
    accounts: &'a [SavedAccount],
    current: Option<&'a SavedAccount>,
) -> Option<&'a SavedAccount> {
    let confirmed_available = game.accounts.iter().any(|access| access.confirmed);
    if let Some(active) = current.filter(|active| {
        game.accounts.is_empty()
            || game
                .accounts
                .iter()
                .any(|access| access.id == active.id && (access.confirmed || !confirmed_available))
    }) {
        return Some(active);
    }
    if game.accounts.is_empty() && accounts.len() == 1 {
        return accounts.first();
    }
    accounts
        .iter()
        .filter_map(|account| {
            game.accounts
                .iter()
                .find(|access| access.id == account.id)
                .map(|access| (account, access))
        })
        .max_by(|(left, left_access), (right, right_access)| {
            (
                left_access.confirmed,
                left.remembered,
                left_access.last_played,
                left.timestamp,
            )
                .cmp(&(
                    right_access.confirmed,
                    right.remembered,
                    right_access.last_played,
                    right.timestamp,
                ))
                .then_with(|| right.id.cmp(&left.id))
        })
        .map(|(account, _)| account)
}

pub fn parse_manual(input: &str) -> Result<Vec<ImportedGame>, String> {
    let mut games = BTreeMap::new();
    for (index, line) in input.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (raw_id, name) = line.split_once(',').unwrap_or((line, ""));
        let appid = raw_id
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| format!("Line {} needs a valid Steam App ID.", index + 1))?;
        let name: String = name.trim().chars().take(200).collect();
        games.insert(appid, ImportedGame { appid, name });
    }
    if games.is_empty() {
        return Err("Enter at least one Steam App ID.".into());
    }
    Ok(games.into_values().collect())
}

#[derive(Deserialize)]
struct OwnedGames {
    response: OwnedGamesResponse,
}

#[derive(Deserialize)]
struct OwnedGamesResponse {
    game_count: Option<usize>,
    games: Option<Vec<ImportedGame>>,
}

pub async fn fetch_owned(key: &str, id: &str) -> Result<Vec<ImportedGame>, String> {
    let key = key.trim();
    if key.len() != 32 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Enter a valid 32-character Steam Web API key.".into());
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not initialize the Steam request.")?;
    let response = client
        .get("https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/")
        .query(&[
            ("key", key),
            ("steamid", id),
            ("include_appinfo", "1"),
            ("include_played_free_games", "1"),
        ])
        .send()
        .await
        .map_err(|_| "Could not reach Steam. Check the connection and try again.")?;
    match response.status() {
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            return Err("Steam rejected this API key.".into())
        }
        reqwest::StatusCode::TOO_MANY_REQUESTS => {
            return Err("Steam is limiting requests. Try again in a moment.".into())
        }
        status if !status.is_success() => {
            return Err(format!("Steam returned HTTP {}.", status.as_u16()))
        }
        _ => {}
    }
    let response = response
        .json::<OwnedGames>()
        .await
        .map_err(|_| "Steam returned an unreadable library.")?
        .response;
    match (response.game_count, response.games) {
        (Some(0), None) => Ok(Vec::new()),
        (_, Some(games)) => Ok(games.into_iter().filter(|game| game.appid > 0).collect()),
        _ => Err("Steam didn’t share this library. Try a key from this account or import App IDs manually.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str) -> SavedAccount {
        SavedAccount {
            id: id.to_owned(),
            local_id: 1,
            username: id.to_owned(),
            name: id.to_owned(),
            remembered: true,
            timestamp: 1,
        }
    }

    #[test]
    fn chooses_current_or_confirmed_owner() {
        let accounts = [account("first"), account("other")];
        let mut game = Game::default();
        game.associate("other", true, 100);
        assert_eq!(
            choose_account(&game, &accounts, accounts.first())
                .unwrap()
                .id,
            "other"
        );
        game.associate("first", false, 20);
        assert_eq!(
            choose_account(&game, &accounts, accounts.first())
                .unwrap()
                .id,
            "other"
        );
        game.associate("first", true, 0);
        assert_eq!(
            choose_account(&game, &accounts, accounts.first())
                .unwrap()
                .id,
            "first"
        );
        assert_eq!(game.accounts.len(), 2);
        assert_eq!(game.last_played, 100);
    }
}
