$ErrorActionPreference = 'Stop'
$zip = Join-Path $env:TEMP ("mihomo-"+[guid]::NewGuid()+".zip")
try {
    Invoke-WebRequest 'https://github.com/MetaCubeX/mihomo/releases/download/v1.19.35/mihomo-windows-amd64-compatible-v1.19.35.zip' -OutFile $zip
    if ((Get-FileHash $zip).Hash -ne 'ef7dd4dfd66a3c0f89325b6a69a946ca0962f5419c2e35df70d64647cde5dc6a') { throw 'SHA256 mismatch' }
    Expand-Archive $zip "$zip.dir"
    $exe = @(Get-ChildItem "$zip.dir\*.exe" -File)
    $expected = (Get-Content "$PSScriptRoot\assets\mihomo.sha256" -Raw).Trim()
    if ($exe.Count -ne 1 -or (Get-FileHash -LiteralPath $exe[0].FullName).Hash -ne $expected) {
        throw 'Unexpected Mihomo binary'
    }
    $destination = Join-Path $PSScriptRoot 'binaries\windows-x64'
    $null = New-Item -ItemType Directory -Path $destination -Force
    Move-Item -LiteralPath $exe[0].FullName -Destination (Join-Path $destination 'mihomo.exe') -Force
} finally {
    Remove-Item $zip,"$zip.dir" -Force -Recurse -ErrorAction SilentlyContinue
}
