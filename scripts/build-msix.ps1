#Requires -Version 5.1
[CmdletBinding()]
param(
    [ValidateSet('Validation', 'Development', 'Store')]
    [string] $Mode = 'Validation',
    [ValidatePattern('\A[A-Za-z0-9.-]{3,50}\z')]
    [string] $PackageName = 'GameRelay.Msix.Dev',
    [string] $Publisher = 'CN=Game Relay Development',
    [string] $PublisherDisplayName = 'Game Relay Development',
    [string] $DisplayName = 'Game Relay',
    [string] $PackageVersion = '1.0.0.0',
    [ValidatePattern('\A[0-9A-Fa-f]{40}\z')]
    [string] $SigningThumbprint,
    [string] $SdkBinPath,
    [string] $OutputDirectory,
    [switch] $SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') { throw 'MSIX packaging requires Windows and the x64 Windows SDK tools.' }
if ($Mode -eq 'Store') {
    foreach ($field in 'PackageName', 'Publisher', 'PublisherDisplayName', 'DisplayName', 'PackageVersion') {
        if (-not $PSBoundParameters.ContainsKey($field)) { throw "Store mode requires -$field from the submission configuration." }
    }
    if ($PackageName -eq 'GameRelay.Msix.Dev' -or $Publisher -eq 'CN=Game Relay Development') {
        throw 'Store mode requires the reserved identity and publisher from Partner Center.'
    }
}
if (($Mode -eq 'Development') -ne [bool]$SigningThumbprint) {
    throw 'Supply -SigningThumbprint for Development only. Validation and Store packages are unsigned.'
}
if ($PackageVersion -notmatch '\A[1-9][0-9]{0,4}\.(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\z' -or
    @($PackageVersion.Split('.') | Where-Object { [int]$_ -gt 65535 }).Count -ne 0 -or
    ($Mode -eq 'Store' -and -not $PackageVersion.EndsWith('.0'))) {
    throw 'Use a four-part MSIX version with a nonzero major, each component at most 65535 and a Store revision of 0.'
}
foreach ($value in $Publisher, $PublisherDisplayName, $DisplayName) {
    if ([string]::IsNullOrWhiteSpace($value) -or $value -ne $value.Trim()) { throw 'Supply nonempty identity and display values without leading or trailing whitespace.' }
}

if (-not $SdkBinPath) {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $sdk = Get-ChildItem -LiteralPath $kits -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^10\.\d+\.\d+\.\d+$' -and (Test-Path -LiteralPath (Join-Path $_.FullName 'x64\makeappx.exe')) } |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
    if (-not $sdk) { throw 'Install the Windows SDK packaging tools, or pass the SDK x64 tools directory via -SdkBinPath.' }
    $SdkBinPath = Join-Path $sdk.FullName 'x64'
}
$makeAppx = Join-Path $SdkBinPath 'makeappx.exe'
if (-not (Test-Path -LiteralPath $makeAppx -PathType Leaf)) { throw "MakeAppx was not found at $makeAppx." }
if ($Mode -eq 'Development') {
    $signTool = Join-Path $SdkBinPath 'signtool.exe'
    if (-not (Test-Path -LiteralPath $signTool -PathType Leaf)) { throw "SignTool was not found at $signTool." }
    $certificate = Get-Item -LiteralPath "Cert:\CurrentUser\My\$SigningThumbprint"
    if (-not $certificate.HasPrivateKey -or $certificate.Subject -cne $Publisher) {
        throw 'The signing certificate in CurrentUser\My must have a private key and a subject matching the publisher exactly.'
    }
}

$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'
$tauri = Join-Path $root 'src-tauri'
$targetDirectory = Join-Path $tauri 'target'
if ($env:CARGO_TARGET_DIR) {
    $targetDirectory = if ([IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR }
                       else { Join-Path $tauri $env:CARGO_TARGET_DIR }
}
$exe = Join-Path $targetDirectory "$target\release\game-relay.exe"
$auth = Join-Path $root 'src-tauri\auth-bin\windows\win-x64'
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $root 'src-tauri\target\msix' }
$OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)

if (-not $SkipBuild) {
    Push-Location $root
    try {
        npm.cmd run tauri build -- --ci --target $target --no-bundle -- --locked
        if ($LASTEXITCODE -ne 0) { throw "Windows x64 release build failed with exit code $LASTEXITCODE." }
    } finally { Pop-Location }
}

function Assert-X64Executable([string] $Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Invalid executable: $Path" }
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Expected a Windows x64 executable: $Path"
        }
    } finally { $reader.Dispose() }
}

Assert-X64Executable $exe
Assert-X64Executable (Join-Path $auth 'GameRelay.SteamAuth.exe')
foreach ($file in 'GameRelay.SteamAuth.dll', 'GameRelay.SteamAuth.deps.json', 'GameRelay.SteamAuth.runtimeconfig.json',
                   'SteamKit2.dll', 'coreclr.dll', 'hostfxr.dll', 'hostpolicy.dll', 'THIRD-PARTY-NOTICES.md', 'SteamKit-LICENSE.txt', 'packages.lock.json') {
    if (-not (Test-Path -LiteralPath (Join-Path $auth $file) -PathType Leaf)) { throw "The self-contained win-x64 Steam sidecar is missing $file." }
}

$scratch = Join-Path ([IO.Path]::GetTempPath()) ('GameRelay-MSIX-' + [guid]::NewGuid().ToString('N'))
try {
    $stage = Join-Path $scratch 'stage'
    $logos = Join-Path $stage 'Assets'
    $sidecar = Join-Path $stage 'auth-bin\win-x64'
    $null = New-Item -ItemType Directory -Path $logos, $sidecar -Force
    Copy-Item -LiteralPath $exe -Destination $stage
    Get-ChildItem -LiteralPath $auth | Where-Object { $_.Extension -ne '.pdb' } |
        Copy-Item -Destination $sidecar -Recurse
    foreach ($logo in 'StoreLogo.png', 'Square150x150Logo.png', 'Square44x44Logo.png') {
        Copy-Item -LiteralPath (Join-Path $root "src-tauri\icons\$logo") -Destination $logos
    }

    [xml] $manifest = Get-Content -LiteralPath (Join-Path $root 'packaging\msix\AppxManifest.xml') -Raw -Encoding UTF8
    $manifest.Package.Identity.SetAttribute('Name', $PackageName)
    $manifest.Package.Identity.SetAttribute('Publisher', $Publisher)
    $manifest.Package.Identity.SetAttribute('Version', $PackageVersion)
    $manifest.Package.Properties.DisplayName = $DisplayName
    $manifest.Package.Properties.PublisherDisplayName = $PublisherDisplayName
    $visuals = $manifest.GetElementsByTagName('VisualElements', 'http://schemas.microsoft.com/appx/manifest/uap/windows10')[0]
    $visuals.SetAttribute('DisplayName', $DisplayName)
    $manifest.Save((Join-Path $stage 'AppxManifest.xml'))

    $fileName = "${PackageName}_${PackageVersion}_x64_$($Mode.ToLowerInvariant()).msix"
    $package = Join-Path $scratch $fileName
    $sdkOutput = & $makeAppx pack /d $stage /p $package /h SHA256
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx pack failed ($LASTEXITCODE).`n$($sdkOutput -join "`n")" }
    if ($Mode -eq 'Development') {
        & $signTool sign /fd SHA256 /s My /sha1 $SigningThumbprint $package
        if ($LASTEXITCODE -ne 0) { throw "SignTool failed with exit code $LASTEXITCODE." }
        $signature = Get-AuthenticodeSignature -LiteralPath $package
        if ($signature.Status -eq 'HashMismatch' -or -not $signature.SignerCertificate -or
            $signature.SignerCertificate.Thumbprint -ne $SigningThumbprint) {
            throw 'The MSIX signature does not match the package or requested development certificate.'
        }
    }

    $unpacked = Join-Path $scratch 'unpacked'
    $sdkOutput = & $makeAppx unpack /p $package /d $unpacked
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx unpack failed ($LASTEXITCODE).`n$($sdkOutput -join "`n")" }
    $hasSignature = Test-Path -LiteralPath (Join-Path $unpacked 'AppxSignature.p7x') -PathType Leaf
    if ($hasSignature -ne ($Mode -eq 'Development')) { throw 'Unexpected MSIX signature state.' }
    foreach ($file in Get-ChildItem -LiteralPath $stage -Recurse -File) {
        $relative = $file.FullName.Substring($stage.Length + 1)
        $unpackedFile = Join-Path $unpacked $relative
        if ((Get-FileHash -LiteralPath $file.FullName).Hash -ne (Get-FileHash -LiteralPath $unpackedFile).Hash) {
            throw "MSIX payload mismatch: $relative"
        }
    }

    $null = New-Item -ItemType Directory -Path $OutputDirectory -Force
    $destination = Join-Path $OutputDirectory $fileName
    Copy-Item -LiteralPath $package -Destination $destination -Force
    Get-FileHash -LiteralPath $destination -Algorithm SHA256
} finally {
    if (Test-Path -LiteralPath $scratch) { Remove-Item -LiteralPath $scratch -Recurse -Force }
}
