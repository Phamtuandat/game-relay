# Game Relay

![Game Relay logo](src-tauri/icons/64x64.png)

Game Relay is a Tauri 2 desktop launcher for macOS 12.3 or later and Windows x64. Search one library, filter by game client, and launch a game from its card.

[Download Game Relay](https://github.com/Phamtuandat/game-relay/releases/latest)

Optional contributions help maintain the project. [Support Game Relay](https://gamerelay.taskhub.io.vn/support.html)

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

Review and accept the [Legal Disclaimer](DISCLAIMER.md) before using Game Relay in either launcher-dependent or launcherless mode. Acceptance is stored locally. Changes to the disclaimer or clearing local storage will prompt you again. You can review it anytime under **Library settings → About → Legal Disclaimer**.

1. Install your games through their desktop clients. Open Game Relay and refresh the library to discover them.
2. For Steam account switching, sign in to each account once in Steam with **Remember me** selected. Leave Steam’s account picker on startup disabled for background switching.
3. To add uninstalled Steam games, open **Library settings → Connect Steam account**. Sign in with a QR code or your Steam account name and password, complete Steam Guard if prompted, then select **Sync** next to the account. This works without the Steam desktop client. The **Web API key** and **Manual import** options remain available.
4. Choose a game. For Steam games, Game Relay uses the current account when it has access. When another account is needed, it restarts Steam in the background and waits for the required account before sending the launch request. For uninstalled Steam games, Game Relay sends an installation request to Steam. [Steam client launch options](https://help.steampowered.com/en/faqs/view/0188-6BB7-D467-08E1)

Game Relay retains Relay’s existing Steam library cache when you upgrade.

### App updates

Microsoft Store manages updates for Store installations. After installing a direct-download release with updater support, Game Relay checks for a new version when it opens. Select **Update → Install update** when you are ready for Game Relay to close and install the signed release. Earlier direct-download builds need one manual upgrade first.

### Game Relay Steam accounts

Game Relay uses a separate SteamKit2 connection for each account action. It restores the session from Windows Credential Manager, macOS Keychain, or the Linux desktop’s Secret Service on demand when you sync. Steam issues replacement refresh tokens when permitted. If the session expires or Steam revokes it, reconnect the account. **Remove account** clears the Game Relay credential and its authenticated library cache. You can manage server-side authorizations in the Steam Mobile app.

Steam Guard supports mobile approval and codes Steam offers by email or in the mobile app. If Steam offers an unsupported challenge, try QR sign-in. The library lists the games Steam returns for that account. Family sharing and games Steam omits from its owned-library response may need manual import. Independent sign-in provides library access. Steam handles entitlement and launching in Native Steam mode. [SteamKit2 documentation and releases](https://github.com/SteamRE/SteamKit/releases/tag/3.5.0)

### Independent downloads

Connect and sync a Steam account in Game Relay. On a game card, open **Launch options → Independent installation**, select the account, and choose **Check download availability**. Game Relay checks the account’s current Steam licenses and requests access to the public manifests for the matching depots. No Steam desktop client or Web API key is required. Game Relay rechecks access when you start or resume a download.

Use **Pause** to keep partial files and **Resume** to continue after a pause, network failure, or app restart. **Cancel download** removes the partial files for that attempt. **Check for updates** compares the available build with the installed one. Game Relay checks disk space, verifies Steam’s whole-file hashes, and keeps the previous installation available until the update is verified. Temporary files can require space in addition to the final install size.

Independent game files live under Game Relay’s `steam-content` application-data folder. The download engine uses HTTPS Steam content servers and its own installation registry, so Steam can continue running under another account. Independent installation and Silent compatibility are separate. Games that need Steam still use their Native Steam installation to launch.

Independent downloads target entitled current public builds, the current platform and architecture, and English or language-neutral depots. Borrowed licenses, private and beta branches, Windows builds for Proton, shared redistributable installers, symlinked manifests, and layouts with conflicting depot files are outside the supported scope. Game Relay uses SteamKit2 directly and reuses the saved Game Relay session. DepotDownloader informed the entitlement and SteamPipe evaluation. [SteamKit2](https://github.com/SteamRE/SteamKit/releases/tag/3.5.0) · [DepotDownloader](https://github.com/SteamRE/DepotDownloader)

### Steam launch modes

Open **Launch options** on a Steam game card to choose its preferred mode. **Native Steam** is the default and uses Steam for sign-in, entitlement checks, installation, updates, and launch. **Silent** starts a verified standalone build with its own settings and saves. If that build is unavailable, Game Relay offers **Use Native Steam once** and keeps your saved preference.

Silent currently supports **OpenTTD** on Windows x64, Windows ARM64 when Game Relay is built for ARM64, and Linux x64. Download and extract the [official OpenTTD 15.3 archive](https://github.com/OpenTTD/OpenTTD/releases/tag/15.3) outside the Steam library. On the OpenTTD card, open **Launch options → Use standalone build** and choose the executable listed in the dialog. OpenTTD can download its free base graphics on first launch. [OpenTTD installation guide](https://wiki.openttd.org/en/Manual/Installation)

Silent can run while Steam is signed in to a different account or running another game. Close an existing OpenTTD session before opening a second one. Use **Silent saves** in Launch options to back up or restore the standalone save folder through Save Vault. Other Steam titles and macOS currently use Native Steam. Xbox PC, Epic Games, and GOG use their existing launch paths.

Steam games appear automatically from the default library and additional folders registered with Steam. Active downloads and updates show their progress on the game card. Game Relay caches Steam cover and hero artwork on the device.

Before switching accounts, Game Relay requests a normal Steam shutdown and waits for the client and its helpers to exit. It then checks that Steam’s sign-in file and local cloud log have stopped changing. If Steam needs attention during sign-in, or if a game stays idle for about 18 seconds outside an update, Game Relay asks Steam to foreground its window. The shutdown check observes local Steam activity. Steam handles cloud synchronization. [Steam Cloud documentation](https://partner.steamgames.com/doc/features/cloud)

## Back up game progress

1. Close the game. Open **Save Vault** from the sidebar or use the archive button on a game card. Choose a save profile or name a new one. Use separate profiles for playthroughs you want to keep apart.
2. Select **Back up folder** for a dedicated save directory or **Back up file** for a single save file. Choose the location the game actually uses. Each backup creates a separate version in Game Relay’s vault.
3. Select **Restore** on a version and choose the destination used by the target installation or account. Restoring a folder replaces the whole selected folder. Game Relay keeps its previous contents as a **Before restore** backup.

The vault works with local save files on macOS and Windows without a game client sign-in. Use **Backup location → Choose vault folder** to store backups in a shared folder or on an external drive. On another computer, choose that same parent folder to open its `Game Relay Saves` vault. Switching locations opens a different vault. Backups are manual, and a restore requires compatible save files. Progress held only on a game server, and saves tied to an account or incompatible edition, cannot be transferred through the vault.

## Windows smoke test

- **Xbox PC** — Palworld opened from its library card. Windows exposes the title as **Pal** in Game Relay.
- **Steam, same account** — Goose Goose Duck started and relaunched with the same Steam client process.
- **Steam, second account** — Selecting The Last of Us Part II Remastered switched to the other saved account and sent the installation request. The installation was incomplete on the test PC, so this check covered the account switch and install handoff.

## Develop and build

Install Node.js 22.12 or later, npm, stable Rust, the .NET 10 SDK, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS. Desktop packages include the authentication runtime. The independent authentication feature on macOS and Linux follows [.NET runtime support](https://github.com/dotnet/core/blob/main/release-notes/10.0/supported-os.md).

```sh
npm ci
npm run tauri dev
```

`npm run dev` opens the browser preview with sample games from all four clients. The desktop app also offers the preview when the library is empty.

Linux source builds include a Steam adapter for native and Flatpak installations. The downloadable builds listed above target macOS and Windows.

```sh
# macOS, Apple Silicon and Intel in one disk image for local testing
rustup target add aarch64-apple-darwin x86_64-apple-darwin
APPLE_SIGNING_IDENTITY=- npm run tauri build -- --target universal-apple-darwin --bundles app,dmg

# Windows x64, from a Windows development machine
npm run tauri build -- --bundles nsis
```

Tauri writes packages under `src-tauri/target`, in the relevant `release/bundle` directory. Apply macOS signing and notarization or Windows code signing before distributing a public release.

The tagged release workflow uses `src-tauri/tauri.release.conf.json` to generate signed standalone updater artifacts and publishes them with `latest.json`. GitHub Actions uses `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` as secrets. Retain a protected backup of the private key and its password because installed clients trust its corresponding public key. The regular local build and MSIX workflow do not need these secrets.

### Continuous integration and releases

GitHub Actions runs **Desktop CI** on pull requests targeting `main` and on pushes to `main`. The Windows x64 and macOS jobs build the frontend and run the browser, Tauri, and Steam authentication helper tests. You can also run the workflow manually from the Actions tab.

To publish a release, update the version in `package.json`, `package-lock.json`, `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`, and `src-tauri/Cargo.lock`. Merge the version bump into `main`, then create and push a matching annotated tag, such as `v0.4.1`, on that commit.

```sh
git switch main
git pull --ff-only origin main
git tag -a v0.4.1 -m "Game Relay v0.4.1"
git push origin refs/tags/v0.4.1
```

**Publish Game Relay** validates the tag and reruns Desktop CI on the tagged commit. After both platforms pass, it builds the Windows x64 NSIS installer and macOS universal DMG, signs the updater artifacts, and publishes them with `latest.json` and `SHA256SUMS.txt` on GitHub Releases. Use `sha256sum -c SHA256SUMS.txt` on Linux or `shasum -a 256 -c SHA256SUMS.txt` on macOS to verify the downloaded assets.

### Custom install locations

- Set `RELAY_STEAM_DIR` to the Steam data directory. On macOS, set `RELAY_STEAM_APP` to the absolute path to `Steam.app` when it is outside the standard Applications folders.
- Set `GAME_RELAY_EPIC_MANIFESTS` to the directory containing Epic Launcher `.item` manifests.
- On macOS, set `GAME_RELAY_GOG_GAMES` to additional directories to scan for GOG app bundles. Separate multiple directories with `:`.

### Build and test

The disclaimer tests use installed Google Chrome by default. Set `BROWSER_CHANNEL=msedge` to use Microsoft Edge.

```sh
npm run build
npm test
cargo test --locked --manifest-path src-tauri/Cargo.toml
dotnet run --project steam-auth/tests/GameRelay.SteamAuth.Tests.csproj --configuration Release
```
