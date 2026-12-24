# Tests the Windows packages of release.yml: unpacks the zip, then installs Floret
# for this user, adds the command line and uninstalls it all again.
#
# Meant for GitHub's throwaway machines. It changes the PATH of whoever runs it,
# and stops if Floret is installed already.
param(
    [Parameter(Mandatory)] [string] $Folder,
    [Parameter(Mandatory)] [string] $Version
)

$ErrorActionPreference = 'Stop'
# Not TEMP if there is a choice: on GitHub's machines that is a short 8.3 path,
# which would not compare equal to what ends up on the PATH.
$temp = $env:RUNNER_TEMP ? $env:RUNNER_TEMP : [IO.Path]::GetTempPath()
$root = Join-Path $temp "floret-package-test-$PID"
$app = Join-Path $root 'installed'
$log = Join-Path $root 'setup.log'

function Assert-Version([string] $Dir) {
    foreach ($name in 'floret', 'floret-cli') {
        # The pipe also makes PowerShell wait for floret.exe, a GUI program.
        $actual = (& (Join-Path $Dir "$name.exe") --version | Out-String).Trim()
        if ($actual -ne "$name $Version") {
            throw "$Dir\$name.exe says '$actual' instead of '$name $Version'"
        }
    }
}

function Test-UserPath {
    $entries = [Environment]::GetEnvironmentVariable('Path', 'User') -split ';'
    @($entries | Where-Object { $_.TrimEnd('\') -eq $app }).Count -gt 0
}

function Get-UninstallEntry {
    Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction Ignore |
        Where-Object { $_.PSObject.Properties['DisplayName'] -and $_.DisplayName -like 'Floret*' }
}

# Start-Process waits for the program and everything it starts. That matters for
# the uninstaller, which continues in a copy of itself.
function Invoke-Quietly([string] $Program, [string[]] $Options) {
    $all = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$log`"") + $Options
    $process = Start-Process -FilePath $Program -ArgumentList $all -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        Get-Content $log -ErrorAction Ignore | Write-Host
        throw "$Program ended with exit code $($process.ExitCode)"
    }
}

if (Get-UninstallEntry) {
    throw 'Floret is installed here already, and this test would remove it'
}
New-Item -ItemType Directory $root | Out-Null

$portable = Join-Path $root 'portable'
Expand-Archive (Join-Path $Folder "floret-$Version-windows-x64.zip") $portable
$files = 'LICENSE.txt', 'NOTICE.txt', 'THIRD-PARTY-LICENSES.txt', 'floret-cli.exe', 'floret.exe'
$difference = Compare-Object $files @(Get-ChildItem $portable -Recurse -Name)
if ($difference) { throw "The zip has other files than expected: $($difference | Out-String)" }
Assert-Version $portable
Write-Host 'The zip is fine'

$setup = Join-Path $Folder "floret-$Version-windows-x64-setup.exe"
Invoke-Quietly $setup "/DIR=`"$app`""
Assert-Version $app
if (-not (Get-UninstallEntry)) { throw 'Windows does not list Floret as installed' }
if (Test-UserPath) { throw 'Setup changed the PATH without being asked' }
Write-Host 'Setup is fine'

Invoke-Quietly $setup "/DIR=`"$app`"", '/TASKS=cli'
Assert-Version $app
if (-not (Test-UserPath)) { throw 'The task "cli" did not add Floret to the PATH' }
Write-Host 'Setup with the command line is fine'

Invoke-Quietly (Join-Path $app 'unins000.exe') @()
# The last step, deleting the uninstaller, may come a moment later.
for ($i = 0; (Test-Path $app) -and $i -lt 30; $i++) { Start-Sleep 1 }
if (Test-Path $app) { throw "Left behind: $(Get-ChildItem $app -Recurse -Name)" }
if (Get-UninstallEntry) { throw 'Windows still lists Floret as installed' }
if (Test-UserPath) { throw 'Floret is still on the PATH' }
Write-Host 'Uninstalling is fine'

Remove-Item $root -Recurse -Force
