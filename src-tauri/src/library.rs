// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
use crate::{
    clients::{Client, InstalledGame},
    platform::{ClientStatus, Steam},
    vdf,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Component, Path, PathBuf},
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
    pub relay_connected: bool,
    pub needs_login: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayAccount {
    pub name: String,
    #[serde(default)]
    pub needs_login: bool,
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
    pub relay_accounts: BTreeMap<String, RelayAccount>,
    pub relay_games: BTreeMap<String, Vec<ImportedGame>>,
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
    pub download: Option<Download>,
    pub artwork: Option<crate::artwork::Artwork>,
    pub launch_mode: Option<crate::launch_engine::Mode>,
    pub silent_running: bool,
    pub independent_content: Option<crate::downloads::Status>,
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
    // Steam on Unix can publish sign-in time without publishing ActiveUser.
    // In that case only a sign-in since the current client started counts.
    #[cfg(unix)]
    if status.started != 0 {
        return accounts
            .first()
            .filter(|account| account.timestamp >= status.started);
    }
    None
}

pub fn snapshot(steam: Option<&Steam>, cache: &Cache) -> Snapshot {
    let (saved, notice) = match steam.map(saved_accounts).transpose() {
        Ok(saved) => (saved.unwrap_or_default(), None),
        Err(error) => (
            Vec::new(),
            Some(format!("Could not read Steam’s saved accounts. {error}")),
        ),
    };
    let status = steam.map(Steam::status);
    let current = status
        .as_ref()
        .and_then(|status| current_account(status, &saved));
    let games = collect_games(steam, &saved, cache);
    let mut accounts: Vec<_> = saved
        .iter()
        .map(|account| Account {
            id: account.id.clone(),
            name: account.name.clone(),
            remembered: account.remembered,
            synced: cache.synced.contains_key(&account.id)
                || cache.relay_games.contains_key(&account.id),
            relay_connected: cache.relay_accounts.contains_key(&account.id),
            needs_login: cache
                .relay_accounts
                .get(&account.id)
                .is_some_and(|account| account.needs_login),
        })
        .collect();
    accounts.extend(
        cache
            .relay_accounts
            .iter()
            .filter(|(id, _)| !saved.iter().any(|account| &account.id == *id))
            .map(|(id, account)| Account {
                id: id.clone(),
                name: account.name.clone(),
                remembered: false,
                synced: cache.relay_games.contains_key(id) || cache.synced.contains_key(id),
                relay_connected: true,
                needs_login: account.needs_login,
            }),
    );
    Snapshot {
        steam_found: steam.is_some(),
        steam_running: status.is_some_and(|status| status.running),
        current_account_id: current.map(|account| account.id.clone()),
        accounts,
        games,
        notice,
        ..Snapshot::default()
    }
}

pub fn collect_games(steam: Option<&Steam>, accounts: &[SavedAccount], cache: &Cache) -> Vec<Game> {
    let mut games = BTreeMap::new();
    for manifest in steam.into_iter().flat_map(|steam| manifests(&steam.root)) {
        let game = entry(&mut games, manifest.app_id);
        game.installed |= manifest.installed();
        if let Some(download) = manifest.download() {
            game.download = Some(download);
        }
        if let Some(name) = manifest.name {
            game.name = name;
        }
        if let Some(account) = accounts
            .iter()
            .find(|account| Some(account.id.as_str()) == manifest.last_owner.as_deref())
        {
            game.associate(&account.id, false, manifest.last_played);
        }
    }
    let account_ids: BTreeSet<_> = accounts
        .iter()
        .map(|account| &account.id)
        .chain(cache.relay_accounts.keys())
        .collect();
    for id in account_ids {
        for game in cache
            .synced
            .get(id)
            .into_iter()
            .chain(cache.manual.get(id))
            .chain(cache.relay_games.get(id))
            .flatten()
        {
            let entry = entry(&mut games, game.appid);
            if !game.name.trim().is_empty() {
                entry.name.clone_from(&game.name);
            }
            entry.associate(id, true, 0);
        }
    }
    for (steam, account) in steam
        .into_iter()
        .flat_map(|steam| accounts.iter().map(move |account| (steam, account)))
    {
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

// StateFlags is a bitmask: 4 means fully installed, including when combined with update bits.
const FULLY_INSTALLED: u32 = 4;
const APP_RUNNING: u32 = 8192;
const UPDATE_PAUSED: u32 = 512;
const UPDATE_WORK: u32 = 256
    | UPDATE_PAUSED
    | 1024
    | 65536
    | 131072
    | 262144
    | 524288
    | 1048576
    | 2097152
    | 4194304
    | 8388608;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub bytes_downloaded: u64,
    pub bytes_to_download: u64,
    pub percent: Option<u8>,
    pub paused: bool,
}

pub struct AppManifest {
    pub app_id: u32,
    pub state: u32,
    bytes_downloaded: u64,
    bytes_to_download: u64,
    pub path: PathBuf,
    pub install_dir: Option<PathBuf>,
    name: Option<String>,
    last_owner: Option<String>,
    last_played: u64,
}

impl AppManifest {
    fn parse(fields: &vdf::Fields, path: &Path, expected_id: u32) -> io::Result<Self> {
        let app = vdf::object(fields, &["AppState"])
            .ok_or_else(|| io::Error::other("Expected an AppState section"))?;
        let app_id = vdf::text(app, "appid")
            .and_then(|value| value.parse().ok())
            .filter(|&id| id > 0 && id == expected_id)
            .ok_or_else(|| io::Error::other("App ID does not match the manifest filename"))?;
        let read_number = |key| vdf::text(app, key).and_then(|value| value.parse::<u64>().ok());
        let state = read_number("StateFlags")
            .and_then(|flags| u32::try_from(flags).ok())
            .unwrap_or_default();
        let install_dir = vdf::text(app, "installdir").and_then(|dir| {
            let mut components = Path::new(dir).components();
            match (components.next(), components.next()) {
                (Some(Component::Normal(name)), None) => {
                    Some(path.parent()?.join("common").join(name))
                }
                _ => None,
            }
        });
        Ok(Self {
            app_id,
            state,
            bytes_downloaded: read_number("BytesDownloaded").unwrap_or_default(),
            bytes_to_download: read_number("BytesToDownload").unwrap_or_default(),
            path: path.to_owned(),
            install_dir,
            name: vdf::text(app, "name")
                .filter(|name| !name.trim().is_empty())
                .map(str::to_owned),
            last_owner: vdf::text(app, "LastOwner").map(str::to_owned),
            last_played: read_number("LastPlayed").unwrap_or_default(),
        })
    }

    pub fn read(path: &Path, id: u32) -> io::Result<Self> {
        Self::parse(&vdf::load(path)?, path, id)
    }

    pub fn installed(&self) -> bool {
        self.state & FULLY_INSTALLED != 0
    }

    pub fn download(&self) -> Option<Download> {
        let downloaded = self.bytes_downloaded;
        let total = self.bytes_to_download;
        (self.state & UPDATE_WORK != 0).then(|| Download {
            bytes_downloaded: downloaded,
            bytes_to_download: total,
            percent: (total > 0)
                .then(|| (u128::from(downloaded.min(total)) * 100 / u128::from(total)) as u8),
            paused: self.state & UPDATE_PAUSED != 0,
        })
    }

    pub fn running(&self) -> bool {
        self.state & APP_RUNNING != 0
    }
}

pub fn manifests(root: &Path) -> impl Iterator<Item = AppManifest> {
    library_folders(root)
        .into_iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let id = path
                .file_name()?
                .to_str()?
                .strip_prefix("appmanifest_")?
                .strip_suffix(".acf")?
                .parse::<u32>()
                .ok()?;
            AppManifest::read(&path, id).ok()
        })
}

pub fn manifest(root: &Path, id: u32) -> Option<AppManifest> {
    library_folders(root)
        .into_iter()
        .filter_map(|folder| {
            AppManifest::read(&folder.join(format!("appmanifest_{id}.acf")), id).ok()
        })
        .max_by_key(|manifest| {
            (
                manifest.running(),
                manifest.download().is_some(),
                manifest.installed(),
            )
        })
}

pub(crate) fn library_folders(root: &Path) -> BTreeSet<PathBuf> {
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
    let confirmed_available = game
        .accounts
        .iter()
        .any(|access| access.confirmed && accounts.iter().any(|account| account.id == access.id));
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

    fn manifest_text(id: u32, flags: u32, downloaded: u64, total: u64) -> String {
        format!(
            r#""AppState" {{ "appid" "{id}" "name" "Example Game" "StateFlags" "{flags}"
                "BytesDownloaded" "{downloaded}" "BytesToDownload" "{total}"
                "installdir" "Example Game" "LastOwner" "76561197960265729" "LastPlayed" "42" }}"#
        )
    }

    #[test]
    fn parses_app_states_and_download_bytes() {
        let path = Path::new("steamapps/appmanifest_42.acf");
        let parse = |flags, downloaded, total| {
            let fields = vdf::parse(&manifest_text(42, flags, downloaded, total)).unwrap();
            AppManifest::parse(&fields, path, 42).unwrap()
        };
        let installed = parse(4, 128, 128);
        assert!(installed.installed());
        assert_eq!(installed.bytes_downloaded, 128);
        assert_eq!(installed.bytes_to_download, 128);
        assert_eq!(installed.download(), None);
        assert_eq!(installed.name.as_deref(), Some("Example Game"));
        assert_eq!(installed.last_owner.as_deref(), Some("76561197960265729"));
        assert_eq!(installed.last_played, 42);
        assert_eq!(
            installed.install_dir,
            Some(Path::new("steamapps").join("common").join("Example Game"))
        );

        let downloading = parse(4 | 1048576, 512, 1024);
        assert!(downloading.installed());
        assert_eq!(downloading.download().unwrap().percent, Some(50));
        assert_eq!(parse(1048576, 0, 0).download().unwrap().percent, None);
        assert_eq!(
            parse(1048576, u64::MAX, u64::MAX - 1)
                .download()
                .unwrap()
                .percent,
            Some(100)
        );
        assert!(
            parse(4 | UPDATE_PAUSED, 512, 1024)
                .download()
                .unwrap()
                .paused
        );
        assert!(parse(4 | APP_RUNNING, 0, 0).running());
        assert_eq!(parse(4 | 2, 256, 512).download(), None);
    }

    #[test]
    fn scans_default_and_secondary_libraries_and_skips_bad_manifests() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Steam");
        let modern = temp.path().join("Modern Library");
        let legacy = temp.path().join("Legacy Library");
        for path in [&root, &modern, &legacy] {
            fs::create_dir_all(path.join("steamapps")).unwrap();
        }
        fs::create_dir(root.join("config")).unwrap();
        let mut current = String::from(r#""libraryfolders" { "0" { "path" "relative" } }"#);
        current = vdf::set(
            &current,
            &["libraryfolders", "1", "path"],
            &modern.to_string_lossy(),
        )
        .unwrap();
        fs::write(root.join("steamapps/libraryfolders.vdf"), current).unwrap();
        let old = vdf::set("", &["LibraryFolders", "2"], &legacy.to_string_lossy()).unwrap();
        fs::write(root.join("config/libraryfolders.vdf"), old).unwrap();

        fs::write(
            root.join("steamapps/appmanifest_1.acf"),
            manifest_text(1, 4, 0, 0),
        )
        .unwrap();
        fs::write(
            modern.join("steamapps/appmanifest_2.acf"),
            manifest_text(2, 1048576, 10, 40),
        )
        .unwrap();
        fs::write(
            legacy.join("steamapps/appmanifest_3.acf"),
            manifest_text(3, 4, 0, 0),
        )
        .unwrap();
        fs::write(
            legacy.join("steamapps/appmanifest_4.acf"),
            manifest_text(440, 4, 0, 0),
        )
        .unwrap();
        fs::write(
            root.join("steamapps/appmanifest_5.acf"),
            r#""AppState" { "appid""#,
        )
        .unwrap();
        assert_eq!(
            manifests(&root)
                .map(|app| app.app_id)
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([1, 2, 3])
        );
        assert_eq!(
            manifest(&root, 2).unwrap().download().unwrap().percent,
            Some(25)
        );
        assert!(manifest(&root, 4).is_none());
    }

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

    #[test]
    fn shows_independent_libraries_without_a_steam_installation() {
        let mut cache = Cache::default();
        for (account_id, appid) in [("76561197960265729", 123), ("76561197960265730", 456)] {
            cache.relay_accounts.insert(
                account_id.into(),
                RelayAccount {
                    name: format!("Account {appid}"),
                    needs_login: false,
                },
            );
            cache.relay_games.insert(
                account_id.into(),
                vec![ImportedGame {
                    appid,
                    name: format!("Game {appid}"),
                }],
            );
        }
        let library = snapshot(None, &cache);
        assert!(!library.steam_found);
        assert!(library.current_account_id.is_none());
        assert_eq!(library.accounts.len(), 2);
        assert!(library
            .accounts
            .iter()
            .all(|account| account.relay_connected && !account.remembered));
        for game in library.games {
            assert_eq!(game.accounts.len(), 1);
            assert!(game.accounts[0].confirmed);
            assert!(!game.installed);
        }
    }

    #[test]
    fn relay_only_account_does_not_override_the_active_native_account() {
        let native = [account("native")];
        let mut game = Game::default();
        game.associate("native", false, 20);
        game.associate("relay-only", true, 0);
        assert_eq!(
            choose_account(&game, &native, native.first()).unwrap().id,
            "native"
        );
    }
}
