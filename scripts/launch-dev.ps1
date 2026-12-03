// Starts EWO HUB in Tauri development mode straight from the repository.
// The desktop shortcut for debug mode calls this script.

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root

# The Rust toolchain is installed locally, not through rustup on this machine.
$rustBin = Join-Path $root '.toolchain\rust\bin'
if (Test-Path -LiteralPath $rustBin) {
    $env:PATH = $rustBin + ';' + $env:PATH
}

$npm = Join-Path $env:ProgramFiles 'nodejs\npm.cmd'
if (-not (Test-Path -LiteralPath $npm)) {
    $npm = (Get-Command npm.cmd -ErrorAction Stop).Source
}

$Host.UI.RawUI.WindowTitle = 'EWO HUB - dev'
Write-Host '[EWO HUB] development mode' -ForegroundColor Green
Write-Host "root: $root"

& $npm run dev

if ($LASTEXITCODE -ne 0) {
    Write-Host "dev mode exited with code $LASTEXITCODE" -ForegroundColor Red
    Read-Host 'Press Enter to close'
}
