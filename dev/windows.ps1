# Builds a package on the Windows test machine, starts it on the logged-in
# desktop and shows what it prints until it ends. dev/windows.sh runs this over
# SSH, whose own session has no desktop: a scheduled task reaches it.
param([string]$Package, [string[]]$Arguments)

$ErrorActionPreference = 'Stop'
# The task commands come from a module, which doesn't see the line above.
$PSDefaultParameterValues = @{ '*-ScheduledTask*:ErrorAction' = 'Stop' }
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$root = Split-Path (Split-Path $PSScriptRoot)
$repo = if (Test-Path "$root\ari-desktop\crates\$Package") { "$root\ari-desktop" } else { "$root\ari-engine" }

# Windows won't let the build replace a program that is running.
Get-Process | Where-Object { $_.Path -like "$root\*" } | Stop-Process -Force

Push-Location $repo
cargo build --package $Package
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Pop-Location

# Ari's place in the Start menu, until it has an installer.
if ($Package -eq 'ari-windows') {
    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut("$([Environment]::GetFolderPath('Programs'))\Ari.lnk")
    $shortcut.TargetPath = "$repo\target\debug\$Package.exe"
    $shortcut.Save()
}

$log = "$root\$Package.log"
Set-Content $log '' -NoNewline
$quoted = $Arguments | ForEach-Object { '"' + ($_ -replace '"', '\"') + '"' }
$command = "`"$repo\target\debug\$Package.exe`" $quoted > `"$log`" 2>&1"
$task = "Ari test $Package"
Register-ScheduledTask $task -Force `
    -Action (New-ScheduledTaskAction cmd "/c `"$command`"" -WorkingDirectory $root) `
    -Principal (New-ScheduledTaskPrincipal $env:USERNAME -LogonType Interactive -RunLevel Limited) | Out-Null
Start-ScheduledTask $task

# What Task Scheduler reports in place of an exit code.
$running = 0x41301
$notStarted = 0x41303
$file = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite')
$reader = New-Object IO.StreamReader $file, ([Text.Encoding]::UTF8)
$started = Get-Date
do {
    Start-Sleep -Milliseconds 200
    $result = (Get-ScheduledTaskInfo $task).LastTaskResult
    [Console]::Write($reader.ReadToEnd())
    if ($result -eq $notStarted -and ((Get-Date) - $started).TotalSeconds -gt 10) {
        throw "$Package didn't start. Is anyone logged in to the Windows desktop?"
    }
} while ($result -in $running, $notStarted)
Unregister-ScheduledTask $task -Confirm:$false
exit $result
