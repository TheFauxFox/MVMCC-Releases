# Builds the release exe and its checksum on this machine, so no Actions minutes are used.
#
#   .\scripts\release.ps1 -Version 0.2.0            builds dist\ and stops
#   .\scripts\release.ps1 -Version 0.2.0 -Publish   also creates the GitHub release
#
# The app looks for the newest release of MVMCC-Releases, which must be public for
# users to see it. -Version must match Cargo.toml, so bump that (and commit) first.
param(
    [Parameter(Mandatory)][string]$Version,
    [switch]$Publish,
    [string]$Repo = "TheFauxFox/MVMCC-Releases"
)
$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)

$declared = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
if ($declared -ne $Version) { throw "Cargo.toml says $declared, not $Version" }
if (git status --porcelain) { throw "Commit or stash your changes first: the release must match a commit." }

cargo test; if ($LASTEXITCODE) { throw "tests failed" }
cargo clippy --all-targets -- -D warnings; if ($LASTEXITCODE) { throw "clippy failed" }
cargo build --release; if ($LASTEXITCODE) { throw "build failed" }

$name = "mvmcc-ui-windows-x64.exe"
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\mvmcc-ui.exe "dist\$name" -Force
$hash = (Get-FileHash "dist\$name" -Algorithm SHA256).Hash.ToLower()
"$hash  $name" | Set-Content "dist\$name.sha256" -Encoding ascii
Write-Host "dist\$name  sha256 $hash"

if ($Publish) {
    gh release create "v$Version" "dist\$name" "dist\$name.sha256" --repo $Repo `
        --title "MVMCC $Version" --notes "MVMCC $Version"
    if ($LASTEXITCODE) { throw "gh release create failed" }
}
