use super::{Client, InstalledGame, LaunchTarget};
use serde::Deserialize;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    app_name: String,
    display_name: String,
    install_location: PathBuf,
    launch_executable: PathBuf,
    #[serde(default)]
    main_game_app_name: String,
    #[serde(default)]
    catalog_namespace: String,
    #[serde(default)]
    catalog_item_id: String,
    #[serde(default, rename = "bIsIncompleteInstall")]
    incomplete: bool,
}

pub fn discover() -> Vec<InstalledGame> {
    let directories = match env::var_os("GAME_RELAY_EPIC_MANIFESTS") {
        Some(dir) => vec![PathBuf::from(dir)],
        None => manifest_directories(),
    };
    directories
        .iter()
        .flat_map(|path| read_directory(path))
        .collect()
}

#[cfg(target_os = "macos")]
fn manifest_directories() -> Vec<PathBuf> {
    let suffix = "Epic/EpicGamesLauncher/Data/Manifests";
    let mut directories: Vec<_> = dirs::home_dir()
        .into_iter()
        .map(|home| home.join("Library/Application Support").join(suffix))
        .collect();
    directories.push(Path::new("/Library/Application Support").join(suffix));
    directories.push(Path::new("/Users/Shared").join(suffix));
    directories
}

#[cfg(windows)]
fn manifest_directories() -> Vec<PathBuf> {
    env::var_os("ProgramData")
        .map(PathBuf::from)
        .into_iter()
        .map(|path| path.join("Epic/EpicGamesLauncher/Data/Manifests"))
        .collect()
}

#[cfg(target_os = "linux")]
fn manifest_directories() -> Vec<PathBuf> {
    Vec::new()
}

fn read_directory(path: &Path) -> Vec<InstalledGame> {
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "item") {
                return None;
            }
            let text = fs::read_to_string(path).ok()?;
            let manifest: Manifest =
                serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
            manifest.game()
        })
        .collect()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

impl Manifest {
    fn game(self) -> Option<InstalledGame> {
        if self.incomplete
            || !valid_id(&self.app_name)
            || self.display_name.trim().is_empty()
            || (!self.main_game_app_name.is_empty() && self.main_game_app_name != self.app_name)
            || self.app_name.starts_with("UE_")
            || self.app_name.starts_with("UEFN")
            || !self.install_location.is_absolute()
            || !self.install_location.is_dir()
            || self.launch_executable.as_os_str().is_empty()
            || !self.install_location.join(&self.launch_executable).exists()
        {
            return None;
        }
        let artifact = if valid_id(&self.catalog_namespace) && valid_id(&self.catalog_item_id) {
            format!(
                "{}%3A{}%3A{}",
                self.catalog_namespace, self.catalog_item_id, self.app_name
            )
        } else {
            self.app_name.clone()
        };
        let uri = format!("com.epicgames.launcher://apps/{artifact}?action=launch&silent=true");
        Some(InstalledGame::new(
            Client::Epic,
            &artifact,
            self.display_name,
            LaunchTarget::Epic(uri),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_installed_base_games_and_creates_epic_launch_uri() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("Game");
        fs::create_dir(&installed).unwrap();
        fs::write(installed.join("game.exe"), "test").unwrap();
        let mut manifest = serde_json::json!({
            "AppName": "Artifact", "DisplayName": "Fixture Epic Game", "InstallLocation": installed,
            "LaunchExecutable": "game.exe", "MainGameAppName": "Artifact", "CatalogNamespace": "scope", "CatalogItemId": "item"
        });
        for (file, app_name, incomplete) in [
            ("game.item", "Artifact", false),
            ("dlc.item", "DLC", false),
            ("pending.item", "Artifact", true),
        ] {
            manifest["AppName"] = app_name.into();
            manifest["bIsIncompleteInstall"] = incomplete.into();
            fs::write(root.path().join(file), manifest.to_string()).unwrap();
        }
        let games = read_directory(root.path());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].id, "epic:scope%3Aitem%3AArtifact");
        assert!(
            matches!(&games[0].launch, LaunchTarget::Epic(uri) if uri.ends_with("scope%3Aitem%3AArtifact?action=launch&silent=true"))
        );
    }
}
