$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

$startApps = @{}
foreach ($app in Get-StartApps) {
    $startApps[$app.AppID] = $app.Name
}

$games = @(
    foreach ($package in Get-AppxPackage -PackageTypeFilter Main) {
        if (!$package.InstallLocation -or $package.IsFramework -or $package.IsResourcePackage) { continue }
        if ($package.Name -match '^Microsoft\.(GamingApp|GamingServices|Xbox[A-Za-z]*|WindowsStore|StorePurchaseApp)$') { continue }

        $base = $package.InstallLocation
        $isGame = (Test-Path -LiteralPath (Join-Path $base 'MicrosoftGame.config') -ErrorAction SilentlyContinue) -or
                  (Test-Path -LiteralPath (Join-Path $base 'Content\MicrosoftGame.config') -ErrorAction SilentlyContinue) -or
                  (Test-Path -LiteralPath (Join-Path $base 'XboxServices.config') -ErrorAction SilentlyContinue)
        try { $manifest = Get-AppxPackageManifest -Package $package.PackageFullName } catch { continue }
        $xml = $manifest.OuterXml
        if (!$isGame) {
            $isGame = $xml -match '(?i)windows\.gameConfig|MicrosoftGame\.config|Microsoft\.Xbox\.Services|xboxLive|Microsoft\.Xbox\.Live'
        }
        if (!$isGame) { continue }

        foreach ($app in $manifest.Package.Applications.Application) {
            if (!$app.Id -or $app.VisualElements.AppListEntry -eq 'none') { continue }
            $id = $package.PackageFamilyName + '!' + $app.Id
            $name = $startApps[$id]
            if (!$name) { $name = $app.VisualElements.DisplayName }
            if (!$name -or $name -like 'ms-resource:*') { $name = $package.Name }
            [pscustomobject]@{ id = $id; name = $name }
        }
    }
)
ConvertTo-Json -InputObject $games -Compress
