# Smoke test of the Windows installer (docs/TASKS.md T21.8): installs silently, checks the
# toolchain from a Path a new terminal would get, uninstalls, and checks that the files,
# the Path entry, and the "Apps & features" entry are gone. With -Winget <manifest
# directory>, winget installs it from its manifests instead (T21.9).
param(
    [string] $Setup,
    [string] $Winget,
    [Parameter(Mandatory)] [ValidateSet('CurrentUser', 'AllUsers')] [string] $Mode,
    [Parameter(Mandatory)] [string] $Version
)
$ErrorActionPreference = 'Stop'

function Get-NewShellPath {
    [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
}
function Assert-True([bool] $Condition, [string] $Message) {
    if (-not $Condition) { throw "smoke test failed: $Message" }
}

if ($Mode -eq 'AllUsers') {
    $dir = Join-Path $env:ProgramFiles 'Lynx'
    $scope = 'Machine'
    $key = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Lynx'
} else {
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\Lynx'
    $scope = 'User'
    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Lynx'
}
$bin = Join-Path $dir 'bin'

if ($Winget) {
    $wingetScope = if ($Mode -eq 'AllUsers') { 'machine' } else { 'user' }
    $log = Join-Path ([IO.Path]::GetTempPath()) 'lynx-winget.log'
    $started = Get-Date
    $install = Start-Process winget -NoNewWindow -PassThru -ArgumentList @(
        'install', '--manifest', $Winget, '--scope', $wingetScope, '--silent', '--disable-interactivity',
        '--accept-package-agreements', '--accept-source-agreements', '--verbose-logs', '--log', $log)
    $null = $install.Handle # keeps the exit code readable after WaitForExit
    $finished = $install.WaitForExit(300000)
    if (-not $finished) {
        # Show where winget is stuck: what started since, its live log, and whether Lynx got installed.
        Get-CimInstance Win32_Process | Where-Object { $_.CreationDate -ge $started } |
            Format-Table ProcessId, ParentProcessId, Name, CommandLine -Wrap | Out-String -Width 300 | Write-Host
        $diag = Join-Path $env:LOCALAPPDATA 'Packages\Microsoft.DesktopAppInstaller_8wekyb3d8bbwe\LocalState\DiagOutputDir'
        Get-ChildItem $diag -Filter *.log -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -Last 1 |
            ForEach-Object { Write-Host "== $($_.FullName)"; Get-Content $_.FullName -Tail 80 | Write-Host }
        Write-Host "$bin exists: $(Test-Path $bin); uninstall entry: $(Test-Path $key)"
        throw 'smoke test failed: winget install did not finish in 5 minutes'
    }
    if (Test-Path $log) { Select-String -Path $log -Pattern 'Installer args|installer arguments' | ForEach-Object Line }
    Assert-True ($install.ExitCode -eq 0) "winget install exited with $($install.ExitCode)"
} else {
    $process = Start-Process -FilePath $Setup -ArgumentList '/S', "/$Mode" -Wait -PassThru
    Assert-True ($process.ExitCode -eq 0) "setup exited with $($process.ExitCode)"
}
Assert-True (Test-Path (Join-Path $bin 'lynxc.exe')) "lynxc.exe is not in $bin"
$entries = [Environment]::GetEnvironmentVariable('Path', $scope) -split ';'
Assert-True ($entries -contains $bin) "$bin is not on the $scope Path"
Assert-True (Test-Path $key) "no Apps & features entry at $key"

# A new terminal: the Path from the registry.
$env:Path = Get-NewShellPath
$lynxc = (Get-Command lynxc).Source
Assert-True ($lynxc -eq (Join-Path $bin 'lynxc.exe')) "lynxc on Path is $lynxc"
Assert-True ((& lynxc --version) -eq "lynxc $Version") 'lynxc --version'
Assert-True ((& lynx-lsp --version) -eq "lynx-lsp $Version") 'lynx-lsp --version'
Assert-True ((& den --version) -eq "den version $Version") 'den --version'
Assert-True ((& lynxup --version) -eq "lynxup version $Version") 'lynxup --version'
if ($env:LYNXUP_RELEASES) {
    # Installs this version again, from serve.sh, while lynxup itself runs from there.
    & lynxup show
    & lynxup update $Version --force
    Assert-True ($LASTEXITCODE -eq 0) 'lynxup update failed'
    Assert-True ((& lynxc --version) -eq "lynxc $Version") 'lynxc --version after lynxup update'
    Assert-True (Test-Path $key) 'lynxup update lost the Apps & features entry'
    $again = @([Environment]::GetEnvironmentVariable('Path', $scope) -split ';' | Where-Object { $_ -eq $bin })
    Assert-True ($again.Count -eq 1) "after lynxup update, $bin is on the $scope Path $($again.Count) times"
}
$work = Join-Path ([IO.Path]::GetTempPath()) ("lynx-smoke-" + [guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null
Push-Location $work
& den new hello
if ($LASTEXITCODE -ne 0) { throw 'den new failed' }
Set-Location hello
$output = (& den run) -join "`n"
Write-Output $output
Assert-True ($LASTEXITCODE -eq 0) 'den run failed'
Assert-True ($output -match 'Hello from hello!') 'den run did not print the greeting'
Pop-Location
Remove-Item -Recurse -Force $work

# The uninstaller copies itself elsewhere and returns at once: wait for the files to go.
$uninstall = (Get-ItemProperty $key).QuietUninstallString
Write-Output "uninstalling: $uninstall"
& cmd /c $uninstall
for ($i = 0; $i -lt 60 -and (Test-Path $dir); $i++) { Start-Sleep -Seconds 1 }
Assert-True (-not (Test-Path $dir)) "$dir is still there"
$entries = [Environment]::GetEnvironmentVariable('Path', $scope) -split ';'
Assert-True (-not ($entries -contains $bin)) "$bin is still on the $scope Path"
Assert-True (-not (Test-Path $key)) 'the Apps & features entry is still there'
Write-Output "The $Mode installation and uninstallation work."
