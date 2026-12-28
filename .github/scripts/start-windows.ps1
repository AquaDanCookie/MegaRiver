# Starts a packaged megariver.exe the way a user would and checks that its window opens,
# that it hides in the tray, comes back, and quits. The profile is a temporary folder.
#
# GitHub's runners have no OpenGL driver, so a copy of the program runs next to Mesa's.
param([Parameter(Mandatory)] [string] $Exe, [string] $Picture)
$ErrorActionPreference = "Stop"

$work = Join-Path ([IO.Path]::GetTempPath()) "megariver-start"
Remove-Item $work -Recurse -Force -ErrorAction Ignore
$null = New-Item -ItemType Directory "$work/mesa", "$work/app", "$work/profile"

$mesa = "26.3.3"
$archive = "$work/mesa.7z"
Invoke-WebRequest -OutFile $archive `
    "https://github.com/pal1000/mesa-dist-win/releases/download/$mesa/mesa3d-$mesa-release-msvc.7z"
$hash = "13e1eac06eae95235d9fc539479e76249aae620073db2a9f3724c25a4d92f48c"
if ((Get-FileHash $archive).Hash -ne $hash) { throw "The Mesa download has changed" }
7z x $archive "-o$work/mesa" "x64/opengl32.dll" "x64/libgallium_wgl.dll" | Out-Null
Copy-Item $Exe, "$work/mesa/x64/*.dll" "$work/app"
$program = "$work/app/$(Split-Path -Leaf $Exe)"

$version = (Get-Item $program).VersionInfo
Write-Host "$($version.ProductName) $($version.ProductVersion)"
if ($version.ProductName -ne "MegaRiver") { throw "The version details are missing" }

$env:MEGARIVER_HOME = "$work/profile"
$env:GALLIUM_DRIVER = "llvmpipe"

function Wait-Until($what, [scriptblock] $done, $seconds = 60) {
    $end = (Get-Date).AddSeconds($seconds)
    while (-not (& $done)) {
        if ((Get-Date) -gt $end) { throw "Waited for: $what" }
        Start-Sleep -Milliseconds 250
    }
    Write-Host "ok: $what"
}

function Test-Window($process) {
    $process.Refresh()
    if ($process.HasExited) { throw "MegaRiver ended with code $($process.ExitCode)" }
    $process.MainWindowTitle -eq "MegaRiver"
}

function Start-Second {
    $second = Start-Process $program -PassThru
    if (-not $second.WaitForExit(15000)) { throw "A second MegaRiver kept running" }
    Write-Host "ok: the second start ended with code $($second.ExitCode)"
}

Set-Content "$work/profile/config.json" '{ "desktop": { "close_to_tray": true } }'
$app = Start-Process $program -PassThru
$null = $app.Handle
try {
    Wait-Until "the window" { Test-Window $app }
    Start-Sleep -Seconds 8
    if (-not (Test-Window $app)) { throw "The window is gone" }
    $key = (Get-Content "$work/profile/vault.key" -Raw | ConvertFrom-Json).store
    Write-Host "ok: the vault key is kept in: $key"
    if ($Picture) {
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $image = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
        [System.Drawing.Graphics]::FromImage($image).CopyFromScreen(0, 0, 0, 0, $image.Size)
        $image.Save($Picture)
    }
    Start-Second

    $null = $app.CloseMainWindow()
    Wait-Until "the window to hide in the tray" { -not (Test-Window $app) }
    Start-Sleep -Seconds 3
    Start-Second
    Wait-Until "the window to come back" { Test-Window $app }
}
finally {
    Stop-Process -Id $app.Id -Force -ErrorAction Ignore
}
$app.WaitForExit()

Set-Content "$work/profile/config.json" '{ "desktop": { "close_to_tray": false } }'
$app = Start-Process $program -PassThru
$null = $app.Handle
Wait-Until "the window of a new start" { Test-Window $app }
Start-Sleep -Seconds 3
$null = $app.CloseMainWindow()
if (-not $app.WaitForExit(20000)) { $app.Kill(); throw "MegaRiver did not quit" }
if ($app.ExitCode -ne 0) { throw "MegaRiver ended with code $($app.ExitCode)" }
Write-Host "ok: closing the window quits"
