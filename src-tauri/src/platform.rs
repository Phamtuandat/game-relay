#[cfg(target_os = "macos")]
use crate::vdf;
#[cfg(target_os = "macos")]
use std::fs;
use std::{
    env, io,
    path::PathBuf,
    process::{Command, Stdio},
};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone)]
pub struct Steam {
    pub root: PathBuf,
    executable: PathBuf,
    #[cfg(target_os = "macos")]
    bundle: PathBuf,
}

pub struct ClientStatus {
    pub running: bool,
    #[cfg(target_os = "macos")]
    pub started: u64,
    pub active_user: Option<u32>,
}

pub enum StartupPreference {
    #[cfg(target_os = "macos")]
    File {
        path: PathBuf,
        original: Option<String>,
        updated: String,
    },
    #[cfg(windows)]
    Registry {
        key: winreg::RegKey,
        original: Option<winreg::RegValue>,
        username: String,
    },
}

impl Steam {
    #[cfg(target_os = "macos")]
    pub fn detect() -> Option<Self> {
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
        Some(Self {
            root,
            executable,
            bundle,
        })
    }

    #[cfg(windows)]
    pub fn detect() -> Option<Self> {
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
        Some(Self { root, executable })
    }

    pub fn login_file(&self) -> PathBuf {
        self.root.join("config/loginusers.vdf")
    }

    pub fn status(&self) -> ClientStatus {
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
        let executable = self.executable.canonicalize().ok();
        let processes: Vec<_> = system
            .processes()
            .values()
            .filter(|process| {
                let name = process.name().to_string_lossy();
                if !["steam.exe", "steam_osx", "steam"]
                    .iter()
                    .any(|allowed| name.eq_ignore_ascii_case(allowed))
                {
                    return false;
                }
                process
                    .exe()
                    .and_then(|path| path.canonicalize().ok())
                    .is_some_and(|path| {
                        if executable.as_ref() == Some(&path) {
                            return true;
                        }
                        #[cfg(target_os = "macos")]
                        if self
                            .bundle
                            .canonicalize()
                            .is_ok_and(|bundle| path.starts_with(bundle.join("Contents/MacOS")))
                        {
                            return true;
                        }
                        false
                    })
            })
            .collect();
        #[cfg(target_os = "macos")]
        let started = processes
            .iter()
            .map(|process| process.start_time())
            .min()
            .unwrap_or(0);
        let pids: Vec<_> = processes
            .iter()
            .map(|process| process.pid().as_u32())
            .collect();
        let running = !pids.is_empty();
        let active_user = running
            .then(|| self.active_user(&pids))
            .flatten()
            .filter(|id| *id != 0);
        ClientStatus {
            running,
            #[cfg(target_os = "macos")]
            started,
            active_user,
        }
    }

    #[cfg(windows)]
    fn active_user(&self, pids: &[u32]) -> Option<u32> {
        let process = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(r"Software\Valve\Steam\ActiveProcess")
            .ok()?;
        let pid: u32 = process.get_value("pid").ok()?;
        pids.contains(&pid)
            .then(|| process.get_value::<u32, _>("ActiveUser").ok())
            .flatten()
    }

    #[cfg(target_os = "macos")]
    fn active_user(&self, pids: &[u32]) -> Option<u32> {
        let registry = vdf::load(&self.root.join("registry.vdf")).ok()?;
        let active = vdf::object(
            &registry,
            &[
                "Registry",
                "HKCU",
                "Software",
                "Valve",
                "Steam",
                "ActiveProcess",
            ],
        )?;
        let pid = vdf::text(active, "pid")?.parse::<u32>().ok()?;
        pids.contains(&pid)
            .then(|| vdf::text(active, "ActiveUser")?.parse().ok())
            .flatten()
    }

    pub fn game_running(&self) -> bool {
        #[cfg(windows)]
        {
            let key = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
                .open_subkey(r"Software\Valve\Steam");
            return key
                .and_then(|key| key.get_value::<u32, _>("RunningAppID"))
                .is_ok_and(|id| id != 0);
        }
        #[cfg(target_os = "macos")]
        false
    }

    pub fn stop(&self) -> io::Result<()> {
        submit(Command::new(&self.executable).arg("-shutdown"))
    }

    #[cfg(target_os = "macos")]
    pub fn start(&self, background: bool) -> io::Result<()> {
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

    #[cfg(windows)]
    pub fn start(&self, background: bool) -> io::Result<()> {
        let mut command = Command::new(&self.executable);
        if background {
            command.arg("-silent");
        }
        submit(&mut command)
    }

    #[cfg(target_os = "macos")]
    pub fn open_game(&self, app_id: u32, installed: bool) -> io::Result<()> {
        let action = if installed { "rungameid" } else { "install" };
        dispatched(
            Command::new("/usr/bin/open")
                .args(["-g", "-a"])
                .arg(&self.bundle)
                .arg(format!("steam://{action}/{app_id}")),
        )
    }

    #[cfg(windows)]
    pub fn open_game(&self, app_id: u32, installed: bool) -> io::Result<()> {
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

    #[cfg(target_os = "macos")]
    pub fn prepare_autologin(&self, username: &str) -> io::Result<StartupPreference> {
        let path = self.root.join("registry.vdf");
        let original = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let previous = original.as_deref().unwrap_or_default();
        let updated = vdf::set(
            previous,
            &[
                "Registry",
                "HKCU",
                "Software",
                "Valve",
                "Steam",
                "AutoLoginUser",
            ],
            username,
        )
        .and_then(|text| {
            vdf::set(
                &text,
                &[
                    "Registry",
                    "HKCU",
                    "Software",
                    "Valve",
                    "Steam",
                    "RememberPassword",
                ],
                "1",
            )
        })
        .map_err(io::Error::other)?;
        Ok(StartupPreference::File {
            path,
            original,
            updated,
        })
    }

    #[cfg(windows)]
    pub fn prepare_autologin(&self, username: &str) -> io::Result<StartupPreference> {
        let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .create_subkey(r"Software\Valve\Steam")?;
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

impl StartupPreference {
    pub fn apply(&self) -> io::Result<()> {
        match self {
            #[cfg(target_os = "macos")]
            Self::File { path, updated, .. } => vdf::atomic_write(path, updated.as_bytes()),
            #[cfg(windows)]
            Self::Registry { key, username, .. } => key.set_value("AutoLoginUser", username),
        }
    }

    pub fn restore(&self) -> io::Result<()> {
        match self {
            #[cfg(target_os = "macos")]
            Self::File {
                path,
                original: Some(content),
                ..
            } => vdf::atomic_write(path, content.as_bytes()),
            #[cfg(target_os = "macos")]
            Self::File {
                path,
                original: None,
                ..
            } => fs::remove_file(path),
            #[cfg(windows)]
            Self::Registry {
                key,
                original: Some(value),
                ..
            } => key.set_raw_value("AutoLoginUser", value),
            #[cfg(windows)]
            Self::Registry {
                key,
                original: None,
                ..
            } => key.delete_value("AutoLoginUser"),
        }
    }
}

pub(crate) fn submit(command: &mut Command) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(target_os = "macos")]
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
