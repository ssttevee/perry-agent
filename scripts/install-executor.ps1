# Install perry-executor on Windows and enroll it as a Scheduled Task.
#
#   & ([scriptblock]::Create((Invoke-WebRequest -UseBasicParsing '<release>/install-executor.ps1').Content)) --url https://perry.example --token <token>
#
# Options of this script (it passes all other arguments to `perry-executor.exe install`):
#   --version <x.y.z>   the release to install (the default is the release of this script)
#
# Environment:
#   PERRY_EXECUTOR_ARCHIVE      a local .zip archive to install. No download.
#   PERRY_EXECUTOR_SHA256SUMS   a local SHA256SUMS file to check a local archive against
#   PERRY_EXECUTOR_INSTALL_DIR  where to put the program (the default is %LOCALAPPDATA%\Perry\bin)
#   PERRY_EXECUTOR_RELEASE_URL  the base URL of the releases (for tests)
$ErrorActionPreference = 'Stop'

$DefaultVersion = '0.0.1'
$RepoUrl = if ($env:PERRY_EXECUTOR_RELEASE_URL) { $env:PERRY_EXECUTOR_RELEASE_URL } else { 'https://github.com/ssttevee/perry-agent/releases/download' }

function Fail([string]$Message) {
    Write-Error "install-executor: $Message"
    exit 1
}

# Take --version out of the arguments. The rest go to `perry-executor.exe install`.
$version = $DefaultVersion
$forward = New-Object System.Collections.Generic.List[string]
$i = 0
while ($i -lt $args.Count) {
    $arg = [string]$args[$i]
    if ($arg -eq '--version') {
        if ($i + 1 -ge $args.Count) { Fail '--version needs a value' }
        $version = [string]$args[$i + 1]
        $i += 2
    } elseif ($arg.StartsWith('--version=')) {
        $version = $arg.Substring(10)
        $i += 1
    } else {
        $forward.Add($arg)
        $i += 1
    }
}

$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
switch ($arch) {
    'AMD64' { $cpu = 'x86_64' }
    'ARM64' { $cpu = 'aarch64' }
    default { Fail "unsupported CPU: $arch" }
}
$target = "$cpu-pc-windows-msvc"
$archive = "perry-executor-$version-$target.zip"

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("perry-executor-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $archivePath = Join-Path $tmp $archive
    $sumsPath = Join-Path $tmp 'SHA256SUMS'
    if ($env:PERRY_EXECUTOR_ARCHIVE) {
        if (-not (Test-Path $env:PERRY_EXECUTOR_ARCHIVE)) { Fail "no such file: $($env:PERRY_EXECUTOR_ARCHIVE)" }
        Copy-Item $env:PERRY_EXECUTOR_ARCHIVE $archivePath
        if ($env:PERRY_EXECUTOR_SHA256SUMS) {
            Copy-Item $env:PERRY_EXECUTOR_SHA256SUMS $sumsPath
        } else {
            Write-Warning 'install-executor: a local archive is not checked (set PERRY_EXECUTOR_SHA256SUMS)'
        }
    } else {
        $base = "$RepoUrl/v$version"
        Write-Host "Downloading $archive"
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$archive" -OutFile $archivePath
        Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile $sumsPath
    }

    if (Test-Path $sumsPath) {
        $expected = $null
        foreach ($line in Get-Content $sumsPath) {
            $parts = $line -split '\s+', 2
            if ($parts.Count -eq 2 -and $parts[1].TrimStart('*') -eq $archive) { $expected = $parts[0]; break }
        }
        if (-not $expected) { Fail "SHA256SUMS has no entry for $archive" }
        $actual = (Get-FileHash -Algorithm SHA256 -Path $archivePath).Hash
        if ($expected.ToLowerInvariant() -ne $actual.ToLowerInvariant()) {
            Fail "the checksum of $archive does not match (expected $expected, got $actual)"
        }
        Write-Host 'Checksum OK'
    }

    $extract = Join-Path $tmp 'x'
    Expand-Archive -Path $archivePath -DestinationPath $extract
    $exe = Get-ChildItem -Path $extract -Recurse -Filter 'perry-executor.exe' | Select-Object -First 1
    if (-not $exe) { Fail 'the archive has no perry-executor.exe program' }

    $dir = if ($env:PERRY_EXECUTOR_INSTALL_DIR) { $env:PERRY_EXECUTOR_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Perry\bin' }
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $dest = Join-Path $dir 'perry-executor.exe'
    # A running program cannot be replaced, but it can be renamed.
    $old = "$dest.old"
    if (Test-Path $dest) {
        if (Test-Path $old) { Remove-Item -Force $old -ErrorAction SilentlyContinue }
        Move-Item -Force $dest $old
    }
    Copy-Item $exe.FullName $dest
    Write-Host "Installed $dest"

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($userPath -split ';') -notcontains $dir) {
        Write-Host "Note: $dir is not in your PATH. Add it to use perry-executor in a shell."
    }

    & $dest install @forward
    exit $LASTEXITCODE
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
