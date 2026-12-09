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
    # Replay successful output separately so the marker cannot interleave with libtest's status line.
    $nativeTest = 'session::tests::windows_default_shell_runs_in_the_pty'
    cargo test --locked --target $target -p purrminal --bin purrminal $nativeTest -- --exact --show-output --color never *> $tested
    if ($LASTEXITCODE -ne 0 -or
        !(Select-String -LiteralPath $tested -CaseSensitive -Quiet -Pattern '^test session::tests::windows_default_shell_runs_in_the_pty \.\.\. ok$') -or
        !(Select-String -LiteralPath $tested -CaseSensitive -Quiet -Pattern '^PURRMINAL_CONPTY_INPUT_VERIFIED$') -or
        !(Select-String -LiteralPath $tested -CaseSensitive -Quiet -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;')) {
        throw "Missing a successful, exact ConPTY input/output test or its round-trip receipt. See $tested"
    }

    Write-Host 'Native ConPTY child-acknowledged input/output passed.'

    $built = Join-Path $out 'build.log'
    cargo build --locked --release --target $target -p purrminal *> $built
    if ($LASTEXITCODE -ne 0) { throw "Release build failed. See $built" }

    Write-Host 'Locked MSVC release build passed; checking ConPTY geometry independently.'
    # The native child queries its own console after both resizes. Purrminal's
    # local grid alone, skipped tests or a successful but unrelated test do not pass.
    $resizeLog = Join-Path $out 'conpty-resize.log'
    $resizeTest = 'session::tests::windows_conpty_geometry_reaches_the_child_after_grow_and_shrink'
    cargo test --locked --target $target -p purrminal --bin purrminal $resizeTest -- --exact --show-output --color never *> $resizeLog
    if ($LASTEXITCODE -ne 0 -or
        !(Select-String -LiteralPath $resizeLog -CaseSensitive -Quiet -Pattern '^test session::tests::windows_conpty_geometry_reaches_the_child_after_grow_and_shrink \.\.\. ok$') -or
        !(Select-String -LiteralPath $resizeLog -CaseSensitive -Quiet -Pattern '^PURRMINAL_CONPTY_RESIZE_VERIFIED$') -or
        !(Select-String -LiteralPath $resizeLog -CaseSensitive -Quiet -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;')) {
        throw "Missing exact native child-observed ConPTY resize test/receipt; no ZIP produced. See $resizeLog"
    }
    Write-Host 'Native ConPTY grow/shrink and post-resize child input passed.'

    $exe = Join-Path $env:CARGO_TARGET_DIR "$target/release/purrminal.exe"
    $exeHash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
    # Test the distribution bytes outside the Cargo target directory without
    # dev-only PATH entries. The ZIP check below rehashes this same executable.
    & (Join-Path $PSScriptRoot 'windows-preview-cli-smoke.ps1') -Executable $exe -ExpectedSha256 $exeHash -TemporaryParent $out
    Write-Host 'Staged release CLI startup and isolated missing-profile check passed.'
    $buildInfo = Join-Path $out 'build-info.txt'
    # Use the project's canonical URL, never a local remote URL (which could contain credentials).
    $repository = 'https://github.com/conefedu/purrminal'
    $fxcHash = (Get-FileHash -LiteralPath $fxc.FullName -Algorithm SHA256).Hash
    @(
        "Repository: $repository"
        "Commit: $commit"
        "Source revision: $repository/tree/$commit"
        'Project license: MIT OR Apache-2.0 (LICENSE-MIT, LICENSE-APACHE)'
        'Known upstream notices: THIRD_PARTY_NOTICES.md and THIRD_PARTY_LICENSES (not a full dependency inventory)'
        "Target: $target"
        "SDK directory: $($fxc.Directory.Parent.Name)"
        "FXC SHA-256: $fxcHash"
        "EXE SHA-256: $exeHash"
        'ConPTY: native startup/output and child-acknowledged input test passed'
        'ConPTY geometry: native child reported 80x16, 103x27, 43x9 with post-resize input'
        'Staged CLI: release EXE returned help and rejected an unknown profile with exit 2'
        'Interactive desktop and IME: not tested by this script'
        $cargo.Trim()
        $rust.Trim()
    ) | Set-Content -LiteralPath $buildInfo -Encoding utf8

    $zip = Join-Path $out "purrminal-preview-$($commit.Substring(0, 12))-windows-x64.zip"
    $pendingZip = Join-Path $out 'pending.zip'
    # Exact members only; preserve the original paths for the known notices.
    $files = [ordered]@{
        'purrminal.exe' = $exe
        'build-info.txt' = $buildInfo
        'windows-preview.md' = (Join-Path $root 'docs/windows-preview.md')
    }
    foreach ($name in @(
        'LICENSE-MIT', 'LICENSE-APACHE', 'THIRD_PARTY_NOTICES.md', 'THIRD_PARTY_LICENSES',
        'crates/purrminal-themes/README.md', 'patches/LICENSE-GPUI-APACHE-2.0.txt',
        'patches/xattr-0.2.3/LICENSE-MIT', 'patches/xattr-0.2.3/LICENSE-APACHE'
    )) {
        $files.Add($name, (Join-Path $root $name))
    }
    $archive = [System.IO.Compression.ZipFile]::Open($pendingZip, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($name in $files.Keys) {
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $files[$name], $name) | Out-Null
        }
    }
    finally { $archive.Dispose() }

    $archive = [System.IO.Compression.ZipFile]::OpenRead($pendingZip)
    try {
        if ($archive.Entries.Count -ne $files.Count) { throw 'Unexpected preview ZIP entry count.' }
        foreach ($name in $files.Keys) {
            $entry = $archive.GetEntry($name)
            if ($null -eq $entry) { throw "Missing preview ZIP entry: $name" }
            $expected = if ($name -ceq 'purrminal.exe') { $exeHash } else {
                (Get-FileHash -LiteralPath $files[$name] -Algorithm SHA256).Hash
            }
            $stream = $entry.Open()
            try {
                if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $expected) {
                    throw "Preview ZIP data did not match its source: $name"
                }
            }
            finally { $stream.Dispose() }
        }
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
