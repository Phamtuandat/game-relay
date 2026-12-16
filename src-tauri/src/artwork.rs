use crate::{library::Game, vdf::atomic_write};
use reqwest::{redirect::Policy, Client};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Semaphore;

const CAPSULE: &str = "library_600x900.jpg";
const HERO: &str = "library_hero.jpg";
const MAX_BYTES: usize = 10 * 1024 * 1024;
const CDN: &str = "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps";

pub struct State {
    client: Option<Client>,
    queued: Mutex<HashSet<u32>>,
    slots: Semaphore,
}

impl Default for State {
    fn default() -> Self {
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(Policy::none())
                .build()
                .ok(),
            queued: Mutex::default(),
            slots: Semaphore::new(4),
        }
    }
}

#[derive(Clone, Default, Serialize)]
pub struct Artwork {
    capsule: Option<PathBuf>,
    hero: Option<PathBuf>,
}

impl Artwork {
    fn cached(directory: &Path) -> Self {
        let file = |name| {
            let path = directory.join(name);
            fs::symlink_metadata(&path)
                .ok()
                .filter(|metadata| metadata.is_file())
                .map(|_| path)
        };
        Self {
            capsule: file(CAPSULE),
            hero: file(HERO),
        }
    }

    fn available(&self) -> bool {
        self.capsule.is_some() || self.hero.is_some()
    }

    fn complete(&self) -> bool {
        self.capsule.is_some() && self.hero.is_some()
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtworkUpdate {
    app_id: u32,
    artwork: Artwork,
}

pub fn populate(app: &AppHandle, games: &mut [Game]) {
    let Ok(root) = app.path().app_cache_dir() else {
        return;
    };
    let root = root.join("steam-art");
    let missing = games.iter_mut().filter_map(|game| {
        let id = game.app_id?;
        let art = Artwork::cached(&root.join(id.to_string()));
        let missing = !art.complete();
        game.artwork = art.available().then_some(art);
        missing.then_some(id)
    });
    enqueue(app, missing);
}

pub fn enqueue(app: &AppHandle, ids: impl IntoIterator<Item = u32>) {
    let Ok(root) = app.path().app_cache_dir() else {
        return;
    };
    let root = root.join("steam-art");
    let state = app.state::<State>();
    let Ok(mut queued) = state.queued.lock() else {
        return;
    };
    for id in ids {
        let directory = root.join(id.to_string());
        if queued.insert(id) && !Artwork::cached(&directory).complete() {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<State>();
                let (Some(client), Ok(_permit)) = (&state.client, state.slots.acquire().await)
                else {
                    return;
                };
                if fs::create_dir_all(&directory).is_err() {
                    return;
                }
                let capsule = fetch(client, id, CAPSULE, &directory).await;
                let hero = fetch(client, id, HERO, &directory).await;
                if capsule.unwrap_or(false) || hero.unwrap_or(false) {
                    let artwork = Artwork::cached(&directory);
                    let _ = app.emit(
                        "steam-artwork-ready",
                        ArtworkUpdate {
                            app_id: id,
                            artwork,
                        },
                    );
                }
            });
        }
    }
}

async fn fetch(client: &Client, id: u32, name: &str, directory: &Path) -> io::Result<bool> {
    let path = directory.join(name);
    if path.is_file() {
        return Ok(false);
    }
    let response = client
        .get(format!("{CDN}/{id}/{name}"))
        .send()
        .await
        .map_err(io::Error::other)?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|length| length > MAX_BYTES as u64)
    {
        return Ok(false);
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Ok(false);
        }
        bytes.extend_from_slice(&chunk);
    }
    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return Ok(false);
    }
    tauri::async_runtime::spawn_blocking(move || atomic_write(&path, &bytes))
        .await
        .map_err(io::Error::other)??;
    Ok(true)
}
