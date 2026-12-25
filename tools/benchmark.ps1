# TurboRAM Cache benchmark
# Times reading every file in a folder you choose.
# How to use it honestly:
#   1. In TurboRAM Cache, turn OFF "Cache on launch".
#   2. Restart the PC. Run this script. (No cache run)
#   3. Restart the PC. Start the cache, wait for "Ready". Run again.
#   4. Repeat 3 times each. Compare the middle (median) results.
# The built-in speed test alone is not proof; this restart method is.

$folder = Read-Host "Type the folder path to read (example D:\Games\MyGame)"
if (-not (Test-Path $folder)) {
    Write-Host "Folder not found."
    Read-Host "Press Enter to close"
    exit
}

$files = Get-ChildItem -Path $folder -Recurse -File -ErrorAction SilentlyContinue
$totalMB = ($files | Measure-Object Length -Sum).Sum / 1MB
Write-Host ("Reading {0} files, {1:N0} MB total..." -f $files.Count, $totalMB)

$buffer = New-Object byte[] (1MB)
$timer = [System.Diagnostics.Stopwatch]::StartNew()
foreach ($file in $files) {
    try {
        $stream = [System.IO.File]::OpenRead($file.FullName)
        while ($stream.Read($buffer, 0, $buffer.Length) -gt 0) { }
        $stream.Close()
    } catch { }
}
$timer.Stop()

$seconds = $timer.Elapsed.TotalSeconds
$mbPerSec = if ($seconds -gt 0) { $totalMB / $seconds } else { 0 }
$result = "Folder: $folder`r`nFiles: $($files.Count)`r`nSize MB: $([Math]::Round($totalMB))`r`nTime seconds: $([Math]::Round($seconds, 2))`r`nSpeed MB/s: $([Math]::Round($mbPerSec))`r`nWhen: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Write-Host $result
$result | Out-File -FilePath "$PSScriptRoot\benchmark-result.txt" -Encoding utf8
Write-Host "Saved to benchmark-result.txt next to this script."
Read-Host "Press Enter to close"
