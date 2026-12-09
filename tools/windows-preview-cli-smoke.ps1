# Builder-only: run a copy of the release binary we just built. Never run a
# downloaded ZIP to validate it; the offline recipient verifier is separate.
#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Executable,
    [Parameter(Mandatory)][string] $ExpectedSha256,
    [Parameter(Mandatory)][string] $TemporaryParent
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Invoke-PreviewCli([string] $Image, [string[]] $Argv, [string] $Scratch) {
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $Image
    $info.WorkingDirectory = Split-Path -Parent $Image
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    foreach ($arg in $Argv) { $info.ArgumentList.Add($arg) }
    # Don't let the executable find dev DLLs in the build's PATH or load a
    # real user's settings or vault. These CLI actions do not open a window.
    $info.Environment.Clear()
    if ($IsWindows) {
        $system = [Environment]::SystemDirectory
        $win = Split-Path -Parent $system
        $info.Environment['SystemRoot'] = $win
        $info.Environment['WINDIR'] = $win
        $info.Environment['ComSpec'] = Join-Path $system 'cmd.exe'
        $info.Environment['PATH'] = "$system;$win"
    } else {
        # Allows maintainers to test the same gate using a native Unix fixture.
        $info.Environment['PATH'] = '/usr/bin:/bin'
        $info.Environment['LANG'] = 'C'
    }
    foreach ($key in @('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'TEMP', 'TMP', 'TMPDIR',
                        'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME')) {
        $info.Environment[$key] = $Scratch
    }
    $info.Environment['PURRMINAL_CONFIG'] = Join-Path $Scratch 'empty.toml'
    $info.Environment['PURRMINAL_NO_RESTORE'] = '1'
    $p = [Diagnostics.Process]::new()
    try {
        $p.StartInfo = $info
        if (!$p.Start()) { throw 'Staged preview CLI did not start.' }
        $stdout = $p.StandardOutput.ReadToEndAsync()
        $stderr = $p.StandardError.ReadToEndAsync()
        if (!$p.WaitForExit(15000)) {
            $p.Kill($true)
            $null = $p.WaitForExit(3000)
            throw 'Staged preview CLI timed out.'
        }
        if (![Threading.Tasks.Task]::WaitAll([Threading.Tasks.Task[]]@($stdout, $stderr), 3000)) {
            throw 'Staged preview CLI did not close its output streams.'
        }
        return @{ Code = $p.ExitCode; Out = $stdout.Result; Err = $stderr.Result }
    }
    finally { $p.Dispose() }
}

if ($ExpectedSha256 -notmatch '^[0-9a-fA-F]{64}$') { throw 'Expected a full release EXE SHA-256.' }
$dir = Join-Path $TemporaryParent ('.preview-cli-' + [Guid]::NewGuid().ToString('N'))
# Only remove the directory created by this invocation, never a caller's path.
$null = New-Item -ItemType Directory -Path $dir
try {
    $bin = New-Item -ItemType Directory -Path (Join-Path $dir 'bin')
    $state = New-Item -ItemType Directory -Path (Join-Path $dir 'state')
    $image = Join-Path $bin.FullName 'purrminal.exe'
    Copy-Item -LiteralPath $Executable -Destination $image
    if ((Get-FileHash -LiteralPath $image -Algorithm SHA256).Hash -ine $ExpectedSha256) {
        throw 'Staged preview CLI bytes did not match the release EXE.'
    }
    $help = Invoke-PreviewCli $image @('--help') $state.FullName
    if ($help.Code -ne 0 -or $help.Out -cnotmatch '(?m)^usage: purrminal ' -or
        !$help.Out.Contains('--import-tabby-layout')) {
        throw 'Staged preview CLI did not return Purrminal help.'
    }
    $missing = Invoke-PreviewCli $image @('--profile', 'preview:absent') $state.FullName
    if ($missing.Code -ne 2 -or !$missing.Err.Contains('Unknown profile "preview:absent".')) {
        throw 'Staged preview CLI did not reject the isolated missing profile with exit 2.'
    }
}
finally { Remove-Item -LiteralPath $dir -Recurse -Force }
