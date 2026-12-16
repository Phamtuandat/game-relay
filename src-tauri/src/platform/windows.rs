use super::{process_name, submit, ClientProcess, StartupPreference, SteamPlatform};
use std::{
    env, io,
    path::{Path, PathBuf},
    process::Command,
};
use sysinfo::Process;

#[derive(Clone)]
pub(super) struct NativeSteam {
    executable: PathBuf,
}

impl SteamPlatform for NativeSteam {
    fn detect() -> Option<(PathBuf, Self)> {
        use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY};
        let user = winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Valve\Steam")
            .ok();
        let user_path = user
            .and_then(|key| key.get_value::<String, _>("SteamPath").ok())
            .map(PathBuf::from);
        let machine_path = winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(r"SOFTWARE\Valve\Steam", KEY_READ | KEY_WOW64_32KEY)
            .ok()
            .and_then(|key| key.get_value::<String, _>("InstallPath").ok())
            .map(PathBuf::from);
        let root = [
            env::var_os("RELAY_STEAM_DIR").map(PathBuf::from),
            user_path,
            machine_path,
            env::var_os("ProgramFiles(x86)").map(|dir| PathBuf::from(dir).join("Steam")),
            env::var_os("ProgramFiles").map(|dir| PathBuf::from(dir).join("Steam")),
        ]
        .into_iter()
        .flatten()
        .find(|path| path.join("steam.exe").is_file())?;
        let executable = root.join("steam.exe");
        Some((
            dunce::canonicalize(&root).unwrap_or(root),
            Self { executable },
        ))
    }

    fn process(&self, root: &Path, process: &Process) -> Option<ClientProcess> {
        let name = process_name(process);
        let kind = if name.eq_ignore_ascii_case("steam.exe") {
            ClientProcess::Main
        } else if [
            "steamwebhelper.exe",
            "steamerrorreporter.exe",
            "steamerrorreporter64.exe",
        ]
        .iter()
        .any(|helper| name.eq_ignore_ascii_case(helper))
        {
            ClientProcess::Helper
        } else {
            return None;
        };
        super::belongs_to(process, root).then_some(kind)
    }

    fn active_user(&self, _: &Path, pids: &[u32]) -> Option<u32> {
        let process = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(r"Software\Valve\Steam\ActiveProcess")
            .ok()?;
        let pid: u32 = process.get_value("pid").ok()?;
        pids.contains(&pid)
            .then(|| process.get_value::<u32, _>("ActiveUser").ok())
            .flatten()
    }

    fn running_app(&self, _: &Path) -> Option<u32> {
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(r"Software\Valve\Steam")
            .and_then(|key| key.get_value::<u32, _>("RunningAppID"))
            .ok()
            .filter(|id| *id != 0)
    }

    fn stop(&self) -> io::Result<()> {
        submit(Command::new(&self.executable).arg("-shutdown"))
    }

    fn start(&self, background: bool) -> io::Result<()> {
        let mut command = Command::new(&self.executable);
        if background {
            command.arg("-silent");
        }
        submit(&mut command)
    }

    fn foreground(&self) -> io::Result<()> {
        // Let the running Steam process open or reveal its own active window.
        submit(Command::new(&self.executable).arg("steam://open/main"))
    }

    fn open_game(&self, app_id: u32, installed: bool) -> io::Result<()> {
        let mut command = Command::new(&self.executable);
        if installed {
            command
                .args(["-silent", "-applaunch"])
                .arg(app_id.to_string());
        } else {
            command.arg(format!("steam://install/{app_id}"));
        }
        submit(&mut command)
    }

    fn prepare_autologin(&self, _: &Path, username: &str) -> io::Result<StartupPreference> {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};
        let key = winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(r"Software\Valve\Steam", KEY_READ | KEY_SET_VALUE)?;
        let original = match key.get_raw_value("AutoLoginUser") {
            Ok(value) => Some(value),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(StartupPreference::Registry {
            key,
            original,
            username: username.to_owned(),
        })
    }
}
