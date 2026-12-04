# EWO HUB: full start from scratch.
# Right-click -> "Run with PowerShell", or double-click start-hub.cmd.

$ErrorActionPreference = 'Stop'

$env:PATH = 'C:\Users\SystemX\Documents\project_hub\.toolchain\rust\bin;' + $env:PATH
Set-Location -LiteralPath 'C:\Users\SystemX\Documents\GitHub\project-hub'

if (Get-Process -Name 'project-hub' -ErrorAction SilentlyContinue) {
    Write-Host 'EWO HUB is already running. Close it first, then run this again.'
    exit 0
}

# A previous run may have left the dev server on port 1420 without the app.
$stale = Get-NetTCPConnection -LocalPort 1420 -State Listen -ErrorAction SilentlyContinue
if ($stale) {
    $owner = Get-Process -Id $stale.OwningProcess -ErrorAction SilentlyContinue
    if ($owner -and $owner.ProcessName -eq 'node') {
        Write-Host 'Stopping a stale dev server on port 1420...'
        Stop-Process -Id $owner.Id -Force
        Start-Sleep -Seconds 1
    }
}

npm install
if ($LASTEXITCODE -ne 0) { throw "npm install failed with $LASTEXITCODE" }

npm run icon
if ($LASTEXITCODE -ne 0) { throw "npm run icon failed with $LASTEXITCODE" }

npm run plugin:build
if ($LASTEXITCODE -ne 0) { throw "npm run plugin:build failed with $LASTEXITCODE" }

npm run dev
