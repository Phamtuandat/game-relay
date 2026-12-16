mod epic;
#[cfg(any(target_os = "macos", windows))]
mod gog;
#[cfg(windows)]
mod xbox;

use serde::Serialize;
use std::{collections::BTreeMap, io};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    #[default]
    Steam,
    Xbox,
    Epic,
    Gog,
}

impl Client {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Steam => "steam",
            Self::Xbox => "xbox",
            Self::Epic => "epic",
            Self::Gog => "gog",
        }
    }
}

pub fn supported() -> Vec<Client> {
    let mut clients = vec![Client::Steam, Client::Epic];
    if cfg!(any(target_os = "macos", windows)) {
        clients.push(Client::Gog);
    }
    if cfg!(windows) {
        clients.insert(1, Client::Xbox);
    }
    clients
}

pub struct InstalledGame {
    pub id: String,
    pub name: String,
    pub client: Client,
    pub launch: LaunchTarget,
}

impl InstalledGame {
    pub fn new(client: Client, key: &str, name: String, launch: LaunchTarget) -> Self {
        Self {
            id: format!("{}:{key}", client.slug()),
            name,
            client,
            launch,
        }
    }
}

#[derive(Clone)]
pub enum LaunchTarget {
    Epic(String),
    #[cfg(any(target_os = "macos", windows))]
    Gog(gog::Target),
    #[cfg(windows)]
    Xbox(String),
}

impl LaunchTarget {
    pub fn open(&self) -> io::Result<()> {
        match self {
            Self::Epic(uri) => open::that(uri).map_err(io::Error::other),
            #[cfg(any(target_os = "macos", windows))]
            Self::Gog(target) => gog::launch(target),
            #[cfg(windows)]
            Self::Xbox(aumid) => xbox::activate(aumid),
        }
    }
}

pub fn installed() -> (Vec<InstalledGame>, Option<String>) {
    let mut games = BTreeMap::new();
    let installed = epic::discover();
    #[cfg(any(target_os = "macos", windows))]
    let installed = installed.into_iter().chain(gog::discover());
    for game in installed {
        games.entry(game.id.clone()).or_insert(game);
    }
    #[cfg(windows)]
    let notice = match xbox::discover() {
        Ok(installed) => {
            for game in installed {
                games.entry(game.id.clone()).or_insert(game);
            }
            None
        }
        Err(error) => Some(format!("Could not read the Xbox PC library. {error}")),
    };
    #[cfg(not(windows))]
    let notice = None;
    (games.into_values().collect(), notice)
}
