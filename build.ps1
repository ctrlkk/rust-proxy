[CmdletBinding()]
param([switch]$Check, [switch]$Package)

$ErrorActionPreference = 'Stop'
function Invoke-Cargo {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "cargo $args failed ($LASTEXITCODE)" }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    $sourceCore = Join-Path $PSScriptRoot 'binaries\windows-x64\mihomo.exe'
    if (!(Test-Path -LiteralPath $sourceCore -PathType Leaf)) { & .\core.ps1 }
    $expected = (Get-Content '.\assets\mihomo.sha256' -Raw).Trim()
    if ((Get-FileHash -LiteralPath $sourceCore).Hash -ne $expected) {
        throw 'Mihomo SHA256 mismatch. Run .\core.ps1 to fetch the pinned release.'
    }
    if ($Check) {
        Invoke-Cargo fmt --check
        Invoke-Cargo clippy --release --locked --target-dir target --all-targets '--' -D warnings
        Invoke-Cargo test --release --locked --target-dir target '--' --include-ignored --skip live_profile
    }
    # Avoid decoding non-ASCII project paths through the console code page.
    $release = Join-Path $PSScriptRoot 'target\release'
    Invoke-Cargo build --release --locked --target-dir target
    $core = Join-Path $release 'mihomo.exe'
    if (!(Test-Path -LiteralPath $core) -or (Get-FileHash -LiteralPath $core).Hash -ne $expected) {
        Copy-Item -LiteralPath $sourceCore -Destination $core -Force
    }
    $client = Join-Path $release 'rust-proxy.exe'
    if (!(Test-Path -LiteralPath $client -PathType Leaf)) { throw "Missing $client" }
    Write-Host "Ready: $client"
    if ($Package) {
        $null = New-Item -ItemType Directory -Path '.\dist' -Force
        $zip = '.\dist\RustProxy-windows-x64.zip'
        Compress-Archive -LiteralPath @($client, $core, '.\README.md') -DestinationPath $zip -Force
        Get-FileHash -LiteralPath $zip
    }
} finally {
    Pop-Location
}
