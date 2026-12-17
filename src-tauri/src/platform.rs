// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
#[cfg(unix)]
use crate::vdf;
#[cfg(unix)]
use std::fs;
use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use sysinfo::{Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

#[cfg_attr(target_os = "linux", path = "platform/linux.rs")]
#[cfg_attr(target_os = "macos", path = "platform/macos.rs")]
#[cfg_attr(windows, path = "platform/windows.rs")]
mod native;
#[cfg(unix)]
mod unix_registry;

#[derive(Clone)]
pub struct Steam {
    pub root: PathBuf,
    native: native::NativeSteam,
}

pub struct ClientStatus {
    pub running: bool,
    pub helpers_running: bool,
    pub started: u64,
    pub active_user: Option<u32>,
}

enum ClientProcess {
    Main,
    Helper,
}

trait SteamPlatform: Sized {
    fn detect() -> Option<(PathBuf, Self)>;
    fn process(&self, root: &Path, process: &Process) -> Option<ClientProcess>;
    fn active_user(&self, root: &Path, pids: &[u32]) -> Option<u32>;
    fn stop(&self) -> io::Result<()>;
    fn start(&self, background: bool) -> io::Result<()>;
    fn foreground(&self) -> io::Result<()>;
    fn open_game(&self, app_id: u32, installed: bool) -> io::Result<()>;
    fn prepare_autologin(&self, root: &Path, username: &str) -> io::Result<StartupPreference>;

    fn running_app(&self, _root: &Path) -> Option<u32> {
        None
    }

    fn game_refresh(&self, refresh: ProcessRefreshKind) -> ProcessRefreshKind {
        refresh
    }

    fn process_app_id(&self, _process: &Process) -> Option<u32> {
        None
    }
}

pub enum StartupPreference {
    #[cfg(unix)]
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
    pub fn detect() -> Option<Self> {
        let (root, native) = native::NativeSteam::detect()?;
        Some(Self { root, native })
    }

    pub fn login_file(&self) -> PathBuf {
        self.root.join("config/loginusers.vdf")
    }

    pub fn status(&self) -> ClientStatus {
        let system = processes(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always));
        let mut pids = Vec::new();
        let mut started = None::<u64>;
        let mut helpers_running = false;
        for process in system
            .processes()
            .values()
            .filter(|process| is_live(process))
        {
            match self.native.process(&self.root, process) {
                Some(ClientProcess::Main) => {
                    pids.push(process.pid().as_u32());
                    let time = process.start_time();
                    if time != 0 {
                        started = Some(started.map_or(time, |previous| previous.min(time)));
                    }
                }
                Some(ClientProcess::Helper) => helpers_running = true,
                None => {}
            }
        }
        let running = !pids.is_empty();
        let active_user = running
            .then(|| self.native.active_user(&self.root, &pids))
            .flatten()
            .filter(|id| *id != 0);
        ClientStatus {
            running,
            helpers_running,
            started: started.unwrap_or_default(),
            active_user,
        }
    }

    pub fn running_app(&self) -> Option<u32> {
        self.native.running_app(&self.root)
    }

    pub fn game_started(&self, app_id: u32, install_dir: Option<&Path>) -> bool {
        self.running_app() == Some(app_id) || self.game_processes(&[app_id], install_dir)
    }

    pub fn game_processes<'a>(
        &self,
        app_ids: &[u32],
        install_dirs: impl IntoIterator<Item = &'a Path>,
    ) -> bool {
        if app_ids.is_empty() {
            return false;
        }
        let directories: Vec<_> = install_dirs
            .into_iter()
            .filter_map(|path| dunce::canonicalize(path).ok())
            .collect();
        let refresh = self
            .native
            .game_refresh(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always));
        processes(refresh).processes().values().any(|process| {
            is_live(process)
                && (self
                    .native
                    .process_app_id(process)
                    .is_some_and(|id| app_ids.contains(&id))
                    || (!directories.is_empty()
                        && process
                            .exe()
                            .and_then(|path| dunce::canonicalize(path).ok())
                            .is_some_and(|path| {
                                directories.iter().any(|dir| path.starts_with(dir))
                            })))
        })
    }

    pub fn stop(&self) -> io::Result<()> {
        self.native.stop()
    }

    pub fn start(&self, background: bool) -> io::Result<()> {
        self.native.start(background)
    }

    pub fn foreground(&self) -> io::Result<()> {
        self.native.foreground()
    }

    pub fn open_game(&self, app_id: u32, installed: bool) -> io::Result<()> {
        self.native.open_game(app_id, installed)
    }

    pub fn prepare_autologin(&self, username: &str) -> io::Result<StartupPreference> {
        self.native.prepare_autologin(&self.root, username)
    }
}

fn processes(refresh: ProcessRefreshKind) -> System {
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
    system
}

fn is_live(process: &Process) -> bool {
    !matches!(
        process.status(),
        ProcessStatus::Zombie | ProcessStatus::Dead
    )
}

pub(crate) fn process_in_directory(directory: &Path) -> bool {
    let directory = dunce::canonicalize(directory).unwrap_or_else(|_| directory.to_owned());
    processes(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always))
        .processes()
        .values()
        .any(|process| {
            is_live(process)
                && process
                    .exe()
                    .and_then(|path| dunce::canonicalize(path).ok())
                    .is_some_and(|path| path.starts_with(&directory))
        })
}

pub(crate) fn process_named(name: &str) -> bool {
    processes(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always))
        .processes()
        .values()
        .any(|process| {
            is_live(process)
                && (process.name().eq_ignore_ascii_case(name)
                    || process
                        .exe()
                        .and_then(Path::file_name)
                        .is_some_and(|file| file.eq_ignore_ascii_case(name)))
        })
}

pub(crate) fn process_executable(executable: &Path) -> bool {
    processes(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always))
        .processes()
        .values()
        .any(|process| {
            is_live(process)
                && process
                    .exe()
                    .and_then(|path| dunce::canonicalize(path).ok())
                    .as_deref()
                    == Some(executable)
        })
}

fn process_name(process: &Process) -> Cow<'_, str> {
    process.name().to_string_lossy()
}

fn belongs_to(process: &Process, directory: &Path) -> bool {
    // A recognized Steam process with an inaccessible executable still blocks a silent switch.
    process.exe().is_none_or(|path| {
        dunce::canonicalize(path)
            .unwrap_or_else(|_| path.to_owned())
            .starts_with(directory)
    })
}

#[cfg(unix)]
fn game_uri(app_id: u32, installed: bool) -> String {
    let action = if installed { "rungameid" } else { "install" };
    format!("steam://{action}/{app_id}")
}

impl StartupPreference {
    pub fn apply(&self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::File { path, updated, .. } => vdf::atomic_write(path, updated.as_bytes()),
            #[cfg(windows)]
            Self::Registry { key, username, .. } => key.set_value("AutoLoginUser", username),
        }
    }

    pub fn restore(&self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::File {
                path,
                original: Some(content),
                ..
            } => vdf::atomic_write(path, content.as_bytes()),
            #[cfg(unix)]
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
