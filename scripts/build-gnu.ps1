<#
.SYNOPSIS
  Builds, tests, lints, or runs Ideal Antigravity cleanly on `x86_64-pc-windows-gnu`,
  automatically working around the Windows MinGW `ld.exe` CP1251 response-file bug
  when `%USERPROFILE%` or the project directory contains non-ASCII characters (e.g. Cyrillic).
#>
param(
    [ValidateSet('build', 'release', 'test', 'clippy', 'fmt', 'all')]
    [string]$Action = 'release'
)

$ErrorActionPreference = 'Stop'

# Ensure rustup/cargo are on PATH
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path $cargoBin) {
    $env:Path = "$cargoBin;$env:Path"
}

# Detect non-ASCII characters in USERPROFILE or repo path; use 8.3 short sysroot + ASCII target dir if needed
$projDir = (Get-Location).Path
$hasNonAscii = ($env:USERPROFILE -match '[^\x00-\x7F]') -or ($projDir -match '[^\x00-\x7F]')

if ($hasNonAscii) {
    $shortHelper = @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class ShortPathHelper {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    public static extern uint GetShortPathName(string lpszLongPath, StringBuilder lpszShortPath, uint cchBuffer);
    public static string Get(string path) {
        var sb = new StringBuilder(1024);
        uint n = GetShortPathName(path, sb, (uint)sb.Capacity);
        return n > 0 ? sb.ToString() : path;
    }
}
'@
    if (-not ([System.Management.Automation.PSTypeName]'ShortPathHelper').Type) {
        Add-Type -TypeDefinition $shortHelper
    }
    $shortHome = [ShortPathHelper]::Get($env:USERPROFILE)
    $shortSysroot = Join-Path $shortHome '.rustup\toolchains\stable-x86_64-pc-windows-gnu'
    if (Test-Path $shortSysroot) {
        $env:RUSTUP_HOME = Join-Path $shortHome '.rustup'
        $env:CARGO_HOME = Join-Path $shortHome '.cargo'
        $env:CARGO_TARGET_DIR = 'C:\Users\Public\ideal-antigravity-target'
        $env:RUSTFLAGS = "--sysroot $shortSysroot"
        Write-Host "[build-gnu] Non-ASCII path detected -> using ASCII short sysroot & target dir ($env:CARGO_TARGET_DIR)"
    }
}

function Invoke-Cargo([string[]]$CargoArgs) {
    Write-Host ">> cargo $($CargoArgs -join ' ')"
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
}

function Embed-ExeIcon([string]$ExePath, [string]$IcoPath) {
    if (-not (Test-Path $ExePath) -or -not (Test-Path $IcoPath)) { return }
    $iconHelper = @'
using System;
using System.IO;
using System.Runtime.InteropServices;

public static class PeIconEmbedder {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr BeginUpdateResource(string pFileName, bool bDeleteExistingResources);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool UpdateResource(IntPtr hUpdate, IntPtr lpType, IntPtr lpName, ushort wLanguage, byte[] lpData, uint cbData);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool EndUpdateResource(IntPtr hUpdate, bool fDiscard);

    public static bool Embed(string exePath, string icoPath) {
        byte[] ico = File.ReadAllBytes(icoPath);
        if (ico.Length < 6) return false;
        ushort reserved = BitConverter.ToUInt16(ico, 0);
        ushort type = BitConverter.ToUInt16(ico, 2);
        ushort count = BitConverter.ToUInt16(ico, 4);
        if (reserved != 0 || type != 1 || count == 0 || ico.Length < 6 + count * 16) return false;

        IntPtr hUpdate = BeginUpdateResource(exePath, false);
        if (hUpdate == IntPtr.Zero) return false;

        try {
            byte[] grp = new byte[6 + count * 14];
            Buffer.BlockCopy(ico, 0, grp, 0, 6);
            for (ushort i = 0; i < count; i++) {
                int srcOff = 6 + i * 16;
                int dstOff = 6 + i * 14;
                uint bytesInRes = BitConverter.ToUInt32(ico, srcOff + 8);
                uint imgOff = BitConverter.ToUInt32(ico, srcOff + 12);
                if (imgOff + bytesInRes > ico.Length) return false;

                byte[] img = new byte[bytesInRes];
                Buffer.BlockCopy(ico, (int)imgOff, img, 0, (int)bytesInRes);
                ushort iconId = (ushort)(i + 1);
                if (!UpdateResource(hUpdate, (IntPtr)3, (IntPtr)iconId, 1033, img, bytesInRes)) {
                    EndUpdateResource(hUpdate, true);
                    return false;
                }
                Buffer.BlockCopy(ico, srcOff, grp, dstOff, 12);
                byte[] idBytes = BitConverter.GetBytes(iconId);
                grp[dstOff + 12] = idBytes[0];
                grp[dstOff + 13] = idBytes[1];
            }
            if (!UpdateResource(hUpdate, (IntPtr)14, (IntPtr)1, 1033, grp, (uint)grp.Length)) {
                EndUpdateResource(hUpdate, true);
                return false;
            }
            return EndUpdateResource(hUpdate, false);
        } catch {
            EndUpdateResource(hUpdate, true);
            return false;
        }
    }
}
'@
    if (-not ([System.Management.Automation.PSTypeName]'PeIconEmbedder').Type) {
        Add-Type -TypeDefinition $iconHelper
    }
    if ([PeIconEmbedder]::Embed($ExePath, $IcoPath)) {
        Write-Host "[build-gnu] Embedded PE icon -> $ExePath"
    }
}

function Stage-WebView2Loader([string]$Profile) {
    $targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path (Get-Location).Path 'target' }
    $profileDir = Join-Path $targetRoot $Profile
    $dll = Get-ChildItem -Path (Join-Path $profileDir 'build') -Recurse -Filter 'WebView2Loader.dll' -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Select-Object -First 1
    if ($dll) {
        Copy-Item -Force $dll.FullName (Join-Path $profileDir 'WebView2Loader.dll')
        Write-Host "[build-gnu] Staged WebView2Loader.dll -> $profileDir"
    }
    $exePath = Join-Path $profileDir 'ideal-antigravity.exe'
    $setupPath = Join-Path $profileDir 'ideal-antigravity-setup.exe'
    $icoPath = Join-Path $projDir 'assets\app.ico'
    Embed-ExeIcon -ExePath $exePath -IcoPath $icoPath
    Embed-ExeIcon -ExePath $setupPath -IcoPath $icoPath
}

switch ($Action) {
    'build'   { Invoke-Cargo @('build'); Stage-WebView2Loader 'debug' }
    'release' { Invoke-Cargo @('build', '--release'); Stage-WebView2Loader 'release' }
    'test'    { Invoke-Cargo @('test', '--all-targets') }
    'clippy'  { Invoke-Cargo @('clippy', '--all-targets', '--', '-D', 'warnings') }
    'fmt'     { Invoke-Cargo @('fmt', '--all', '--', '--check') }
    'all' {
        Invoke-Cargo @('fmt', '--all', '--', '--check')
        Invoke-Cargo @('clippy', '--all-targets', '--', '-D', 'warnings')
        Invoke-Cargo @('test', '--all-targets')
        Invoke-Cargo @('build', '--release')
        Stage-WebView2Loader 'release'
    }
}
