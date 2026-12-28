# Run with PowerShell 7 after cargo build --locked --release -p vsr-app.
param([string]$ExpectedVersion = '')
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$previousProfile = $env:VSRUSTIUM_USER_DATA_DIR
$tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$leaf = "vsrustium-package-$([guid]::NewGuid())"
$stage = (New-Item -ItemType Directory -Path (Join-Path $tempRoot $leaf)).FullName
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $metadata = cargo metadata --format-version 1 --no-deps --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
    $workspace = $metadata | ConvertFrom-Json
    $version = ($workspace.packages | Where-Object name -eq 'vsr-app').version
    if ($version -notmatch '^\d+\.\d+\.\d+$' -or ($ExpectedVersion -and $ExpectedVersion -cne $version)) {
        throw "Unexpected Cargo version: $version (expected $ExpectedVersion)"
    }
    if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -cne "v$version") {
        throw "Tag $env:GITHUB_REF_NAME does not match v$version"
    }

    $binary = Join-Path $workspace.target_directory 'release/vsr-app.exe'
    $stream = [IO.File]::OpenRead($binary)
    try {
        $pe = [System.Reflection.PortableExecutable.PEReader]::new($stream)
        try {
            if ($pe.PEHeaders.CoffHeader.Machine -ne 'Amd64') {
                throw 'Expected an x86_64 Windows executable'
            }
        } finally { $pe.Dispose() }
    } finally { $stream.Dispose() }
    $output = Join-Path $workspace.target_directory 'windows'
    $name = "vsrustium-$version-windows-x86_64.zip"
    $archive = Join-Path $stage $name
    $files = Join-Path $stage 'portable'
    New-Item -ItemType Directory -Path $files | Out-Null
    Copy-Item -LiteralPath $binary -Destination $files
    Copy-Item -Path 'LICENSE', 'README.md', 'CHANGELOG.md', 'crates/vsr-app/assets/LICENSE-*', 'crates/vsr-app/assets/NOTICE.md' -Destination $files
    Compress-Archive -Path "$files/*" -DestinationPath $archive
    $verify = Join-Path $stage 'verify'
    Expand-Archive -LiteralPath $archive -DestinationPath $verify
    $exe = Join-Path $verify 'vsr-app.exe'
    if ((Get-FileHash -LiteralPath $exe).Hash -ne (Get-FileHash -LiteralPath $binary).Hash) {
        throw 'Portable executable differs from the release executable'
    }

    $env:VSRUSTIUM_USER_DATA_DIR = Join-Path $stage 'profile'
    $actual = & $exe --version
    if ($LASTEXITCODE -ne 0 -or $actual -isnot [string] -or $actual -cne "VSRustium $version") {
        throw "Unexpected executable version: $actual"
    }
    $smoke = & $exe --smoke-test
    if ($LASTEXITCODE -ne 0 -or $smoke -isnot [string] -or $smoke -notlike 'OK (*)') {
        throw "Packaged executable failed its smoke test: $smoke"
    }
    $digest = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    New-Item -ItemType Directory -Path $output -Force | Out-Null
    $destination = Join-Path $output $name
    Copy-Item -LiteralPath $archive -Destination $destination -Force
    if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ne $digest) {
        throw 'Portable archive changed during copy'
    }
    [IO.File]::WriteAllText("$destination.sha256", "$digest  $name" + [char]10, [Text.Encoding]::ASCII)
    Write-Host "Verified $destination $smoke"
    Write-Output $destination
} finally {
    $env:VSRUSTIUM_USER_DATA_DIR = $previousProfile
    Pop-Location
    $resolved = (Resolve-Path -LiteralPath $stage).Path
    if ($resolved -eq (Join-Path $tempRoot $leaf)) {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
