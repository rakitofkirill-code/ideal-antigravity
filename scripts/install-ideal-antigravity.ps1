<#
.SYNOPSIS
  Per-user installer and uninstaller for Ideal Antigravity (MIT).
  Installs into %LOCALAPPDATA%\IdealAntigravity\app without touching Google's Antigravity folder.
#>
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'IdealAntigravity\app'),
    [switch]$CreateDesktopShortcut,
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'

$startMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$startShortcut = Join-Path $startMenuDir 'Ideal Antigravity.lnk'
$desktopShortcut = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Ideal Antigravity.lnk'

$officialRoot = Join-Path $env:LOCALAPPDATA 'Programs\Antigravity'
$officialExe = Join-Path $officialRoot 'Antigravity.exe'
$officialIco = Join-Path $officialRoot 'resources\app.asar.unpacked\icon.ico'

if ($Uninstall) {
    foreach ($lnk in @($startShortcut, $desktopShortcut)) {
        if (Test-Path $lnk) { Remove-Item -Force $lnk }
    }
    # Cleanly restore official Antigravity as antigravity:// protocol handler if installed
    if (Test-Path $officialExe) {
        $protoBase = 'HKCU:\Software\Classes\antigravity'
        New-Item -Path "$protoBase\shell\open\command" -Force | Out-Null
        Set-ItemProperty -Path "$protoBase\shell\open\command" -Name '(default)' -Value "`"$officialExe`" `"%1`""
        if (Test-Path $officialIco) {
            New-Item -Path "$protoBase\DefaultIcon" -Force | Out-Null
            Set-ItemProperty -Path "$protoBase\DefaultIcon" -Name '(default)' -Value "`"$officialIco`",0"
        }
        Write-Host "Restored antigravity:// protocol handler -> $officialExe"
    }
    if (Test-Path $InstallDir) {
        Remove-Item -Recurse -Force $InstallDir
    }
    Write-Host "Ideal Antigravity uninstalled from $InstallDir (user settings/drafts preserved)."
    exit 0
}

$sourceDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$exeSrc = Join-Path $sourceDir 'IdealAntigravity.exe'
if (-not (Test-Path $exeSrc)) {
    throw "IdealAntigravity.exe not found next to this installer script ($sourceDir)."
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item -Force $exeSrc (Join-Path $InstallDir 'IdealAntigravity.exe')

foreach ($optional in @('WebView2Loader.dll', 'LICENSE', 'README.md', 'Launch-IdealAntigravity.cmd', 'Install-IdealAntigravity.ps1')) {
    $p = Join-Path $sourceDir $optional
    if (Test-Path $p) {
        $dst = Join-Path $InstallDir $optional
        if ((Resolve-Path $p).Path -ne $dst) {
            Copy-Item -Force $p $dst
        }
    }
}

$installedExe = Join-Path $InstallDir 'IdealAntigravity.exe'
$shortcutIcon = if (Test-Path $officialIco) { "$officialIco,0" } else { "$installedExe,0" }
$wsh = New-Object -ComObject WScript.Shell
New-Item -ItemType Directory -Force -Path $startMenuDir | Out-Null

$sc = $wsh.CreateShortcut($startShortcut)
$sc.TargetPath = $installedExe
$sc.WorkingDirectory = $InstallDir
$sc.IconLocation = $shortcutIcon
$sc.Description = 'Ideal Antigravity — Native Rust + WebView2 Host'
$sc.Save()

if ($CreateDesktopShortcut) {
    $dsc = $wsh.CreateShortcut($desktopShortcut)
    $dsc.TargetPath = $installedExe
    $dsc.WorkingDirectory = $InstallDir
    $dsc.IconLocation = $shortcutIcon
    $dsc.Description = 'Ideal Antigravity — Native Rust + WebView2 Host'
    $dsc.Save()
}

# Register per-user antigravity:// OAuth protocol handler -> installed IdealAntigravity.exe
$protoBase = 'HKCU:\Software\Classes\antigravity'
New-Item -Path "$protoBase\shell\open\command" -Force | Out-Null
New-Item -Path "$protoBase\DefaultIcon" -Force | Out-Null
Set-ItemProperty -Path $protoBase -Name '(default)' -Value 'URL:Antigravity Protocol'
Set-ItemProperty -Path $protoBase -Name 'URL Protocol' -Value ''
Set-ItemProperty -Path "$protoBase\DefaultIcon" -Name '(default)' -Value $shortcutIcon
Set-ItemProperty -Path "$protoBase\shell\open\command" -Name '(default)' -Value "`"$installedExe`" `"%1`""

Write-Host "Installed Ideal Antigravity -> $installedExe"
Write-Host "Registered antigravity:// protocol -> $installedExe"
Write-Host "Start Menu shortcut created -> $startShortcut"
