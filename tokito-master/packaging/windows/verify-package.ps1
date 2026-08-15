[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Installer,

    [Parameter(Mandatory = $true)]
    [ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+$')]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Assert-Condition {
    param(
        [Parameter(Mandatory = $true)]
        [bool]$Condition,
        [Parameter(Mandatory = $true)]
        [string]$Message
    )
    if (-not $Condition) {
        throw $Message
    }
}

$installerPath = (Resolve-Path -LiteralPath $Installer).Path
$installerInfo = (Get-Item -LiteralPath $installerPath).VersionInfo
Assert-Condition ($installerInfo.ProductName -eq 'Tokito') 'installer ProductName is not Tokito'
Assert-Condition ($installerInfo.CompanyName -eq 'TokitoAI') 'installer CompanyName is not TokitoAI'
Assert-Condition ($installerInfo.ProductVersion -eq $Version) 'installer ProductVersion does not match the release tag'

$signature = Get-AuthenticodeSignature -LiteralPath $installerPath
Assert-Condition ("$($signature.Status)" -in @('Valid', 'NotSigned')) "installer signature has unsafe status $($signature.Status)"

$installDir = Join-Path $env:RUNNER_TEMP "tokito-package-smoke-$PID"
Assert-Condition ($installDir -notmatch '\s') 'NSIS smoke install path must not contain whitespace'

$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Tokito'
$appPathKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\Tokito.exe'
$tokitoKey = 'HKCU:\Software\Tokito'
$programs = [Environment]::GetFolderPath('Programs')
$desktop = [Environment]::GetFolderPath('Desktop')
$shortcuts = @(
    (Join-Path $desktop 'Tokito.lnk'),
    (Join-Path $programs 'Tokito.lnk'),
    (Join-Path $programs 'Tokito\Tokito.lnk')
)

Assert-Condition (-not (Test-Path -LiteralPath $installDir)) 'isolated smoke install directory already exists'
foreach ($registryPath in @($uninstallKey, $appPathKey, $tokitoKey)) {
    Assert-Condition (-not (Test-Path -LiteralPath $registryPath)) "runner contains stale Tokito registry state: $registryPath"
}
foreach ($shortcut in $shortcuts) {
    Assert-Condition (-not (Test-Path -LiteralPath $shortcut)) "runner contains a stale Tokito shortcut: $shortcut"
}

$installed = $false
try {
    $install = Start-Process -FilePath $installerPath -ArgumentList @('/S', "/D=$installDir") -PassThru -Wait
    Assert-Condition ($install.ExitCode -eq 0) "silent installer exited with $($install.ExitCode)"
    $installed = $true

    foreach ($relative in @(
        'Tokito.exe',
        'README.txt',
        'Uninstall.exe',
        'assets\icons\tokito.ico',
        'assets\icons\hicolor\256x256\apps\tokito.png'
    )) {
        $path = Join-Path $installDir $relative
        Assert-Condition ((Test-Path -LiteralPath $path -PathType Leaf)) "installed package is missing $relative"
        Assert-Condition ((Get-Item -LiteralPath $path).Length -gt 0) "installed package contains an empty $relative"
    }

    $uninstall = Get-ItemProperty -LiteralPath $uninstallKey
    Assert-Condition ($uninstall.DisplayVersion -eq $Version) 'uninstall DisplayVersion does not match the release tag'
    Assert-Condition ($uninstall.InstallLocation -eq $installDir) 'uninstall InstallLocation is not the isolated directory'
    $appPath = (Get-Item -LiteralPath $appPathKey).GetValue('')
    Assert-Condition ($appPath -eq (Join-Path $installDir 'Tokito.exe')) 'App Paths registration is incorrect'
    foreach ($shortcut in $shortcuts) {
        Assert-Condition ((Test-Path -LiteralPath $shortcut -PathType Leaf)) "installer did not create $shortcut"
    }
}
finally {
    $uninstaller = Join-Path $installDir 'Uninstall.exe'
    if ($installed -and (Test-Path -LiteralPath $uninstaller -PathType Leaf)) {
        $uninstall = Start-Process -FilePath $uninstaller -ArgumentList '/S' -PassThru -Wait
        Assert-Condition ($uninstall.ExitCode -eq 0) "silent uninstaller exited with $($uninstall.ExitCode)"
    }
}

for ($attempt = 0; $attempt -lt 50 -and (Test-Path -LiteralPath $installDir); $attempt++) {
    Start-Sleep -Milliseconds 200
}
Assert-Condition (-not (Test-Path -LiteralPath $installDir)) 'uninstaller left the isolated install directory behind'
foreach ($registryPath in @($uninstallKey, $appPathKey, $tokitoKey)) {
    Assert-Condition (-not (Test-Path -LiteralPath $registryPath)) "uninstaller left registry state behind: $registryPath"
}
foreach ($shortcut in $shortcuts) {
    Assert-Condition (-not (Test-Path -LiteralPath $shortcut)) "uninstaller left a shortcut behind: $shortcut"
}

Write-Output "Windows package smoke passed for Tokito $Version"
