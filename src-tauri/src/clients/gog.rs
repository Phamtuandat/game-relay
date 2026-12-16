use super::{Client, InstalledGame, LaunchTarget};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub enum Target {
    #[cfg(target_os = "macos")]
    App(PathBuf),
    #[cfg(windows)]
    Windows {
        galaxy: Option<PathBuf>,
        id: String,
        directory: PathBuf,
        task: Option<PlayTask>,
    },
}

#[cfg(target_os = "macos")]
pub fn discover() -> Vec<InstalledGame> {
    let mut directories = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Users/Shared/GOG.com/Games"),
    ];
    if let Some(home) = dirs::home_dir() {
        directories.push(home.join("Applications"));
        directories.push(home.join("GOG Games"));
    }
    directories.extend(
        env::var_os("GAME_RELAY_GOG_GAMES")
            .iter()
            .flat_map(env::split_paths),
    );
    let mut games = Vec::new();
    for directory in directories {
        scan_bundles(&directory, 3, &mut games);
    }
    games
}

#[cfg(target_os = "macos")]
fn scan_bundles(directory: &Path, subdirectories: usize, games: &mut Vec<InstalledGame>) {
    if directory
        .extension()
        .is_some_and(|extension| extension == "app")
    {
        let resources = directory.join("Contents/Resources");
        let Some(name) = directory.file_stem().and_then(|name| name.to_str()) else {
            return;
        };
        let Some(id) = fs::read_dir(resources)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .find_map(|file| {
                let filename = file.file_name();
                let id = filename
                    .to_str()?
                    .strip_prefix("goggame-")?
                    .strip_suffix(".info")?;
                valid_id(id).then(|| id.to_owned())
            })
        else {
            return;
        };
        games.push(InstalledGame::new(
            Client::Gog,
            &id,
            name.to_owned(),
            LaunchTarget::Gog(Target::App(directory.to_owned())),
        ));
        return;
    }
    if subdirectories == 0 {
        return;
    }
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        {
            scan_bundles(&entry.path(), subdirectories - 1, games);
        }
    }
}

#[cfg(target_os = "macos")]
pub fn launch(target: &Target) -> io::Result<()> {
    let Target::App(path) = target;
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The GOG app bundle was moved or removed.",
        ));
    }
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-g")
        .arg(path)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("macOS could not open the GOG app bundle."))
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(windows)]
use windows::PlayTask;
#[cfg(windows)]
pub(super) use windows::{discover, launch};
#[cfg(windows)]
mod windows {
    use super::*;
    use serde::Deserialize;
    use std::{os::windows::process::CommandExt, process::Command};
    use winreg::{
        enums::{
            HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        },
        RegKey,
    };

    #[derive(Clone, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct PlayTask {
        path: PathBuf,
        #[serde(default)]
        arguments: String,
        #[serde(default)]
        is_primary: bool,
        #[serde(default)]
        working_dir: PathBuf,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct GameInfo {
        #[serde(default)]
        root_game_id: String,
        #[serde(default)]
        play_tasks: Vec<PlayTask>,
    }

    fn registry_paths(path: &str) -> impl Iterator<Item = RegKey> + '_ {
        [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
            .into_iter()
            .flat_map(move |hive| {
                [KEY_WOW64_32KEY, KEY_WOW64_64KEY]
                    .into_iter()
                    .filter_map(move |view| {
                        RegKey::predef(hive)
                            .open_subkey_with_flags(path, KEY_READ | view)
                            .ok()
                    })
            })
    }

    pub fn discover() -> Vec<InstalledGame> {
        let galaxy = registry_paths(r"SOFTWARE\GOG.com\GalaxyClient\paths")
            .filter_map(|key| key.get_value::<String, _>("client").ok())
            .map(PathBuf::from)
            .chain(
                ["ProgramFiles(x86)", "ProgramFiles"]
                    .into_iter()
                    .filter_map(env::var_os)
                    .map(|dir| PathBuf::from(dir).join("GOG Galaxy")),
            )
            .map(|dir| {
                if dir
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                {
                    dir
                } else {
                    dir.join("GalaxyClient.exe")
                }
            })
            .find(|path| path.is_file());
        let mut games = Vec::new();
        for root in registry_paths(r"SOFTWARE\GOG.com\Games") {
            for id in root.enum_keys().flatten().filter(|id| valid_id(id)) {
                let Ok(key) = root.open_subkey(&id) else {
                    continue;
                };
                let Ok(name) = key.get_value::<String, _>("gameName") else {
                    continue;
                };
                let Ok(directory) = key.get_value::<String, _>("path").map(PathBuf::from) else {
                    continue;
                };
                if name.trim().is_empty() || !directory.is_absolute() || !directory.is_dir() {
                    continue;
                }
                let info = read_info(&directory, &id);
                if info
                    .as_ref()
                    .is_some_and(|info| !info.root_game_id.is_empty() && info.root_game_id != id)
                {
                    continue;
                }
                let task = info
                    .and_then(|info| play_task(info, &directory))
                    .or_else(|| {
                        let path = key.get_value::<String, _>("exe").ok().map(PathBuf::from)?;
                        Some(PlayTask {
                            path,
                            arguments: String::new(),
                            is_primary: true,
                            working_dir: PathBuf::new(),
                        })
                    })
                    .filter(|task| is_game_executable(&directory, &task.path));
                if galaxy.is_none() && task.is_none() {
                    continue;
                }
                let target = Target::Windows {
                    galaxy: galaxy.clone(),
                    id: id.clone(),
                    directory,
                    task,
                };
                games.push(InstalledGame::new(
                    Client::Gog,
                    &id,
                    name,
                    LaunchTarget::Gog(target),
                ));
            }
        }
        games
    }

    fn read_info(directory: &Path, id: &str) -> Option<GameInfo> {
        let contents = fs::read_to_string(directory.join(format!("goggame-{id}.info"))).ok()?;
        serde_json::from_str(contents.trim_start_matches('\u{feff}')).ok()
    }

    fn play_task(info: GameInfo, directory: &Path) -> Option<PlayTask> {
        info.play_tasks
            .into_iter()
            .filter(|task| is_game_executable(directory, &task.path))
            .max_by_key(|task| task.is_primary)
    }

    fn is_game_executable(directory: &Path, path: &Path) -> bool {
        let executable = directory.join(path);
        executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && executable.is_file()
            && executable
                .canonicalize()
                .ok()
                .zip(directory.canonicalize().ok())
                .is_some_and(|(file, root)| file.starts_with(root))
    }

    pub fn launch(target: &Target) -> io::Result<()> {
        let Target::Windows {
            galaxy,
            id,
            directory,
            task,
        } = target;
        if !directory.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "The GOG installation was moved or removed.",
            ));
        }
        if let Some(galaxy) = galaxy.as_ref().filter(|path| path.is_file()) {
            return crate::platform::submit(
                Command::new(galaxy)
                    .arg("/command=runGame")
                    .arg(format!("/gameId={id}"))
                    .arg(format!("/path={}", directory.display())),
            );
        }
        let task = task
            .as_ref()
            .filter(|task| is_game_executable(directory, &task.path))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "The GOG game executable or Galaxy client is unavailable.",
                )
            })?;
        let working_dir = directory.join(&task.working_dir);
        let working_dir = if working_dir.is_dir() {
            working_dir
        } else {
            directory.clone()
        };
        crate::platform::submit(
            Command::new(directory.join(&task.path))
                .current_dir(working_dir)
                .raw_arg(&task.arguments),
        )
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn detects_gog_bundles_and_ignores_unrelated_apps() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Game.app");
        let resources = bundle.join("Contents/Resources");
        fs::create_dir_all(&resources).unwrap();
        fs::write(resources.join("goggame-123456.info"), "{}").unwrap();
        fs::create_dir(root.path().join("Calendar.app")).unwrap();
        let mut games = Vec::new();
        scan_bundles(root.path(), 2, &mut games);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].id, "gog:123456");
        assert!(
            matches!(&games[0].launch, LaunchTarget::Gog(Target::App(path)) if path == &bundle)
        );
    }
}
