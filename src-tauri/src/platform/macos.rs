use super::{process_name, submit, unix_registry, ClientProcess, StartupPreference, SteamPlatform};
use std::{
    env, io,
    path::{Path, PathBuf},
    process::Command,
};
use sysinfo::Process;

#[derive(Clone)]
pub(super) struct NativeSteam {
    executable: PathBuf,
    bundle: PathBuf,
    client_bundle: PathBuf,
}

impl SteamPlatform for NativeSteam {
    fn detect() -> Option<(PathBuf, Self)> {
        let home = dirs::home_dir()?;
        let root = env::var_os("RELAY_STEAM_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("Library/Application Support/Steam"));
        let bundle = env::var_os("RELAY_STEAM_APP")
            .map(PathBuf::from)
            .or_else(|| {
                [
                    PathBuf::from("/Applications/Steam.app"),
                    home.join("Applications/Steam.app"),
                ]
                .into_iter()
                .find(|path| path.is_dir())
            })?;
        let executable = ["steam_osx", "steam", "Steam"]
            .into_iter()
            .map(|name| bundle.join("Contents/MacOS").join(name))
            .find(|path| path.is_file())?;
        let root = dunce::canonicalize(&root).unwrap_or(root);
        let client_bundle = root.join("Steam.AppBundle/Steam");
        let client_bundle = dunce::canonicalize(&client_bundle).unwrap_or(client_bundle);
        let client = client_bundle.join("Contents/MacOS/steam_osx");
        Some((
            root,
            Self {
                executable: if client.is_file() { client } else { executable },
                bundle: dunce::canonicalize(&bundle).unwrap_or(bundle),
                client_bundle,
            },
        ))
    }

    fn process(&self, _: &Path, process: &Process) -> Option<ClientProcess> {
        let name = process_name(process);
        let kind = if ["steam_osx", "Steam", "steam"]
            .iter()
            .any(|item| name.eq_ignore_ascii_case(item))
        {
            ClientProcess::Main
        } else if name.eq_ignore_ascii_case("steamwebhelper")
            || name.eq_ignore_ascii_case("steam_monitor")
            || name.to_ascii_lowercase().starts_with("steam helper")
        {
            ClientProcess::Helper
        } else {
            return None;
        };
        (super::belongs_to(process, &self.bundle)
            || super::belongs_to(process, &self.client_bundle))
        .then_some(kind)
    }

    fn active_user(&self, root: &Path, pids: &[u32]) -> Option<u32> {
        unix_registry::active_user(root, pids)
    }

    fn prepare_autologin(&self, root: &Path, username: &str) -> io::Result<StartupPreference> {
        unix_registry::prepare_autologin(root, username)
    }

    fn stop(&self) -> io::Result<()> {
        submit(Command::new(&self.executable).arg("-shutdown"))
    }

    fn start(&self, background: bool) -> io::Result<()> {
        let mut open = Command::new("/usr/bin/open");
        if background {
            open.args(["-g", "-j"]);
        }
        open.arg("-a").arg(&self.bundle);
        if background {
            open.args(["--args", "-silent"]);
        }
        dispatched(&mut open)
    }

    fn foreground(&self) -> io::Result<()> {
        // Activate the existing app, including its sign-in window if that is what Steam is showing.
        dispatched(Command::new("/usr/bin/open").arg("-a").arg(&self.bundle))
    }

    fn open_game(&self, app_id: u32, installed: bool) -> io::Result<()> {
        let action = super::game_uri(app_id, installed);
        dispatched(
            Command::new("/usr/bin/open")
                .args(["-g", "-a"])
                .arg(&self.bundle)
                .arg(action),
        )
    }
}

fn dispatched(command: &mut Command) -> io::Result<()> {
    let output = command.output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}
