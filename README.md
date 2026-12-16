# Game Relay

![Game Relay logo](src-tauri/icons/64x64.png)

Game Relay is a Tauri 2 desktop launcher for macOS 12.3 or later and Windows x64. Search one library, filter by game client, and launch a game from its card.

[Download Game Relay](https://github.com/Phamtuandat/game-relay/releases/latest)

![Game Relay on Windows with the unified library and Steam account filters](docs/images/game-relay-windows.png)

*Game Relay v0.2.0 on Windows 11 with anonymized Steam profile labels.*

[Open the full-size Windows screenshot](https://github.com/Phamtuandat/game-relay/blob/main/docs/images/game-relay-windows.png)

| Client | Windows | macOS | Library and launch behavior |
| --- | --- | --- | --- |
| Steam | Yes | Yes | Installed games, local play history, and optional owned-library sync. Game Relay can switch between remembered Steam accounts in the background. |
| Xbox PC | Yes | — | Discovers locally registered Xbox PC and PC Game Pass games with Xbox or GDK package metadata. Windows activates the game under the existing Xbox session. |
| Epic Games | Yes | Yes | Reads installed game manifests and requests a background launch through the Epic Games Launcher. |
| GOG | Yes | Yes | Finds registered GOG games on Windows and GOG app bundles on macOS. Windows uses Galaxy when available and can open a registered game executable. macOS opens the game’s app bundle. |

Xbox PC, Epic, and GOG integration covers installed games. Manage their sign-ins, licenses, downloads, and updates in the corresponding clients. Xbox PC support uses Windows package activation. [Microsoft application activation](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-iapplicationactivationmanager-activateapplication)

Epic’s launcher can still display a prompt when it needs your attention. [Epic Games protocol activation](https://assets-unreal2-epic-prod-us2.s3.dualstack.us-east-1.amazonaws.com/original/4X/f/c/4/fc4342c50e1a0abf34943e019ee90bacccc62950.pdf)

## Use Game Relay

1. Install your games through their desktop clients. Open Game Relay and refresh the library to discover them.
2. For Steam account switching, sign in to each account once in Steam with **Remember me** selected. Leave Steam’s account picker on startup disabled for background switching.
3. To add uninstalled Steam games, open **Library settings** and sync each account with a [Steam Web API key](https://steamcommunity.com/dev/apikey). Steam returns the games the key can access. Use **Manual import** to assign missing titles with one `AppID, Game name` per line. The imported library is saved locally and closing the dialog clears the key. [Steam GetOwnedGames documentation](https://partner.steamgames.com/doc/webapi/IPlayerService#GetOwnedGames)
4. Choose a game. For Steam games, Game Relay uses the current account when it has access. When another account is needed, it restarts Steam in the background and waits for the required account before sending the launch request. For uninstalled Steam games, Game Relay sends an installation request to Steam. [Steam client launch options](https://help.steampowered.com/en/faqs/view/0188-6BB7-D467-08E1)

Game Relay retains Relay’s existing Steam library cache when you upgrade. Game artwork for Steam titles and the sample library loads from Steam’s content delivery network.

## Windows smoke test

- **Xbox PC** — Palworld opened from its library card. Windows exposes the title as **Pal** in Game Relay.
- **Steam, same account** — Goose Goose Duck started and relaunched with the same Steam client process.
- **Steam, second account** — Selecting The Last of Us Part II Remastered switched to the other saved account and sent the installation request. The installation was incomplete on the test PC, so this check covered the account switch and install handoff.

## Develop and build

Install Node.js 22.12 or later, npm, stable Rust, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS.

```sh
npm ci
npm run tauri dev
```

`npm run dev` opens the browser preview with sample games from all four clients. The desktop app also offers the preview when the library is empty.

```sh
# macOS, Apple Silicon and Intel in one disk image for local testing
rustup target add aarch64-apple-darwin x86_64-apple-darwin
APPLE_SIGNING_IDENTITY=- npm run tauri build -- --target universal-apple-darwin --bundles app,dmg

# Windows x64, from a Windows development machine
npm run tauri build -- --bundles nsis
```

Tauri writes packages under `src-tauri/target`, in the relevant `release/bundle` directory. Apply macOS signing and notarization or Windows code signing before distributing a public release.

### Custom install locations

- Set `RELAY_STEAM_DIR` to the Steam data directory. On macOS, set `RELAY_STEAM_APP` to the absolute path to `Steam.app` when it is outside the standard Applications folders.
- Set `GAME_RELAY_EPIC_MANIFESTS` to the directory containing Epic Launcher `.item` manifests.
- On macOS, set `GAME_RELAY_GOG_GAMES` to additional directories to scan for GOG app bundles. Separate multiple directories with `:`.

```sh
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
```
