#requires -Version 5.1
<#
.SYNOPSIS
    Remove ChatGPT to PC auto-start and stop its background processes.
.DESCRIPTION
    Stops the hidden watchdog and the tunnel-client instance for the chosen
    profile, removes the Startup-folder launcher, and deletes
    %LOCALAPPDATA%\ChatGPT-to-PC (installed watchdog + log).
    The repository, build output, CONTROL_PLANE_API_KEY, and the tunnel-client
    profile are left untouched unless -RemoveProfile is passed.
.PARAMETER Profile
    tunnel-client profile name. Default: chatgpt-pc.
.PARAMETER RemoveProfile
    Also delete %APPDATA%\tunnel-client\<Profile>.yaml.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\uninstall.ps1
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\uninstall.ps1 -RemoveProfile
#>
[CmdletBinding()]
param(
    [string]$Profile = 'chatgpt-pc',
    [switch]$RemoveProfile
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Profile = $Profile.Trim()
$dataDir = Join-Path $env:LOCALAPPDATA 'ChatGPT-to-PC'
$installedWatchdog = Join-Path $dataDir 'watchdog.ps1'
$startupDir = [Environment]::GetFolderPath('Startup')
$launcherPath = Join-Path $startupDir 'ChatGPT to PC.vbs'
$profilePattern = '(--profile|-p)(\s+|=)"?' + [regex]::Escape($Profile) + '"?(\s|$)'

$procs = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
$stopped = 0
foreach ($p in $procs) {
    if ($p.Name -match '^powershell(\.exe)?$' -and $p.CommandLine -and $p.CommandLine.Contains($installedWatchdog)) {
        Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
        $stopped++
    }
}
foreach ($p in $procs) {
    if ($p.Name -eq 'tunnel-client.exe' -and $p.CommandLine -and $p.CommandLine -match $profilePattern) {
        Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
        $stopped++
    }
}
Write-Host "Stopped $stopped background process(es) for profile '$Profile'."

if (Test-Path -LiteralPath $launcherPath) {
    Remove-Item -LiteralPath $launcherPath -Force
    Write-Host "Removed $launcherPath"
} else {
    Write-Host "Startup launcher not found: $launcherPath"
}

if (Test-Path -LiteralPath $dataDir) {
    Remove-Item -LiteralPath $dataDir -Recurse -Force
    Write-Host "Removed $dataDir"
}

if ($RemoveProfile) {
    $profileFile = Join-Path $env:APPDATA "tunnel-client\$Profile.yaml"
    if (Test-Path -LiteralPath $profileFile) {
        Remove-Item -LiteralPath $profileFile -Force
        Write-Host "Removed $profileFile"
    } else {
        Write-Host "Profile file not found: $profileFile"
    }
}

Write-Host 'Auto-start removed. The repository, build output and CONTROL_PLANE_API_KEY were left untouched.'
