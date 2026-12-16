use super::{Client, InstalledGame, LaunchTarget};
use serde::Deserialize;
use std::{
    env,
    io::{self, Read},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{HSTRING, PCWSTR},
    Win32::{
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER,
            COINIT_MULTITHREADED,
        },
        UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, AO_NONE},
    },
};

#[derive(Deserialize)]
struct Entry {
    id: String,
    name: String,
}

fn valid_aumid(id: &str) -> bool {
    let Some((family, application)) = id.split_once('!') else {
        return false;
    };
    family.contains('_')
        && !application.is_empty()
        && id.len() <= 260
        && family
            .bytes()
            .chain(application.bytes())
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn parse_list(output: &str) -> io::Result<Vec<InstalledGame>> {
    let entries: Vec<Entry> = serde_json::from_str(output.trim_start_matches('\u{feff}'))
        .map_err(|_| io::Error::other("Windows returned an unreadable package list."))?;
    Ok(entries
        .into_iter()
        .filter(|entry| valid_aumid(&entry.id) && !entry.name.trim().is_empty())
        .map(|entry| {
            let id = entry.id;
            InstalledGame::new(
                Client::Xbox,
                &id.to_ascii_lowercase(),
                entry.name,
                LaunchTarget::Xbox(id),
            )
        })
        .collect())
}

pub fn discover() -> io::Result<Vec<InstalledGame>> {
    let powershell = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("xbox_scan.ps1"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()?;
    let pipe = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("Could not read the Windows package list."))?;
    let reader = thread::spawn(move || {
        let mut output = String::new();
        pipe.take(2 * 1024 * 1024).read_to_string(&mut output)?;
        Ok::<_, io::Error>(output)
    });
    let deadline = Instant::now() + Duration::from_secs(18);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            failure => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(failure.err().unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Windows took too long to list its packages.",
                    )
                }));
            }
        }
    };
    let output = reader
        .join()
        .map_err(|_| io::Error::other("Could not read the Windows package list."))??;
    if !status?.success() {
        return Err(io::Error::other(
            "Windows PowerShell could not list installed games.",
        ));
    }
    parse_list(&output)
}

pub fn activate(aumid: &str) -> io::Result<()> {
    if !valid_aumid(aumid) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Xbox package ID.",
        ));
    }
    let id = HSTRING::from(aumid);
    // COM is initialized and released on the same blocking worker thread.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(io::Error::other)?;
        let launched = (|| {
            let manager: IApplicationActivationManager =
                CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
            manager.ActivateApplication(&id, PCWSTR::null(), AO_NONE)
        })();
        CoUninitialize();
        launched.map(|_| ()).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_package_ids_without_accepting_shell_commands() {
        let games = parse_list(r#"[{"id":"Microsoft.FixtureGame_123abc!Game","name":"Fixture Game"},{"id":"bad;whoami","name":"Rejected"}]"#).unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].id, "xbox:microsoft.fixturegame_123abc!game");
        assert!(
            matches!(&games[0].launch, LaunchTarget::Xbox(id) if id == "Microsoft.FixtureGame_123abc!Game")
        );
    }
}
