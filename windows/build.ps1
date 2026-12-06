param([string]$NativeLibrary, [string]$OutputDirectory,
      [ValidateSet('x64','arm64')][string]$Architecture = 'x64')
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$cpu = if ($Architecture -eq 'arm64') { 'aarch64' } else { 'x86_64' }
$target = "$cpu-pc-windows-msvc"
if (!$OutputDirectory) {
    $folder = if ($Architecture -eq 'x64') { 'windows-desktop' } else { 'windows-desktop-arm64' }
    $OutputDirectory = Join-Path $repo "dist\$folder"
}
if (!$NativeLibrary) {
    Push-Location $repo
    try {
        cargo build --release --locked --target $target --lib
        if ($LASTEXITCODE) { throw 'Rust build failed' }
    } finally { Pop-Location }
    $NativeLibrary = Join-Path $repo "target\$target\release\veilmesh.dll"
}
$null = New-Item -ItemType Directory -Force -Path $OutputDirectory
if ($Architecture -eq 'arm64') {
    dotnet publish "$PSScriptRoot\Veilmesh.Arm64.csproj" -c Release -o $OutputDirectory
} else {
    $framework = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
    $refs = @('Microsoft.CSharp','System','System.Core','System.Drawing','System.Security','System.ServiceProcess','System.Web.Extensions','System.Windows.Forms','System.Xaml') | ForEach-Object { "/r:$framework\$_.dll" }
    $refs += @('WindowsBase','PresentationCore','PresentationFramework') | ForEach-Object { "/r:$framework\WPF\$_.dll" }
    $sources = (Get-ChildItem "$PSScriptRoot\*.cs").FullName
    & "$framework\csc.exe" /nologo /target:winexe /platform:x64 /optimize+ /codepage:65001 /warnaserror+ "/out:$OutputDirectory\Veilmesh.Desktop.exe" "/win32manifest:$PSScriptRoot\app.manifest" "/win32icon:$PSScriptRoot\veilmesh.ico" "/resource:$PSScriptRoot\MainWindow.xaml,MainWindow.xaml" @refs @sources
}
if ($LASTEXITCODE) { throw 'Desktop build failed' }
Copy-Item $NativeLibrary "$OutputDirectory\veilmesh.dll" -Force
Copy-Item "$repo\LICENSE","$repo\licenses\Wintun.txt","$PSScriptRoot\README.md" $OutputDirectory -Force
