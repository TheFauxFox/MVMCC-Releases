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
if (Select-String -Path src\update.rs -Pattern 'PUBLIC_KEY: \[u8; 32\] = \[0; 32\]' -Quiet) { throw "src\update.rs still has the all-zero PUBLIC_KEY: run node scripts\sign.mjs keygen first" }
if (-not $env:MVMCC_SIGNING_KEY) { throw "Set MVMCC_SIGNING_KEY to the signing key file (node scripts\sign.mjs keygen <file>)" }
if (git status --porcelain) { throw "Commit or stash your changes first: the release must match a commit." }
# The exe builds ../MVMCC-Core as it is, so Core must be a commit that others can get too.
$core = Join-Path (Split-Path -Parent (Get-Location)) "MVMCC-Core"
if (git -C $core status --porcelain) { throw "MVMCC-Core has uncommitted changes: the release would not match a commit." }
git fetch --quiet origin main; git -C $core fetch --quiet origin main
if (git rev-list origin/main..HEAD) { throw "MVMCC-UI has commits that are not pushed." }
if (git -C $core rev-list origin/main..HEAD) { throw "MVMCC-Core has commits that are not pushed." }
$env:MVMCC_COMMITS = "UI $(git rev-parse --short HEAD), Core $(git -C $core rev-parse --short HEAD)"
Write-Host "building $env:MVMCC_COMMITS"

cargo test; if ($LASTEXITCODE) { throw "tests failed" }
cargo clippy --all-targets -- -D warnings; if ($LASTEXITCODE) { throw "clippy failed" }
$oldFlags = $env:RUSTFLAGS
$env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$env:USERPROFILE=~"
try { cargo build --release; if ($LASTEXITCODE) { throw "build failed" } }
finally { $env:RUSTFLAGS = $oldFlags }

$name = "mvmcc-ui-windows-x64.exe"
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\mvmcc-ui.exe "dist\$name" -Force
$user = [Text.Encoding]::ASCII.GetBytes($env:USERNAME)
if ([Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("dist\$name")).Contains([Text.Encoding]::Latin1.GetString($user))) { throw "exe contains the build user name ($env:USERNAME)" }
$hash = (Get-FileHash "dist\$name" -Algorithm SHA256).Hash.ToLower()
"$hash  $name" | Set-Content "dist\$name.sha256" -Encoding ascii
Write-Host "dist\$name  sha256 $hash"
node scripts\sign.mjs sign $env:MVMCC_SIGNING_KEY "dist\$name"; if ($LASTEXITCODE) { throw "signing failed" }

if ($Publish) {
    gh release create "v$Version" "dist\$name" "dist\$name.sha256" "dist\$name.sig" --repo $Repo `
        --title "MVMCC $Version" --notes "MVMCC $Version ($env:MVMCC_COMMITS)"
    if ($LASTEXITCODE) { throw "gh release create failed" }
}
