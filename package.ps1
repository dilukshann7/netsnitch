# Builds NetSnitch and puts everything it needs into dist\NetSnitch.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

cargo build --release --workspace
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$dist = 'dist\NetSnitch'
New-Item -ItemType Directory -Force $dist | Out-Null
# Copies that were still open when an earlier version was replaced.
Remove-Item "$dist\netsnitch-old*.exe" -ErrorAction SilentlyContinue
Copy-Item target\release\netsnitch.exe, target\release\netsnitch-service.exe $dist
Copy-Item vendor\windivert\WinDivert.dll, vendor\windivert\WinDivert64.sys $dist
Copy-Item vendor\windivert\LICENSE "$dist\WinDivert-LICENSE.txt"
Copy-Item crates\app\assets\fonts\OFL.txt "$dist\InterTight-LICENSE.txt"
Copy-Item LICENSE "$dist\LICENSE.txt"
Get-ChildItem $dist | Select-Object Name, Length
