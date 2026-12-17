# Run after Tauri bundling. The public setup is the custom UI, never its inner NSIS package.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$config = Get-Content -LiteralPath "$root\src-tauri\tauri.conf.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$version = $config.version
$name = $config.productName
$setup = "$root\src-tauri\target\release\bundle\nsis\" + $name + '_' + $version + '_x64-setup.exe'
$release = "$root\installer\target\release"
$payload = "$release\payload\token-usage-$version.exe"
$header = "$name Setup"
function Assert-Product([string]$File, [string]$Description) {
    $info = (Get-Item -LiteralPath $File).VersionInfo
    if ($info.ProductVersion -cne $version -or $info.ProductName -cne $name -or $info.FileDescription -cne $Description) {
        throw "Unexpected product, version, or setup type in $File"
    }
}
$manifest = "$root\installer\Cargo.toml"
if (-not (Select-String -LiteralPath $manifest -SimpleMatch ('version = "' + $version + '"') -Quiet)) {
    throw "Update installer/Cargo.toml to $version before building."
}
if ((Get-Item -LiteralPath $setup).VersionInfo.FileDescription -cne $header) {
    Assert-Product $setup $name
    New-Item -ItemType Directory -Path "$release\payload" -Force | Out-Null
    Copy-Item -LiteralPath $setup -Destination $payload -Force
}
Assert-Product $payload $name
$previous = $env:TOKEN_USAGE_NSIS_PAYLOAD
try {
    $env:TOKEN_USAGE_NSIS_PAYLOAD = $payload
    & cargo build --locked --manifest-path $manifest --target-dir "$root\installer\target" --release
    if ($LASTEXITCODE -ne 0) { throw "Custom setup build failed with exit code $LASTEXITCODE" }
} finally {
    $env:TOKEN_USAGE_NSIS_PAYLOAD = $previous
}
$launcher = "$release\token-usage-setup.exe"
Assert-Product $launcher $header
$hash = (Get-FileHash -LiteralPath $payload -Algorithm SHA256).Hash.ToLowerInvariant()
if (-not [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($launcher)).Contains($hash)) {
    throw "Setup is missing the verified NSIS payload digest."
}
Copy-Item -LiteralPath $launcher -Destination $setup -Force
Write-Output "Custom WebView2 setup ready at $setup"
