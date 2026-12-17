# Validate package metadata without installing either package or opening a user session.
[CmdletBinding()]
param([string]$CopyDirectory)

$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..\src-tauri'
$config = Get-Content -LiteralPath (Join-Path $root 'tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$target = Join-Path $root 'target\release'
$bundle = Join-Path $target 'bundle'
$baseName = "$($config.productName)_$($config.version)_x64"
$installer = New-Object -ComObject WindowsInstaller.Installer

function Assert-PackageValue($Label, $Actual, $Expected) {
  if ([string]$Actual -cne [string]$Expected) {
    throw "$Label expected '$Expected', found '$Actual'."
  }
}

function Test-BundleCopy([System.IO.FileInfo]$File) {
  $hash = (Get-FileHash -LiteralPath $File.FullName -Algorithm SHA256).Hash
  if ($CopyDirectory) {
    $copy = Join-Path $CopyDirectory $File.Name
    Assert-PackageValue $File.Name (Get-FileHash -LiteralPath $copy -Algorithm SHA256).Hash $hash
  }
  Write-Output "$($File.Name)  $hash"
}

function Read-PackageTable($Database, [string]$Query, [switch]$BinarySize) {
  $view = $Database.OpenView($Query)
  $values = @{}
  try {
    $view.Execute()
    while ($row = $view.Fetch()) {
      $values[$row.StringData(1)] = if ($BinarySize) { $row.DataSize(2) } else { $row.StringData(2) }
    }
  } finally {
    $view.Close()
  }
  return $values
}

$setup = Get-Item -LiteralPath (Join-Path $bundle "nsis\$baseName-setup.exe")
Assert-PackageValue 'NSIS product' $setup.VersionInfo.ProductName $config.productName
Assert-PackageValue 'NSIS version' $setup.VersionInfo.ProductVersion $config.version
Assert-PackageValue 'Custom setup' $setup.VersionInfo.FileDescription "$($config.productName) Setup"
Assert-PackageValue 'Setup launcher' $setup.VersionInfo.OriginalFilename 'token-usage-setup.exe'
# Check the exact embedded inputs, including non-ASCII localized text.
$installerRoot = Join-Path $root '..\installer'
$payload = Join-Path $installerRoot "target\release\payload\token-usage-$($config.version).exe"
$inputs = @($payload)
foreach ($extension in 'html','css','js') {
  $inputs += Join-Path $installerRoot "src\wizard.$extension"
}
$checkAssets = @'
const fs = require(process.argv[1]);
const exe = fs.readFileSync(process.argv[2]);
for (const path of process.argv.slice(3)) {
  const bytes = fs.readFileSync(path);
  if (!bytes.length || !exe.includes(bytes)) throw Error(path);
}
'@
& node -e $checkAssets node:fs $setup.FullName @inputs
if ($LASTEXITCODE -ne 0) { throw "The setup contains outdated or missing installer assets." }
Test-BundleCopy $setup

$icon = [System.IO.File]::ReadAllBytes((Resolve-Path -LiteralPath (Join-Path $root $config.bundle.windows.nsis.installerIcon)).Path)
Assert-PackageValue 'Windows icon' ([BitConverter]::ToUInt16($icon, 2)) 1
$sizes = for ($i = 0; $i -lt [BitConverter]::ToUInt16($icon, 4); $i++) {
  $size = $icon[6 + 16 * $i]
  if ($size) { $size } else { 256 }
}
foreach ($size in 16, 24, 32, 48, 64, 128, 256) {
  if ($sizes -notcontains $size) { throw "Missing icon size $size" }
}

$wix = $config.bundle.windows.wix
foreach ($language in $wix.language) {
  $file = Get-Item -LiteralPath (Join-Path $bundle "msi\${baseName}_$language.msi")
  $db = $installer.OpenDatabase($file.FullName, 0)
  try {
    $props = Read-PackageTable $db 'SELECT `Property`, `Value` FROM `Property`'
    Assert-PackageValue "$language name" $props.ProductName $config.productName
    Assert-PackageValue "$language version" $props.ProductVersion $config.version
    Assert-PackageValue "$language publisher" $props.Manufacturer $config.bundle.publisher
    Assert-PackageValue "$language locale" $props.ProductLanguage ([System.Globalization.CultureInfo]::GetCultureInfo($language).LCID)
    Assert-PackageValue "$language install scope" $props.ALLUSERS '1'
    $assets = Read-PackageTable $db 'SELECT `Name`, `Data` FROM `Binary`' -BinarySize
    Assert-PackageValue "$language banner" $assets.WixUI_Bmp_Banner (Get-Item -LiteralPath (Join-Path $root $wix.bannerPath)).Length
    Assert-PackageValue "$language welcome image" $assets.WixUI_Bmp_Dialog (Get-Item -LiteralPath (Join-Path $root $wix.dialogImagePath)).Length
  } finally {
    [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($db)
  }
  Test-BundleCopy $file
}
