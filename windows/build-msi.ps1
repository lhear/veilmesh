param([string]$PayloadDirectory, [string]$OutputFile,
      [ValidateSet('x64','arm64')][string]$Architecture = 'x64',
      [string]$Wix = 'wix', [string]$UIExtension = 'WixToolset.UI.wixext',
      [string]$UtilExtension = 'WixToolset.Util.wixext')
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
if (!$PayloadDirectory) {
    $folder = if ($Architecture -eq 'x64') { 'windows-desktop' } else { 'windows-desktop-arm64' }
    $PayloadDirectory = Join-Path $repo "dist\$folder"
}
if (!$OutputFile) { $OutputFile = Join-Path $repo "dist\veilmesh-windows-desktop-$Architecture.msi" }
$payload = (Resolve-Path $PayloadDirectory).Path
$version = [Version]([Diagnostics.FileVersionInfo]::GetVersionInfo("$payload\Veilmesh.Desktop.exe").FileVersion)
$tempDir = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
$null = New-Item -ItemType Directory -Path $tempDir
try {
    $license = [IO.File]::ReadAllText("$payload\LICENSE").Replace('\','\\').Replace('{','\{').Replace('}','\}')
    $license = $license -replace '\r?\n', '\par '
    [IO.File]::WriteAllText("$tempDir\license.rtf", '{\rtf1\ansi ' + $license + '}', [Text.Encoding]::ASCII)
    & $Wix build "$PSScriptRoot\Installer.wxs" -arch $Architecture -culture zh-CN -ext $UIExtension -ext $UtilExtension `
        -d "Payload=$payload" -d "Version=$($version.ToString(3))" -d "Icon=$PSScriptRoot\veilmesh.ico" `
        -d "InstallerBackground=$PSScriptRoot\installer-background.png" -d "LicenseRtf=$tempDir\license.rtf" `
        -intermediateFolder $tempDir -pdbtype none -o $OutputFile
    if ($LASTEXITCODE) { throw 'MSI build failed' }
} finally { Remove-Item -LiteralPath $tempDir -Recurse -Force }
