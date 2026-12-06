param([Parameter(Mandatory)][ValidateSet('x64','arm64')][string]$Architecture,
      [Parameter(Mandatory)][string]$PayloadDirectory, [Parameter(Mandatory)][string]$Msi)
$ErrorActionPreference = 'Stop'
$machine = if ($Architecture -eq 'x64') { 0x8664 } else { 0xaa64 }
foreach ($name in 'Veilmesh.Desktop.exe','veilmesh.dll') {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead((Resolve-Path "$PayloadDirectory/$name")))
    try {
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne $machine) {
            throw "$name is not a $Architecture PE"
        }
    } finally { $reader.Dispose() }
}
$installer = New-Object -ComObject WindowsInstaller.Installer
$db = $installer.OpenDatabase((Resolve-Path $Msi).Path, 0)
$template = $db.SummaryInformation(0).Property(7).Split(';')[0]
if ($template -ne $Architecture) { throw "Unexpected MSI platform: $template" }

# The registered service is installed on demand. MSI still owns its protected payload and shutdown.
foreach ($query in @(
    'SELECT * FROM `ServiceControl` WHERE `Name`=''Veilmesh'' AND `Event`=162 AND `Wait`=1',
    'SELECT * FROM `DuplicateFile` WHERE `File_`=''DesktopExe'' AND `DestFolder`=''SERVICEDIR''',
    'SELECT * FROM `DuplicateFile` WHERE `File_`=''CoreDll'' AND `DestFolder`=''SERVICEDIR'''
)) {
    $view = $db.OpenView($query)
    $view.Execute()
    if ($null -eq $view.Fetch()) { throw "Missing MSI service or desktop integration: $query" }
    $view.Close()
}
