#requires -Version 5.1
<#
.SYNOPSIS
    Build, configure, and auto-start ChatGPT to PC.
.DESCRIPTION
    One-shot installer for Windows:
      1. Builds target\release\pc-mcp.exe with Cargo (release profile).
      2. Registers a tunnel-client profile that launches pc-mcp.exe.
      3. Validates the profile with "tunnel-client doctor".
      4. Installs a hidden watchdog in the current user's Startup folder and
         starts it. The watchdog keeps "tunnel-client run" alive and restarts it
         if it exits or fails two consecutive /readyz checks.

    Requirements: Rust toolchain (cargo), tunnel-client on PATH, and a Runtime
    API key (Tunnels Read + Use) in the CONTROL_PLANE_API_KEY user environment
    variable. This script never stores or prints the API key.
.PARAMETER TunnelId
    Your OpenAI tunnel id (starts with "tunnel_"). Create or copy one at
    https://platform.openai.com/settings/organization/tunnels
.PARAMETER Profile
    tunnel-client profile name. Default: chatgpt-pc.
.PARAMETER HealthPort
    Local health port (127.0.0.1). Default: 8080. Use a different port if
    another tunnel-client profile is already listening on 8080.
.PARAMETER NoAutoStart
    Skip the Startup-folder watchdog. The tunnel can then be started manually:
    tunnel-client run --profile <Profile>
.PARAMETER SkipBuild
    Do not run cargo build; use the existing target\release\pc-mcp.exe.
.PARAMETER Force
    Overwrite an existing tunnel-client profile with the same name.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -TunnelId tunnel_abc123
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -TunnelId tunnel_abc123 -HealthPort 8081
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$TunnelId,

    [string]$Profile = 'chatgpt-pc',

    [ValidateRange(1024, 65535)]
    [int]$HealthPort = 8080,

    [switch]$NoAutoStart,
    [switch]$SkipBuild,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Step { param([string]$Message) Write-Host ''; Write-Host "==> $Message" -ForegroundColor Cyan }
function Write-Warn { param([string]$Message) Write-Host "WARNING: $Message" -ForegroundColor Yellow }
function Fail { param([string]$Message) Write-Host "ERROR: $Message" -ForegroundColor Red; exit 1 }
function Quote-PowerShellLiteral {
    param([string]$Value)
    return "'" + ($Value -replace "'", "''") + "'"
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$TunnelId = $TunnelId.Trim()
$Profile = $Profile.Trim()

if ($TunnelId -notmatch '^tunnel_[A-Za-z0-9]+$') {
    Fail 'TunnelId must look like tunnel_<id>. Create or copy one at https://platform.openai.com/settings/organization/tunnels'
}
if ($Profile -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]*$') {
    Fail "Profile name may only contain letters, digits, '.', '_' and '-'."
}

# --- 1. Prerequisites --------------------------------------------------------
Write-Step 'Checking prerequisites'
$cargoCmd = (Get-Command cargo -ErrorAction SilentlyContinue | Select-Object -First 1)
if ($null -eq $cargoCmd) {
    Fail 'cargo was not found on PATH. Install the Rust toolchain from https://rustup.rs and reopen your terminal.'
}
$tunnelClientCmd = (Get-Command tunnel-client -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1)
if ($null -eq $tunnelClientCmd) {
    Fail "tunnel-client was not found on PATH. Install OpenAI's tunnel-client and reopen your terminal (see: tunnel-client help quickstart)."
}
$cargo = $cargoCmd.Source
$tunnelClient = $tunnelClientCmd.Source
Write-Host "  cargo         : $cargo"
Write-Host "  tunnel-client : $tunnelClient"

$userKey = [Environment]::GetEnvironmentVariable('CONTROL_PLANE_API_KEY', 'User')
$procKey = [Environment]::GetEnvironmentVariable('CONTROL_PLANE_API_KEY', 'Process')
if ([string]::IsNullOrWhiteSpace($userKey)) {
    if ([string]::IsNullOrWhiteSpace($procKey)) {
        Fail @'
CONTROL_PLANE_API_KEY is not set. Create a Runtime API key at
  https://platform.openai.com/settings/organization/api-keys
(the key needs Tunnels Read + Use), then persist it for your user:

  [Environment]::SetEnvironmentVariable("CONTROL_PLANE_API_KEY", "sk-...", "User")

Open a new terminal and re-run this script.
'@
    }
    if (-not $NoAutoStart) {
        Fail @'
CONTROL_PLANE_API_KEY is only set for the current process, so auto-start at
sign-in would not see it. Persist it for your user first:

  [Environment]::SetEnvironmentVariable("CONTROL_PLANE_API_KEY", "sk-...", "User")

Open a new terminal and re-run this script (or pass -NoAutoStart).
'@
    }
    Write-Warn 'CONTROL_PLANE_API_KEY is only set for the current process.'
}

# Make sure the daemon we launch now sees the persisted user-level key even if
# this terminal was opened before the variable was set. The value is never printed.
if (-not [string]::IsNullOrWhiteSpace($userKey)) {
    $env:CONTROL_PLANE_API_KEY = $userKey
}

# --- 2. Build ----------------------------------------------------------------
$exe = Join-Path $RepoRoot 'target\release\pc-mcp.exe'
if (-not $SkipBuild) {
    Write-Step 'Building pc-mcp (release)'
    Push-Location -LiteralPath $RepoRoot
    try {
        & $cargo build --release
        if ($LASTEXITCODE -ne 0) { Fail "cargo build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
}
if (-not (Test-Path -LiteralPath $exe)) {
    Fail "pc-mcp.exe not found at $exe. Run this script without -SkipBuild."
}
Write-Host "  pc-mcp        : $exe"

# --- 3. Health port availability --------------------------------------------
$profilePattern = '(--profile|-p)(\s+|=)"?' + [regex]::Escape($Profile) + '"?(\s|$)'
$listener = $null
try {
    $listener = Get-NetTCPConnection -LocalPort $HealthPort -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1
} catch { $listener = $null }
if ($null -ne $listener) {
    $owner = Get-CimInstance Win32_Process -Filter ("ProcessId = " + $listener.OwningProcess) -ErrorAction SilentlyContinue
    $ownedByUs = ($null -ne $owner -and $owner.Name -eq 'tunnel-client.exe' -and $owner.CommandLine -and $owner.CommandLine -match $profilePattern)
    if (-not $ownedByUs) {
        $ownerName = if ($null -ne $owner) { $owner.Name } else { 'unknown process' }
        Fail "Health port $HealthPort is already in use by $ownerName (PID $($listener.OwningProcess)). Another tunnel-client profile may be using it; re-run with -HealthPort <port> or stop that listener first."
    }
}

# --- 4. Create and validate the tunnel-client profile -----------------------
Write-Step "Creating tunnel-client profile '$Profile'"
$existingProfiles = @()
$listOutput = & $tunnelClient profiles list 2>$null
if ($LASTEXITCODE -eq 0 -and $null -ne $listOutput) {
    $existingProfiles = @($listOutput | ForEach-Object { (($_ -split "`t")[0]).Trim() })
}
if (($existingProfiles -contains $Profile) -and -not $Force) {
    Fail "Profile '$Profile' already exists. Re-run with -Force to overwrite it, or pick another name with -Profile."
}

$exeForYaml = $exe -replace '\\', '/'
# tunnel-client splits --mcp-command on spaces unless the executable is wrapped
# in single quotes, so always quote it (repo or user paths may contain spaces).
$mcpCommand = "'" + $exeForYaml + "'"
$initArgs = @(
    'init',
    '--sample', 'sample_mcp_stdio_local',
    '--profile', $Profile,
    '--tunnel-id', $TunnelId,
    '--mcp-command', $mcpCommand,
    '--health-listen-addr', "127.0.0.1:$HealthPort"
)
if ($Force) { $initArgs += '--force' }
& $tunnelClient @initArgs
if ($LASTEXITCODE -ne 0) { Fail "tunnel-client init failed with exit code $LASTEXITCODE" }

Write-Step 'Validating the profile (tunnel-client doctor)'
& $tunnelClient doctor --profile $Profile --explain
if ($LASTEXITCODE -ne 0) { Fail 'tunnel-client doctor reported a problem. Fix the issue above and re-run.' }

# --- 5. Auto-start watchdog --------------------------------------------------
$healthUrl = "http://127.0.0.1:$HealthPort/readyz"
$dataDir = Join-Path $env:LOCALAPPDATA 'ChatGPT-to-PC'
$watchdogInstalled = Join-Path $dataDir 'watchdog.ps1'
$launcherPath = $null

function Stop-ExistingInstances {
    $procs = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    foreach ($p in $procs) {
        if ($p.Name -match '^powershell(\.exe)?$' -and $p.CommandLine -and $p.CommandLine.Contains($watchdogInstalled)) {
            Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
        }
    }
    foreach ($p in $procs) {
        if ($p.Name -eq 'tunnel-client.exe' -and $p.CommandLine -and $p.CommandLine -match $profilePattern) {
            Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
        }
    }
}

if (-not $NoAutoStart) {
    Write-Step 'Installing hidden auto-start watchdog'
    if (-not (Test-Path -LiteralPath $dataDir)) { New-Item -ItemType Directory -Force -Path $dataDir | Out-Null }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'watchdog.ps1') -Destination $watchdogInstalled -Force

    $startupDir = [Environment]::GetFolderPath('Startup')
    $launcherPath = Join-Path $startupDir 'ChatGPT to PC.vbs'

    # The VBScript runs an encoded PowerShell command, so the file stays ASCII
    # and does not depend on fragile quote/path escaping.
    $inner = '& ' + (Quote-PowerShellLiteral $watchdogInstalled) +
        ' -Profile ' + (Quote-PowerShellLiteral $Profile) +
        ' -TunnelClient ' + (Quote-PowerShellLiteral $tunnelClient) +
        ' -HealthUrl ' + (Quote-PowerShellLiteral $healthUrl)
    $encoded = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($inner))
    $launcherCmd = 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -EncodedCommand ' + $encoded
    $vbsLines = @(
        'Option Explicit',
        'Dim sh',
        'Set sh = CreateObject("WScript.Shell")',
        'sh.Run "' + $launcherCmd + '", 0, False',
        ''
    )
    Set-Content -LiteralPath $launcherPath -Value $vbsLines -Encoding ASCII
    Write-Host "  launcher      : $launcherPath"
    Write-Host "  watchdog      : $watchdogInstalled"

    Stop-ExistingInstances
    Start-Sleep -Seconds 1

    Start-Process -FilePath 'powershell.exe' `
        -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-WindowStyle', 'Hidden', '-File', $watchdogInstalled, '-Profile', $Profile, '-TunnelClient', $tunnelClient, '-HealthUrl', $healthUrl) `
        -WindowStyle Hidden

    Write-Step 'Waiting for the tunnel to become ready'
    $ready = $false
    for ($i = 0; $i -lt 20; $i++) {
        Start-Sleep -Seconds 2
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri $healthUrl -TimeoutSec 3 -ErrorAction Stop
            if ($response.StatusCode -eq 200) { $ready = $true; break }
        } catch { }
    }
    if ($ready) {
        Write-Host "  ready         : $healthUrl" -ForegroundColor Green
    } else {
        Write-Warn "The tunnel did not become ready within 40 seconds. See $dataDir\watchdog.log"
        Write-Warn "and run: tunnel-client doctor --profile $Profile --explain"
    }
} else {
    Write-Host ''
    Write-Host 'Auto-start skipped (-NoAutoStart). Start the tunnel manually with:'
    Write-Host "  tunnel-client run --profile $Profile"
}

Write-Host ''
Write-Host 'Done.' -ForegroundColor Green
Write-Host "  Profile file  : $env:APPDATA\tunnel-client\$Profile.yaml"
Write-Host "  Health        : $healthUrl"
if ($null -ne $launcherPath) { Write-Host "  Auto-start    : $launcherPath" } else { Write-Host "  Start tunnel  : tunnel-client run --profile $Profile" }
Write-Host ''
Write-Host 'Connect ChatGPT while the tunnel is running:'
Write-Host '  1. Open https://chatgpt.com/#settings/Connectors'
Write-Host '  2. Create or refresh the connector for your tunnel.'
Write-Host '  3. Ask in a chat: "Use the PowerShell tool to run hostname"'
