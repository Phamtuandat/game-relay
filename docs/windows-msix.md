# Windows MSIX packaging

The MSIX contains the existing Game Relay x64 Release executable, its embedded Tauri UI, and the self-contained `win-x64` Steam authentication helper under `auth-bin\win-x64`. The existing NSIS installer remains available through the Windows release workflow and `npm run tauri build -- --ci --target x86_64-pc-windows-msvc --bundles nsis`.

## Build an unsigned package

Use Windows x64 with Node.js and `npm ci`, Rust with `x86_64-pc-windows-msvc`, the MSVC C++ build tools, the .NET 10 SDK, and a current Windows 11 SDK with MakeAppx and SignTool. The script finds the newest installed x64 SDK tools or accepts their directory in `-SdkBinPath`.

```powershell
npm ci
.\scripts\build-msix.ps1
```

The default mode uses the development identity and produces an unsigned validation package in `src-tauri\target\msix`. The script calls `MakeAppx pack` with schema and semantic validation enabled, unpacks the result, and checks every staged file byte-for-byte by SHA-256. It checks x64 PE headers on both executables and requires the self-contained runtime files and SteamKit notices. Use `-SkipBuild` only with an existing Release build and matching `win-x64` sidecar. [Microsoft’s MakeAppx reference](https://learn.microsoft.com/en-us/windows/msix/package/create-app-package-with-makeappx-tool)

The **Windows MSIX** GitHub Actions workflow runs browser, Rust, and Steam sidecar tests on Windows, builds and validates the unsigned MSIX, and exercises signing with an ephemeral certificate. It uploads the unsigned MSIX and checksum as workflow artifacts. A manual run can supply the Store identity. The MSIX workflow has read-only repository permissions and has no publishing step.

## Sign and install for development

Run the following on a Windows development machine or disposable VM. The private key stays in the current user's Personal certificate store. The packaging script does not add the certificate to any trust store. Reuse the same certificate and identity for development upgrade tests.

```powershell
$publisher = 'CN=Game Relay Development'
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $publisher `
  -KeyExportPolicy NonExportable -CertStoreLocation 'Cert:\CurrentUser\My'
$package = '.\src-tauri\target\msix\GameRelay.Msix.Dev_1.0.0.0_x64_development.msix'
.\scripts\build-msix.ps1 -Mode Development -Publisher $publisher -SigningThumbprint $cert.Thumbprint
Export-Certificate -Cert $cert -FilePath "$env:TEMP\GameRelay-MSIX-Development.cer"
```

On the test VM only, use an elevated shell to import the public certificate into `Cert:\LocalMachine\TrustedPeople`. Then verify the signature and install the signed MSIX under the standard user account under test. Keep Defender, SmartScreen, UAC, signature enforcement, and execution policy enabled. Remove the test certificate and package when testing is finished or revert the VM snapshot. [Microsoft’s signing guide](https://learn.microsoft.com/en-us/windows/msix/package/sign-msix-package-guide), [Microsoft’s package trust guidance](https://learn.microsoft.com/en-us/windows/win32/appxpkg/how-to-troubleshoot-app-package-signature-errors)

```powershell
# Elevated on the disposable VM only
Import-Certificate -FilePath "$env:TEMP\GameRelay-MSIX-Development.cer" -CertStoreLocation 'Cert:\LocalMachine\TrustedPeople'

# Back in the test user's normal shell with the SDK x64 tools on PATH
signtool.exe verify /pa "$package"
Add-AppxPackage -Path "$package"
```

## Prepare a Partner Center submission

1. Reserve the app name in Partner Center. Copy the package name, publisher distinguished name, and publisher display name exactly from **Product identity**. Set `DisplayName` to the reserved display name. Assign a four-part Store version with a nonzero major and a zero fourth component. For example, the application can remain at `0.4.0` while its first Store package uses `1.0.0.0`. Increase the Store version for updates. [Store readiness checklist](https://learn.microsoft.com/en-us/windows/apps/publish/store-readiness-checklist), [Package version rules](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/app-package-requirements)
2. Run the command below with your actual identity, or manually dispatch **Windows MSIX** with `store_package` selected and the same values. Upload the resulting `*_x64_store.msix` to the submission's **Packages** page. Microsoft signs the submitted MSIX for Store distribution. [Package upload](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/upload-app-packages), [Store certification and signing](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/app-certification-process)
3. Provide the listing, screenshots, age rating, and a public privacy policy covering Steam credentials and tokens, account and library data, and relevant external endpoints. Describe the `runFullTrust` capability and how reviewers can test both launch modes. Provide any permitted test account details privately through Partner Center, including how reviewers can complete Steam Guard. For manual submissions, you can select a publishing hold before submitting. [Store policies](https://learn.microsoft.com/en-us/windows/apps/publish/store-policies), [Certification notes and publishing holds](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/manage-submission-options)

```powershell
.\scripts\build-msix.ps1 -Mode Store -PackageName '<Package identity name>' `
  -Publisher '<Publisher distinguished name>' -PublisherDisplayName '<Publisher display name>' `
  -DisplayName '<Reserved app display name>' -PackageVersion '1.0.0.0'
```

## Publish updates from GitHub Actions

Complete the first Microsoft Store publication of Game Relay in Partner Center. For later versions, the **Microsoft Store** workflow runs Windows tests, builds the x64 MSIX, and checks its identity and checksum. When **Submit to Partner Center and publish after Microsoft certification** is selected, it uploads the package and submits it for certification. Partner Center publishes the update when certification succeeds. [Microsoft Store submission API](https://learn.microsoft.com/en-us/windows/uwp/monetize/manage-app-submissions)

### Connect Partner Center once

1. In Partner Center, associate a Microsoft Entra application with your developer account and assign it the **Manager** role for Store submissions. Generate a client secret and copy the **value** along with the tenant ID and application (client) ID. [Microsoft Entra setup for Store submissions](https://learn.microsoft.com/en-us/windows/uwp/monetize/create-and-manage-submissions-using-windows-store-services)
2. Open the [`microsoft-store` GitHub environment](https://github.com/Phamtuandat/game-relay/settings/environments). Add `STORE_TENANT_ID`, `STORE_CLIENT_ID`, and `STORE_CLIENT_SECRET` as environment secrets. Only `main` can deploy through this environment.
3. In the same environment, add `STORE_PRODUCT_ID` as an environment variable. Use the **Store ID** from **Game Relay → Product management → Product identity** in Partner Center. The build already uses the registered package identity `PhamTuanDat.GameRelay`.

### Run a Store update

Open **Actions → Microsoft Store → Run workflow**, select `main`, and enter a four-part version higher than the current x64 Store package. Keep the last component at zero. Select **Submit to Partner Center and publish after Microsoft certification** to upload and submit. Leave it unchecked to build and verify the MSIX and download it under **Artifacts**.

```sh
gh workflow run microsoft-store.yml --ref main \
  -f package_version=1.0.2.0 -f publish_to_store=true
```

The workflow replaces the published x64 MSIX in a new submission and copies the existing listing, certification notes, pricing, and other packages. If an existing draft or in-progress submission blocks the request, check Partner Center before rerunning. The Actions log records the new submission ID and its status when Partner Center accepts it. Track certification and publication in Partner Center.

## Compatibility audit

| Area | Packaging behavior and certification checks |
| --- | --- |
| Platform and runtime | This MSIX targets x64 Windows 11 starting at build 22000 and uses the system Evergreen WebView2 Runtime. Verify launch on the oldest supported test image and on a clean current image, including an enterprise image if it removes WebView2. The MSIX has no WebView2 installer or system bootstrapper. |
| Desktop privileges and registry | The manifest declares `win32App`, medium integrity, and `runFullTrust`. This packaged desktop model preserves access to the existing per-user Steam registry preference used by Native Steam mode. All operations still run with the user's permissions. Explain this access and the child processes in the restricted capability review. Verify actual account switching and restoration with Steam installed under a standard user. |
| USB, HID, hardware SDKs, and drivers | Game Relay has no direct USB/HID interface, vendor hardware SDK, or driver installation. Games, game clients, and their anti-cheat components can have their own device and driver requirements. Verify affected titles through their supported client workflow. |
| Services, startup, and background work | Game Relay registers no services, scheduled tasks, or startup entries. It starts the bundled SteamKit helper on demand, and invokes Windows PowerShell to read the installed Xbox package list. Verify Xbox discovery under managed PowerShell policies. Existing process monitoring and downloads are scoped to the desktop app and its child processes. |
| Data and side-by-side installs | Package files under `WindowsApps` are read-only. Game Relay uses its existing per-user data directories, Save Vault paths, and Windows Credential Manager service name. Check first launch, upgrade, uninstall, and coexistence with the NSIS build using disposable data. Review which external saves, downloads, and credentials remain after removal. |
| Game clients and content | Check Steam, Xbox, Epic, and GOG discovery and launch on a representative PC. Use an authorized test account for Steam sign-in, entitlement checks, downloading, and launch with Steam closed and with another account active. An eligible game has yet to complete a real independent download in prior testing. Resolve that acceptance test before submission. |
| Third-party rights | Confirm that Valve and the other services permit the distribution and functionality being submitted. Disclose standalone Steam authentication, licensed content downloads, external game launches, and any third-party brand assets. Microsoft must review the app under its Store policies. |

The desktop runtime choice follows Microsoft's packaged process model, and `runFullTrust` is the restricted capability needed for a medium-integrity desktop app. [Packaged process models](https://devblogs.microsoft.com/insidemsix/types-of-packaged-applications/), [Capability declarations](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/app-capability-declarations), [WebView2 Runtime distribution](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)

Run the Windows App Certification Kit against the signed, installed test package in an interactive Windows session. Review the XML report before submission. The automated pack, unpack, and signing checks supplement this certification run. [Windows App Certification Kit](https://learn.microsoft.com/en-us/windows/uwp/debug-test-perf/windows-app-certification-kit)

```powershell
$wack = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\App Certification Kit\appcert.exe'
$installed = Get-AppxPackage -Name 'GameRelay.Msix.Dev'
& $wack reset
& $wack test -packagefullname $installed.PackageFullName -reportoutputpath "$env:TEMP\GameRelay-WACK.xml"
```
