#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[0-9a-fA-F]{40}$')]
    [string] $ExpectedCommit,

    [Parameter(Mandatory)]
    [string] $OutputDir,

    [string] $FxcPath
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if (!$IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'Run this on native x64 Windows with the MSVC build tools and Windows SDK installed.'
}

$root = Split-Path -Parent $PSScriptRoot
$out = [System.IO.Path]::GetFullPath($OutputDir)
$rootPrefix = [System.IO.Path]::GetFullPath($root).TrimEnd([char]92) + [char]92
if ($out.Equals($root, [StringComparison]::OrdinalIgnoreCase) -or
    $out.StartsWith($rootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Use a new output directory outside the source checkout.'
}
if (Test-Path -LiteralPath $out) {
    throw "Output already exists: $out"
}
if (!$FxcPath) {
    $FxcPath = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin\10.0.26100.0\x64\fxc.exe'
}
if (!(Test-Path -LiteralPath $FxcPath -PathType Leaf)) {
    throw 'Provide the full x64 Windows SDK fxc.exe path with -FxcPath.'
}
$fxc = Get-Item -LiteralPath $FxcPath
if ($fxc.Name -ine 'fxc.exe' -or $fxc.Directory.Name -ine 'x64') {
    throw 'Expected the x64 SDK copy of fxc.exe.'
}
$signature = Get-AuthenticodeSignature -LiteralPath $fxc.FullName
if ($signature.Status -ne 'Valid' -or
    $signature.SignerCertificate.Subject -notmatch '(^|,\s*)O=Microsoft Corporation(,|$)') {
    throw 'Windows could not verify an authentic Microsoft signature on fxc.exe.'
}

$target = 'x86_64-pc-windows-msvc'
$oldFxc = $env:GPUI_FXC_PATH
$oldTargetDir = $env:CARGO_TARGET_DIR
Push-Location -LiteralPath $root
try {
    $commit = (git rev-parse --verify HEAD | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $commit -ine $ExpectedCommit) {
        throw "Expected Git commit $ExpectedCommit, found $commit."
    }
    $dirty = (git status --porcelain=v1 --untracked-files=all | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $dirty) {
        throw 'Use a clean checkout with no uncommitted or untracked files.'
    }
    $rust = rustc -Vv | Out-String
    if ($LASTEXITCODE -ne 0 -or $rust -notmatch ('(?m)^host: ' + $target + '\s*$')) {
        throw "Rust host must be $target."
    }
    $cargo = cargo -V | Out-String
    if ($LASTEXITCODE -ne 0) { throw 'Could not identify Cargo.' }

    New-Item -ItemType Directory -Path $out | Out-Null
    $env:CARGO_TARGET_DIR = Join-Path $out 'target'
    $env:GPUI_FXC_PATH = $fxc.FullName

    $tested = Join-Path $out 'conpty.log'
    cargo test --locked --target $target -p purrminal windows_default_shell_runs_in_the_pty -- --nocapture *> $tested
    if ($LASTEXITCODE -ne 0 -or
        !(Select-String -LiteralPath $tested -Quiet -Pattern '^test session::tests::windows_default_shell_runs_in_the_pty \.\.\. ok$') -or
        !(Select-String -LiteralPath $tested -Quiet -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;')) {
        throw "ConPTY did not pass one native test. See $tested"
    }

    $built = Join-Path $out 'build.log'
    cargo build --locked --release --target $target -p purrminal *> $built
    if ($LASTEXITCODE -ne 0) { throw "Release build failed. See $built" }

    $exe = Join-Path $env:CARGO_TARGET_DIR "$target/release/purrminal.exe"
    $exeHash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
    $staging = Join-Path $out 'preview'
    New-Item -ItemType Directory -Path $staging | Out-Null
    Copy-Item -LiteralPath $exe -Destination $staging
    Copy-Item -LiteralPath 'docs/windows-preview.md' -Destination $staging
    Copy-Item -LiteralPath 'crates/purrminal-themes/README.md' -Destination (Join-Path $staging 'THIRD-PARTY-NOTICES.md')
    $fxcHash = (Get-FileHash -LiteralPath $fxc.FullName -Algorithm SHA256).Hash
    @(
        "Commit: $commit"
        "Target: $target"
        "SDK directory: $($fxc.Directory.Parent.Name)"
        "FXC SHA-256: $fxcHash"
        "EXE SHA-256: $exeHash"
        'ConPTY: 1 native smoke test passed'
        'Interactive desktop and IME: not tested by this script'
        $cargo.Trim()
        $rust.Trim()
    ) | Set-Content -LiteralPath (Join-Path $staging 'build-info.txt') -Encoding utf8

    $zip = Join-Path $out "purrminal-preview-$($commit.Substring(0, 12))-windows-x64.zip"
    $pendingZip = Join-Path $out 'pending.zip'
    Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $pendingZip
    $archive = [System.IO.Compression.ZipFile]::OpenRead($pendingZip)
    try {
        $entry = $archive.GetEntry('purrminal.exe')
        if ($null -eq $entry -or $archive.Entries.Count -ne 4) { throw 'Preview ZIP contents are incomplete.' }
        $stream = $entry.Open()
        try {
            if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $exeHash) {
                throw 'Preview ZIP executable did not match the build.'
            }
        }
        finally { $stream.Dispose() }
    }
    finally { $archive.Dispose() }

    $zipHash = (Get-FileHash -LiteralPath $pendingZip -Algorithm SHA256).Hash
    Move-Item -LiteralPath $pendingZip -Destination $zip
    "$zipHash  $(Split-Path -Leaf $zip)" | Set-Content -LiteralPath "$zip.sha256" -Encoding ascii
    Write-Output $zip
}
finally {
    $env:GPUI_FXC_PATH = $oldFxc
    $env:CARGO_TARGET_DIR = $oldTargetDir
    Pop-Location
}
