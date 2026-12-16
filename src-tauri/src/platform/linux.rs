use super::{
    game_uri, process_name, submit, unix_registry, ClientProcess, StartupPreference, SteamPlatform,
};
use std::{
    env, io,
    path::{Path, PathBuf},
    process::Command,
};
use sysinfo::{Process, ProcessRefreshKind, UpdateKind};

#[derive(Clone)]
pub(super) struct NativeSteam {
    launcher: PathBuf,
    flatpak: bool,
}

impl NativeSteam {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.launcher);
        if self.flatpak {
            command.args(["run", "com.valvesoftware.Steam"]);
        }
        command
    }
}

impl SteamPlatform for NativeSteam {
    fn detect() -> Option<(PathBuf, Self)> {
        let home = dirs::home_dir()?;
        let data_dir = dirs::data_dir().unwrap_or_else(|| home.join(".local/share"));
        let flatpak_home = home.join(".var/app/com.valvesoftware.Steam");
        let flatpak_roots = [
            flatpak_home.join(".local/share/Steam"),
            flatpak_home.join("data/Steam"),
        ];
        let override_root = env::var_os("RELAY_STEAM_DIR").map(PathBuf::from);
        let has_override = override_root.is_some();
        let mut roots = vec![override_root.unwrap_or_else(|| data_dir.join("Steam"))];
        if !has_override {
            roots.extend([
                home.join(".steam/steam"),
                flatpak_roots[0].clone(),
                flatpak_roots[1].clone(),
            ]);
        }
        roots.into_iter().find_map(|path| {
            let root = dunce::canonicalize(&path).ok()?;
            let flatpak = flatpak_roots
                .iter()
                .any(|path| dunce::canonicalize(path).is_ok_and(|directory| root == directory));
            let launcher = if flatpak {
                find_command("flatpak")?
            } else {
                let script = root.join("steam.sh");
                if script.is_file() {
                    script
                } else {
                    find_command("steam")?
                }
            };
            root.join("steamapps")
                .is_dir()
                .then_some((root, Self { launcher, flatpak }))
        })
    }

    fn process(&self, root: &Path, process: &Process) -> Option<ClientProcess> {
        let name = process_name(process);
        let kind = match name.as_ref() {
            "steam" => ClientProcess::Main,
            "steamwebhelper" | "steam_monitor" | "steamerrorreporter" => ClientProcess::Helper,
            _ => return None,
        };
        let sandbox_launcher =
            self.flatpak && process.exe().is_some_and(|path| path.starts_with("/app"));
        (sandbox_launcher || super::belongs_to(process, root)).then_some(kind)
    }

    fn active_user(&self, root: &Path, pids: &[u32]) -> Option<u32> {
        unix_registry::active_user(root, pids)
    }

    fn prepare_autologin(&self, root: &Path, username: &str) -> io::Result<StartupPreference> {
        unix_registry::prepare_autologin(root, username)
    }

    fn stop(&self) -> io::Result<()> {
        submit(self.command().arg("-shutdown"))
    }

    fn start(&self, background: bool) -> io::Result<()> {
        let mut command = self.command();
        if background {
            command.arg("-silent");
        }
        submit(&mut command)
    }

    fn foreground(&self) -> io::Result<()> {
        submit(self.command().arg("steam://open/main"))
    }

    fn open_game(&self, app_id: u32, installed: bool) -> io::Result<()> {
        submit(self.command().arg(game_uri(app_id, installed)))
    }

    fn game_refresh(&self, refresh: ProcessRefreshKind) -> ProcessRefreshKind {
        refresh.with_environ(UpdateKind::Always)
    }

    fn process_app_id(&self, process: &Process) -> Option<u32> {
        process.environ().iter().find_map(|entry| {
            entry
                .to_str()
                .and_then(|entry| entry.strip_prefix("SteamAppId="))
                .and_then(|id| id.parse::<u32>().ok())
        })
    }
}

fn find_command(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}
