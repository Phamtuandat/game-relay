You are a senior Rust and Tauri v2 developer working on the `game-relay` repository—a cross-platform, game-centric Steam launcher that hides account switching in the background and manages local game saves.

Inspect the existing codebase first (`src-tauri/` and `src/`), preserve the current architecture and coding conventions, and implement the following upgrades incrementally.

### Phase 1: Reliability & Auto-Discovery
1. **Local Library Auto-Scanner (`vdf_parser` / library module):**
   - Automatically scan `steamapps/appmanifest_*.acf` across detected Steam library folders (`libraryfolders.vdf`) and cross-reference cached accounts from `config/loginusers.vdf`.
   - Extract `appid`, `name`, `StateFlags`, `BytesDownloaded`, and `BytesToDownload` so users can import installed games without manual AppID entry.
2. **Safe Silent Account Switching & Session Fallback:**
   - Ensure `steam -shutdown` waits until all Steam processes (`steam.exe` / `steamwebhelper.exe` or OS equivalents) fully exit and Steam Cloud sync settles before mutating `loginusers.vdf` (`MostRecent`, `AllowAutoLogin`) and Windows Registry (`HKCU\Software\Valve\Steam\AutoLoginUser`).
   - Add a launch timeout watcher (15–20s): if the target game process does not start and the app is not updating (`StateFlags != 4`), automatically bring the Steam client window to the foreground so the user can resolve expired sessions or Steam Guard prompts.
3. **Live Download/Update Progress & Artwork:**
   - Poll `appmanifest_<AppID>.acf` while launching/updating to stream download progress percentage to the frontend game card via Tauri events.
   - Fetch and cache game cover artwork (`library_600x900.jpg` / `library_hero.jpg`) from Steam CDN when adding a game.

### Phase 2: Save Engine & Unified Playtime
1. **Automated Save Snapshots:**
   - Support configurable save paths per game using cross-platform tokens (`<SteamUserData>`, `<Documents>`, `<AppData>`, `<LocalAppData>`, `<Home>`).
   - Monitor the launched game process; once the game exits cleanly, wait 3 seconds for file flush, then create a compressed `.zip` snapshot with metadata (timestamp, session duration, account used, optional user label) and a 1-click restore action (always backing up current saves before overwriting).
2. **Unified Playtime Tracking:**
   - Persist per-session and total playtime per `AppID` in local storage/SQLite so playtime remains unified across multiple Steam accounts.

### Phase 3: Multi-Account Routing & Offline Mode
1. **Account Priority & Per-Game Offline Mode:**
   - Allow mapping multiple accounts to a single game with priority ordering and automatic fallback if the primary account session fails.
   - Add a per-game `Launch in Offline Mode` toggle (`WantsOfflineMode` / `SkipOfflineModeWarning` in `loginusers.vdf`).

### Execution Rules
- Keep OS-specific logic (Windows Registry, process signals, Steam paths) strictly encapsulated behind a cross-platform Rust trait (`SteamPlatform`) with implementations for Windows, macOS, and Linux.
- Do not store plaintext passwords anywhere.
- Start by summarizing the current repo structure and proposing the exact file-by-file plan for **Phase 1**, then implement Phase 1 cleanly with error handling and unit tests for the VDF/ACF parsers.