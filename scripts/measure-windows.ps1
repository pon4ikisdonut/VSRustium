#Requires -Version 7.3
<#
.SYNOPSIS
    Open fresh VSRustium windows on Windows and write process measurements as JSON.
.DESCRIPTION
    Build first with cargo build --release --locked -p vsr-app.
    Run ./scripts/measure-windows.ps1 and leave the windows untouched while sampling.
    This observes the first main window handle, not a fully painted frame or a cold disk.
    Each run uses its own profile, with update checks disabled. No existing window is closed.
#>
[CmdletBinding()]
param(
    [string]$Executable,
    [ValidateRange(1, 10)][int]$Runs = 1,
    [ValidateRange(1, 60)][int]$SettleSeconds = 5,
    [ValidateRange(1, 120)][int]$SampleSeconds = 5
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Run this script on Windows.' }
if (-not $Executable) {
    $target = $env:CARGO_TARGET_DIR
    if (-not $target) { $target = Join-Path $PSScriptRoot '../target' }
    $Executable = Join-Path $target 'release/vsr-app.exe'
}
$binary = Get-Item -LiteralPath $Executable
if ($binary.PSIsContainer -or $binary.Extension -ne '.exe') { throw 'Expected a VSRustium executable.' }

function New-VsrMeasurementProject([string]$Root) {
    # Mirror the indexed UTF-8 text files of workbench_bench.rs (no ignored directories).
    $lines = "const value = '雪';`r`n" * 160
    $matchingLine = "Ж🌍e$([char]0x0301) vsrustium_search_token vsrustium_search_token`r`n"
    for ($i = 0; $i -lt 1024; $i++) {
        $folder = Join-Path $Root ('src_{0:d2}' -f [int][Math]::Floor($i / 16))
        if ($i % 16 -eq 0) { [void][IO.Directory]::CreateDirectory($folder) }
        $body = "source $i`r`n"
        if ($i % 8 -eq 0) { $body += $matchingLine }
        $body += $lines
        $body += ' ' * (4096 - [Text.Encoding]::UTF8.GetByteCount($body))
        $bytes = [Text.Encoding]::UTF8.GetBytes($body)
        if ($bytes.Length -ne 4096) { throw 'Unexpected fixture size' }
        [IO.File]::WriteAllBytes((Join-Path $folder ('file_{0:d4}.txt' -f $i)), $bytes)
    }
}

function Measure-VsrWindow([int]$Run, [string]$Scenario) {
    $profileDir = Join-Path $scratch.FullName "$Run-$Scenario"
    $user = [IO.Directory]::CreateDirectory((Join-Path $profileDir 'config/User'))
    [IO.File]::WriteAllText((Join-Path $user.FullName 'settings.json'), '{"update.mode":"none","files.hotExit":"off"}')
    $info = [Diagnostics.ProcessStartInfo]::new($binary.FullName)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $scratch.FullName
    $info.Environment['VSRUSTIUM_USER_DATA_DIR'] = $profileDir
    $info.Environment['GIT_CEILING_DIRECTORIES'] = $scratch.FullName
    foreach ($key in 'GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE') { [void]$info.Environment.Remove($key) }
    $info.ArgumentList.Add('--new-window')
    if ($Scenario -eq 'project') { $info.ArgumentList.Add($folderPath) }

    $watch = [Diagnostics.Stopwatch]::StartNew()
    $proc = [Diagnostics.Process]::Start($info)
    try {
        do {
            $proc.Refresh()
            if ($proc.HasExited) { throw "Editor exited before window detection with code $($proc.ExitCode)" }
            if ($proc.MainWindowHandle -ne [IntPtr]::Zero) { break }
            if ($watch.Elapsed.TotalSeconds -ge 30) { throw 'Timed out waiting for an editor window' }
            Start-Sleep -Milliseconds 10
        } while ($true)
        $windowMs = $watch.Elapsed.TotalMilliseconds
        Start-Sleep -Seconds $SettleSeconds
        $proc.Refresh()
        if ($proc.HasExited) { throw 'Editor quit during warm-up' }
        $cpuStart = $proc.TotalProcessorTime
        $watch.Restart()
        $samples = for ($i = 0; $i -lt $SampleSeconds; $i++) {
            Start-Sleep -Seconds 1
            $proc.Refresh()
            if ($proc.HasExited -or $proc.MainWindowHandle -eq [IntPtr]::Zero) {
                throw 'Editor window closed during the idle sample'
            }
            [pscustomobject]@{ rss = $proc.WorkingSet64; private = $proc.PrivateMemorySize64 }
        }
        $cpuTime = ($proc.TotalProcessorTime - $cpuStart).TotalSeconds
        $elapsed = $watch.Elapsed.TotalSeconds
        [ordered]@{
            run = $Run
            scenario = $Scenario
            window_detected_ms = [Math]::Round($windowMs, 2)
            idle_sample_seconds = [Math]::Round($elapsed, 3)
            mean_working_set_bytes = [long](($samples | Measure-Object rss -Average).Average)
            mean_private_bytes = [long](($samples | Measure-Object private -Average).Average)
            cpu_seconds = $cpuTime
            cpu_percent_one_core = [Math]::Round(100 * $cpuTime / $elapsed, 3)
            cpu_percent_machine = [Math]::Round(100 * $cpuTime / $elapsed / $machine.NumberOfLogicalProcessors, 3)
        }
    } finally {
        try {
            if (-not $proc.HasExited) {
                [void]$proc.CloseMainWindow()
                if (-not $proc.WaitForExit(10000)) {
                    throw "Close the measurement window (PID $($proc.Id)) manually. Files kept in $($scratch.FullName)"
                }
            }
        } finally { $proc.Dispose() }
    }
}

$machine = Get-CimInstance Win32_ComputerSystem
$scratch = [IO.Directory]::CreateTempSubdirectory('vsrustium-measure-')
$folderPath = Join-Path $scratch.FullName 'workspace'
try {
    New-VsrMeasurementProject $folderPath
    $measurements = for ($n = 1; $n -le $Runs; $n++) {
        Measure-VsrWindow $n 'empty'
        Measure-VsrWindow $n 'project'
    }
    [ordered]@{
        schema = 1
        method = 'Main window handle detection at 10 ms polling intervals, no cache flush. Process only.'
        os = [Environment]::OSVersion.VersionString
        processor = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
        logical_processors = $machine.NumberOfLogicalProcessors
        physical_memory_bytes = $machine.TotalPhysicalMemory
        binary_bytes = $binary.Length
        binary_sha256 = (Get-FileHash -LiteralPath $binary.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        project_files = 1024
        project_bytes = 4194304
        settle_seconds = $SettleSeconds
        samples = $measurements
    } | ConvertTo-Json -Depth 4
} catch {
    Write-Warning "Measurement interrupted. Temporary files retained at $($scratch.FullName)"
    throw
}
$resolved = (Resolve-Path -LiteralPath $scratch.FullName).Path
if ($resolved -eq $scratch.FullName -and $scratch.Name.StartsWith('vsrustium-measure-') -and
    [IO.Path]::TrimEndingDirectorySeparator($scratch.Parent.FullName) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath())) {
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
