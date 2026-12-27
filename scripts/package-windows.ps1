# Run with PowerShell 7 after cargo build --locked --release -p vsr-app.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Push-Location (Split-Path -Parent $PSScriptRoot)
$stage = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
try {
    $metadata = cargo metadata --format-version 1 --no-deps --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
    $workspace = $metadata | ConvertFrom-Json
    $version = ($workspace.packages | Where-Object name -eq 'vsr-app').version
    if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -ne "v$version") {
        throw "Tag $env:GITHUB_REF_NAME does not match v$version"
    }

    $output = Join-Path $PWD 'target/windows'
    $archive = Join-Path $output "vsrustium-$version-windows-x86_64.zip"
    $files = Join-Path $stage 'portable'
    New-Item -ItemType Directory -Force -Path $files, $output | Out-Null
    Copy-Item (Join-Path $workspace.target_directory 'release/vsr-app.exe') $files
    Copy-Item -Path 'LICENSE', 'README.md', 'CHANGELOG.md', 'crates/vsr-app/assets/LICENSE-*', 'crates/vsr-app/assets/NOTICE.md' -Destination $files
    Compress-Archive -Path "$files/*" -DestinationPath $archive -Force
    $verify = Join-Path $stage 'verify'
    Expand-Archive -LiteralPath $archive -DestinationPath $verify
    $exe = Join-Path $verify 'vsr-app.exe'
    $actual = & $exe --version
    if ($LASTEXITCODE -ne 0 -or $actual -ne "VSRustium $version") {
        throw "Unexpected executable version: $actual"
    }
    & $exe --smoke-test
    if ($LASTEXITCODE -ne 0) { throw 'Packaged executable failed its smoke test' }
    $digest = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    "$digest  $(Split-Path -Leaf $archive)" | Set-Content -LiteralPath "$archive.sha256" -Encoding ascii
    Write-Host "Verified $archive"
} finally {
    Pop-Location
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
