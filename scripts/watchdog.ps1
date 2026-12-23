#requires -Version 5.1
<#
.SYNOPSIS
    Hidden watchdog for ChatGPT to PC.
.DESCRIPTION
    Starts "tunnel-client run --profile <Profile>" and restarts it if it exits
    or fails health checks. install.ps1 copies this file to
    %LOCALAPPDATA%\ChatGPT-to-PC\watchdog.ps1 and launches it at sign-in from
    the Startup folder through a hidden VBScript launcher.
.PARAMETER Profile
    tunnel-client profile name. Default: chatgpt-pc.
.PARAMETER TunnelClient
    Full path to tunnel-client.exe. Default: resolves "tunnel-client" on PATH.
.PARAMETER HealthUrl
    Ready endpoint to poll. Default: http://127.0.0.1:8080/readyz.
.PARAMETER CheckIntervalSeconds
    Seconds between health checks. Minimum 30. Default: 300.
.PARAMETER FailureLimit
    Consecutive failed health checks before restarting. Minimum 1. Default: 2.
#>
[CmdletBinding()]
param(
    [string]$Profile = 'chatgpt-pc',
    [string]$TunnelClient = 'tunnel-client',
    [string]$HealthUrl = 'http://127.0.0.1:8080/readyz',
    [int]$CheckIntervalSeconds = 300,
    [int]$FailureLimit = 2
)

$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'

if ($CheckIntervalSeconds -lt 30) { $CheckIntervalSeconds = 30 }
if ($FailureLimit -lt 1) { $FailureLimit = 1 }

$dataDir = Join-Path $env:LOCALAPPDATA 'ChatGPT-to-PC'
if (-not (Test-Path -LiteralPath $dataDir)) {
    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
}
$logPath = Join-Path $dataDir 'watchdog.log'

function Write-Log {
    param([string]$Message)
    try {
        if ((Test-Path -LiteralPath $logPath) -and ((Get-Item -LiteralPath $logPath).Length -gt 5MB)) {
            Move-Item -LiteralPath $logPath -Destination ($logPath + '.old') -Force
        }
    } catch { }
    try {
        $line = '{0} {1}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Message
        Add-Content -LiteralPath $logPath -Value $line -Encoding UTF8
    } catch { }
}

# One watchdog per profile, so two launches cannot fight over the same health port.
$mutexName = 'Local\ChatGPT-to-PC-Watchdog-' + ($Profile -replace '[^A-Za-z0-9_-]', '_')
$createdNew = $false
$mutex = [System.Threading.Mutex]::new($true, $mutexName, [ref]$createdNew)
if (-not $createdNew) {
    Write-Log "Another watchdog is already running for profile '$Profile'; exiting."
    exit 0
}

try {
    while ($true) {
        Write-Log "Starting tunnel-client (profile=$Profile)"
        $proc = $null
        try {
            $proc = Start-Process -FilePath $TunnelClient -ArgumentList @('run', '--profile', $Profile) -WindowStyle Hidden -PassThru -ErrorAction Stop
        } catch {
            Write-Log ('Could not start tunnel-client: {0}' -f $_.Exception.Message)
            Start-Sleep -Seconds 30
            continue
        }

        $failures = 0
        $lastCheck = Get-Date
        while (-not $proc.HasExited) {
            Start-Sleep -Seconds 10
            if ($proc.HasExited) { break }
            if (((Get-Date) - $lastCheck).TotalSeconds -ge $CheckIntervalSeconds) {
                $lastCheck = Get-Date
                $healthy = $false
                try {
                    $response = Invoke-WebRequest -UseBasicParsing -Uri $HealthUrl -TimeoutSec 10 -ErrorAction Stop
                    $healthy = ($response.StatusCode -eq 200)
                } catch {
                    $healthy = $false
                }
                if ($healthy) {
                    $failures = 0
                } else {
                    $failures++
                    Write-Log ('Health check failed ({0}/{1}): {2}' -f $failures, $FailureLimit, $HealthUrl)
                    if ($failures -ge $FailureLimit) {
                        Write-Log 'Health check failure limit reached; restarting tunnel-client'
                        try { $proc.Kill() } catch { }
                        break
                    }
                }
            }
        }

        $exitCode = 'unknown'
        try {
            if ($proc.HasExited) { $exitCode = $proc.ExitCode }
        } catch { }
        Write-Log ('tunnel-client exited (code={0}); restarting in 10 seconds' -f $exitCode)
        Start-Sleep -Seconds 10
    }
} finally {
    try { $mutex.ReleaseMutex() } catch { }
    try { $mutex.Dispose() } catch { }
}
