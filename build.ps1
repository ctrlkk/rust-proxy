[CmdletBinding()]
param([switch]$Check, [switch]$Package, [switch]$Installer, [string]$Iscc)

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
    if ($Package -or $Installer) {
        $null = New-Item -ItemType Directory -Path '.\dist' -Force
        $version = (Get-Item -LiteralPath $client).VersionInfo.ProductVersion
        if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "Invalid EXE version: $version" }
        $artifacts = @()
    }
    if ($Package) {
        $zip = ".\dist\RustProxy-$version-windows-x64.zip"
        Compress-Archive -LiteralPath @($client, $core, '.\README.md', '.\LICENSE', '.\docs') -DestinationPath $zip -Force
        $artifacts += $zip
    }
    if ($Installer) {
        if (!$Iscc) {
            $Iscc = @(
                (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
                "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
                "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
                "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
            ) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Select-Object -First 1
        }
        if (!$Iscc) { throw 'Install Inno Setup 6.7 or specify -Iscc <path to ISCC.exe>.' }
        & $Iscc /Qp "/DAppVersion=$version" '.\installer\setup.iss'
        if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
        $artifacts += ".\dist\RustProxy-$version-setup-x64.exe"
    }
    if ($artifacts) {
        $hashes = Get-FileHash -LiteralPath $artifacts -Algorithm SHA256
        $hashes | ForEach-Object { "$($_.Hash)  $(Split-Path $_.Path -Leaf)" } |
            Set-Content '.\dist\SHA256SUMS.txt' -Encoding ascii
        $hashes
    }
} finally {
    Pop-Location
}
