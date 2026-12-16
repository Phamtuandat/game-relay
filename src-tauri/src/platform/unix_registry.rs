use super::StartupPreference;
use crate::vdf;
use std::{fs, io, path::Path};

pub(super) fn active_user(root: &Path, pids: &[u32]) -> Option<u32> {
    let registry = vdf::load(&root.join("registry.vdf")).ok()?;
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

pub(super) fn prepare_autologin(root: &Path, username: &str) -> io::Result<StartupPreference> {
    let path = root.join("registry.vdf");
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
