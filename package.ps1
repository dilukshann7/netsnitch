# Builds NetSnitch, puts everything it needs into dist\NetSnitch, and makes the
# files for a release from that: an installer and a zip.
# The installer needs Inno Setup 6, https://jrsoftware.org/isinfo.php
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

cargo build --release --workspace
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$metadata = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
$version = ($metadata.packages | Where-Object name -eq 'netsnitch').version

$dist = 'dist\NetSnitch'
New-Item -ItemType Directory -Force $dist | Out-Null
# Copies that were still open when an earlier version was replaced.
Remove-Item "$dist\netsnitch-old*.exe" -ErrorAction SilentlyContinue
Copy-Item "$target\release\netsnitch.exe", "$target\release\netsnitch-service.exe" $dist
Copy-Item vendor\windivert\WinDivert.dll, vendor\windivert\WinDivert64.sys $dist
Copy-Item vendor\windivert\LICENSE "$dist\WinDivert-LICENSE.txt"
Copy-Item crates\app\assets\fonts\OFL.txt "$dist\InterTight-LICENSE.txt"
Copy-Item LICENSE "$dist\LICENSE.txt"

$zip = "dist\NetSnitch-$version-portable.zip"
Remove-Item $zip -ErrorAction SilentlyContinue
Compress-Archive -Path $dist -DestinationPath $zip

$inno = (Get-Command ISCC -ErrorAction SilentlyContinue).Source, "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if ($inno) {
    # Drawn by the build script of the window.
    $icon = Get-ChildItem "$target\release\build\netsnitch-*\out\netsnitch.ico" |
        Sort-Object LastWriteTime | Select-Object -Last 1
    & $inno /Qp "/DVersion=$version" "/DIcon=$($icon.FullName)" installer\netsnitch.iss
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
} else {
    Write-Warning 'Inno Setup 6 was not found, so there is no installer.'
}
Get-ChildItem dist -File | Select-Object Name, Length
