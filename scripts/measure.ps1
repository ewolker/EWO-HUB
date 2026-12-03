<#
.SYNOPSIS
    Measures start-up time and memory of the built application.

.DESCRIPTION
    Starts the release build, waits until the process reports an idle message
    queue, samples the working set of the application process and reads the
    start-up breakdown that the core wrote into its log.

    The WebView runtime lives in separate child processes, so the report also
    contains the private commit of the whole process tree - that is the real
    cost in RAM.

.PARAMETER Exe
    Path to the executable. Defaults to the release build.

.PARAMETER Seconds
    Sampling window in seconds.

.PARAMETER Interval
    Sampling interval in milliseconds.
#>
param(
    [string]$Exe = (Join-Path $PSScriptRoot "..\src-tauri\target\release\project-hub.exe"),
    [int]$Seconds = 20,
    [int]$Interval = 250
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $Exe)) {
    Write-Error "Executable not found: $Exe (run 'npm run build' first)"
}

$resolved = (Resolve-Path $Exe).Path
$logPath = Join-Path $env:APPDATA "com.projecthub.desktop\logs\hub.log"
$logBefore = if (Test-Path $logPath) { (Get-Content $logPath -Encoding UTF8).Count } else { 0 }
Write-Host "measuring $resolved"

function Get-ProcessTree {
    param([int]$RootId, [string]$ExeName)

    $all = Get-CimInstance Win32_Process
    $ids = New-Object System.Collections.Generic.List[int]
    $ids.Add($RootId)

    # The WebView runtime can be shared with an older instance of the
    # application, so its browser process is not always a child of the current
    # one. It is found by its command line instead.
    $browser = $all | Where-Object {
        $_.Name -like 'msedgewebview2*' -and $_.CommandLine -like ('*' + $ExeName + '*')
    } | Select-Object -First 1

    $frontier = @()
    if ($browser -ne $null) {
        $ids.Add([int]$browser.ProcessId)
        $frontier = @([int]$browser.ProcessId)
    }

    while ($frontier.Count -gt 0) {
        $children = @($all | Where-Object { $frontier -contains [int]$_.ParentProcessId })
        $frontier = @()
        foreach ($child in $children) {
            $childId = [int]$child.ProcessId
            if (-not $ids.Contains($childId)) {
                $ids.Add($childId)
                $frontier += $childId
            }
        }
    }

    return $ids
}

$watch = [System.Diagnostics.Stopwatch]::StartNew()
$process = Start-Process -FilePath $resolved -PassThru
$null = $process.WaitForInputIdle(20000)
$queueIdleMs = $watch.Elapsed.TotalMilliseconds

$samples = New-Object System.Collections.Generic.List[double]
while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
    try {
        $process.Refresh()
        if (-not $process.HasExited) {
            $samples.Add([double]$process.WorkingSet64 / 1MB)
        }
    } catch {
        break
    }
    Start-Sleep -Milliseconds $Interval
}

$treePrivateMb = $null
$treeProcesses = 0
try {
    $process.Refresh()
    $private = 0.0
    $exeName = [System.IO.Path]::GetFileName($resolved)
    foreach ($childId in (Get-ProcessTree -RootId $process.Id -ExeName $exeName)) {
        $child = Get-Process -Id $childId -ErrorAction SilentlyContinue
        if ($child -ne $null) {
            $private += [double]$child.PrivateMemorySize64
            $treeProcesses += 1
        }
    }
    $treePrivateMb = [math]::Round($private / 1MB, 2)
} catch {
    Write-Host "process tree sampling failed: $($_.Exception.Message)"
}

if (-not $process.HasExited) {
    $null = $process.CloseMainWindow()
    Start-Sleep -Milliseconds 800
    if (-not $process.HasExited) {
        $process.Kill()
    }
}

$watch.Stop()

# The core writes its own start-up breakdown into the log.
$coreReadyMs = $null
$firstPaintMs = $null
if (Test-Path $logPath) {
    $lines = Get-Content $logPath -Encoding UTF8 | Select-Object -Skip $logBefore
    foreach ($line in $lines) {
        if ($line -match "core ready in ([0-9.]+) ms") { $coreReadyMs = [double]$Matches[1] }
        if ($line -match "first paint in ([0-9.]+) ms") { $firstPaintMs = [double]$Matches[1] }
    }
}

$avg = 0.0
$max = 0.0
$min = [double]::MaxValue
if ($samples.Count -gt 0) {
    $avg = ($samples | Measure-Object -Average).Average
    $max = ($samples | Measure-Object -Maximum).Maximum
    $min = ($samples | Measure-Object -Minimum).Minimum
}

$report = [ordered]@{
    executable = $resolved
    queueIdleMs = [math]::Round($queueIdleMs, 1)
    coreReadyMs = $coreReadyMs
    firstPaintMs = $firstPaintMs
    samples = $samples.Count
    workingSetMinMb = [math]::Round($min, 2)
    workingSetAvgMb = [math]::Round($avg, 2)
    workingSetMaxMb = [math]::Round($max, 2)
    treeProcesses = $treeProcesses
    treePrivateMb = $treePrivateMb
    observedSeconds = [math]::Round($watch.Elapsed.TotalSeconds, 1)
}

$report | ConvertTo-Json | Out-String | Write-Host
$report | ConvertTo-Json | Set-Content -Path (Join-Path $PSScriptRoot "..\docs\measurements.json") -Encoding UTF8
