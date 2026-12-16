# Relay

Relay is a Tauri 2 desktop launcher for macOS 12.3 or later and Windows x64. It groups games from your saved Steam accounts into one searchable library and lets you launch from a single card.

## Use Relay

1. Sign in to each account in the Steam desktop client and select **Remember me**. Leave Steam’s account picker on startup disabled if you want background switching.
2. Open Relay and refresh the library. Relay reads installed game manifests and per-account play history from Steam’s local files.
3. To add uninstalled games, open **Library settings** and sync each account with a [Steam Web API key](https://steamcommunity.com/dev/apikey). Steam returns the games that the key can access. Use **Manual import** to assign missing titles with one `AppID, Game name` per line. Relay stores the imported library locally and clears the key when you close the dialog. [Steam GetOwnedGames documentation](https://partner.steamgames.com/doc/webapi/IPlayerService#GetOwnedGames)
4. Choose a game. Relay uses the current account when it has access. If another account is needed, Relay asks Steam to close, starts it in the background with the saved sign-in, and waits for that account to be confirmed before sending the launch request. An uninstalled game opens Steam’s installation dialog.

Steam controls licenses, platform compatibility, updates, and Steam Guard. If Steam needs your attention during a launch, complete its prompt and try again. Valve documents background startup through the `-silent` flag. [Steam client launch options](https://help.steampowered.com/en/faqs/view/0188-6BB7-D467-08E1)

## Develop and build

Install Node.js 22.12 or later, npm, stable Rust, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS.

```sh
npm ci
npm run tauri dev
```

`npm run dev` opens the browser preview with sample accounts and games. The preview can also be opened from the desktop app when Steam is unavailable.

```sh
# macOS, Apple Silicon and Intel in one disk image for local testing
rustup target add aarch64-apple-darwin x86_64-apple-darwin
APPLE_SIGNING_IDENTITY=- npm run tauri build -- --target universal-apple-darwin --bundles app,dmg

# Windows x64, from a Windows development machine
npm run tauri build -- --bundles nsis
```

Tauri writes packages under `src-tauri/target`, in the relevant `release/bundle` directory. Apply macOS signing and notarization or Windows code signing before distributing a public release.

For custom Steam installs, set `RELAY_STEAM_DIR` to the Steam data directory and, on macOS, `RELAY_STEAM_APP` to the absolute path to `Steam.app`. Relay uses these values when it starts.

```sh
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
```

Game artwork loads from Steam’s content delivery network.
