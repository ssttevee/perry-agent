# Build the Windows desktop package: a zip with perry-desktop.exe.
#
#   pwsh scripts/release/desktop-windows.ps1 [-SkipBuild]
#
# The output is dist\perry-desktop-<version>-windows-x86_64.zip (PERRY_DIST_DIR changes the
# directory). The exe has the Perry icon and the version information (ui/desktop/build.rs).
# The release build uses the Windows GUI subsystem, so the app has no console window.
#
# Needs: Rust (MSVC toolchain, the version of ui/rust-toolchain.toml), Visual Studio Build
# Tools with the Windows SDK, and Zig 0.17 (on PATH, or set ZIG).
param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'

$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$ui = Join-Path $root 'ui'

# The version of the UI workspace.
$manifest = Get-Content (Join-Path $ui 'Cargo.toml') -Raw
if ($manifest -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    throw 'cannot read the version from ui/Cargo.toml'
}
$version = $Matches[1]

$dist = if ($env:PERRY_DIST_DIR) { $env:PERRY_DIST_DIR } else { Join-Path $root 'dist' }
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$dist = (Resolve-Path $dist).Path

$zig = if ($env:ZIG) { $env:ZIG } else { 'zig' }
$zigVersion = & $zig version
if ($LASTEXITCODE -ne 0 -or $zigVersion -notlike '0.17.*') {
    throw "Zig 0.17 is needed, but '$zig' gave '$zigVersion' (see ui/README.md)."
}
$env:ZIG = $zig

if (-not $SkipBuild) {
    Write-Host "desktop-windows: build perry-desktop $version"
    Push-Location $ui
    try {
        cargo build --release --locked -p perry-desktop
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    } finally {
        Pop-Location
    }
}

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $ui 'target' }
$exe = Join-Path $targetDir 'release\perry-desktop.exe'
if (-not (Test-Path $exe)) { throw "$exe is missing" }

$name = "perry-desktop-$version-windows-x86_64"
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("perry-desktop-" + [guid]::NewGuid())
$pkg = Join-Path $work $name
New-Item -ItemType Directory -Force -Path $pkg | Out-Null
Copy-Item $exe (Join-Path $pkg 'perry-desktop.exe')
Copy-Item (Join-Path $root 'LICENSE-MIT') $pkg
Copy-Item (Join-Path $root 'LICENSE-APACHE') $pkg

@"
Perry desktop $version for Windows (x86_64)

Start:  double-click perry-desktop.exe
Log:    %APPDATA%\perry\Perry\data\desktop.log
Tokens: Windows Credential Manager.

The file is not signed. Windows SmartScreen can say "Windows protected your PC".
Click "More info", then "Run anyway".
"@ | Set-Content -Encoding ASCII (Join-Path $pkg 'README.txt')

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path $pkg -DestinationPath $zip
Remove-Item -Recurse -Force $work
Write-Host "desktop-windows: made $zip"
