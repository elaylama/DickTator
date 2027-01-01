# Run from any directory with PowerShell, Rust and the Windows build tools.
[CmdletBinding()]
param(
    [ValidateSet('x86_64-pc-windows-msvc', 'x86_64-pc-windows-gnullvm')]
    [string] $Target = 'x86_64-pc-windows-msvc',
    [switch] $PrepareOnly
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Split-Path -Parent $PSScriptRoot
$cache = Join-Path $root 'Vendor/Models'
$models = Join-Path $root '.build/Models'
$out = Join-Path $root '.build/windows'
$null = New-Item -Type Directory -Force -Path $cache, $models, $out

function Test-Digest([string] $Path, [string] $Expected) {
    (Test-Path -LiteralPath $Path -PathType Leaf) -and
        (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -eq $Expected
}

function Get-Model([string] $Name, [string] $Compressed, [string] $Digest) {
    $archive = Join-Path $cache "$Name.gz"
    $model = Join-Path $models $Name
    if (Test-Digest $model $Digest) { return }
    if (-not (Test-Digest $archive $Compressed)) {
        $url = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/$revision/models/$Name.gz"
        $curl = (Get-Command curl -CommandType Application | Select-Object -First 1).Source
        & $curl --fail --silent --show-error --location --retry 3 --proto '=https' $url -o "$archive.part"
        if ($LASTEXITCODE -ne 0 -or -not (Test-Digest "$archive.part" $Compressed)) {
            throw "Download or SHA-256 check failed for $Name.gz"
        }
        Move-Item -LiteralPath "$archive.part" -Destination $archive -Force
    }
    $source = [IO.File]::OpenRead($archive)
    try {
        $stream = [IO.Compression.GZipStream]::new($source, [IO.Compression.CompressionMode]::Decompress)
        try {
            $dest = [IO.File]::Create("$model.part")
            try { $stream.CopyTo($dest) } finally { $dest.Dispose() }
        } finally { $stream.Dispose() }
    } finally { $source.Dispose() }
    if (-not (Test-Digest "$model.part" $Digest)) { throw "Wrong SHA-256 for $Name" }
    Move-Item -LiteralPath "$model.part" -Destination $model -Force
}

$revision, $rows = Get-Content (Join-Path $root 'Resources/Models.lock')
foreach ($row in $rows) {
    $name, $compressed, $digest = $row -split ' '
    Get-Model $name $compressed $digest
}
$translations = Get-Content (Join-Path $root 'Resources/Translations.lock')
foreach ($row in $translations) {
    $asset, $compressed, $plain, $length, $location = $row -split ' '
    $archive = Join-Path $cache "$asset.zst"
    if (-not (Test-Digest $archive $compressed)) {
        $url = "https://firefox-settings-attachments.cdn.mozilla.net/$location"
        $curl = (Get-Command curl -CommandType Application | Select-Object -First 1).Source
        & $curl --fail --silent --show-error --location --retry 3 --proto '=https' $url -o "$archive.part"
        if ($LASTEXITCODE -ne 0 -or -not (Test-Digest "$archive.part" $compressed)) {
            throw "Download or SHA-256 check failed for $asset.zst"
        }
        Move-Item -LiteralPath "$archive.part" -Destination $archive -Force
    }
}
if ($PrepareOnly) { return }

Push-Location $PSScriptRoot
$previousTrim = $env:CARGO_PROFILE_RELEASE_TRIM_PATHS
try {
    $env:CARGO_PROFILE_RELEASE_TRIM_PATHS = 'object'
    $options = @('--release', '--locked', '--target', $Target, '--target-dir', 'target')
    & cargo test @options --manifest-path ../Shared/Cargo.toml -- --include-ignored
    if ($LASTEXITCODE -ne 0) { throw 'Shared speech tests failed' }
    & cargo test @options
    if ($LASTEXITCODE -ne 0) { throw 'Windows tests failed' }
    $testPacks = New-Item -ItemType Directory -Force -Path "target/$Target/release/Translations"
    foreach ($row in $translations) {
        $asset = ($row -split ' ')[0]
        Copy-Item (Join-Path $cache "$asset.zst") $testPacks.FullName
    }
    & cargo run @options -- --self-test
    if ($LASTEXITCODE -ne 0) { throw 'Windows self-test failed' }

    $name = 'DickTator-windows-x64.zip'
    $zip = Join-Path $out $name
    $stage = Join-Path $out ([Guid]::NewGuid().ToString('N'))
    $null = New-Item -Type Directory -Path $stage
    try {
        Copy-Item "target/$Target/release/DickTator.exe" $stage
        Copy-Item 'README.txt' $stage
        Copy-Item '../LICENSE' (Join-Path $stage 'LICENSE.txt')
        $licenses = New-Item -Type Directory -Path (Join-Path $stage 'Licenses')
        Copy-Item '../Resources/Licenses/*.txt', 'Windows-rs-MIT.txt', '../Resources/Translations.lock' $licenses.FullName
        $packs = New-Item -Type Directory -Path (Join-Path $stage 'Translations')
        foreach ($row in $translations) {
            $asset = ($row -split ' ')[0]
            Copy-Item (Join-Path $cache "$asset.zst") $packs.FullName
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::CreateFromDirectory($stage, "$stage.zip")
        Move-Item -LiteralPath "$stage.zip" -Destination $zip -Force
    } finally {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$zip.sha256", "$hash  $name`n", [Text.Encoding]::ASCII)
    Write-Host "$zip  $hash"
} finally {
    $env:CARGO_PROFILE_RELEASE_TRIM_PATHS = $previousTrim
    Pop-Location
}
