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

# A machine-wide install replaces the previous per-user Start menu entry.
$view = $db.OpenView('SELECT `Directory_`, `Target` FROM `Shortcut`')
$view.Execute()
$shortcut = $view.Fetch()
if ($null -eq $shortcut -or $shortcut.StringData(1) -ne 'ProgramMenuFolder' -or
    $shortcut.StringData(2) -ne '[#DesktopExe]' -or $null -ne $view.Fetch()) {
    throw 'Expected a single Start menu shortcut to the desktop executable'
}
$view.Close()
$view = $db.OpenView('SELECT `FileName` FROM `RemoveFile` WHERE `DirProperty`=''UserPrograms'' AND `InstallMode`=1')
$view.Execute()
$cleanup = $view.Fetch()
if ($null -eq $cleanup -or ($cleanup.StringData(1) -split '\|')[-1] -ne 'Veilmesh.lnk') {
    throw 'Missing cleanup for the per-user Start menu shortcut'
}
$view.Close()

# File-in-use detection must run after the desktop has been told to terminate.
$view = $db.OpenView('SELECT `Action`, `Sequence` FROM `InstallExecuteSequence`')
$view.Execute()
$sequence = @{}
while ($null -ne ($row = $view.Fetch())) { $sequence[$row.StringData(1)] = $row.IntegerData(2) }
$view.Close()
if (!$sequence.ContainsKey('StopDesktopBeforeValidation') -or
    $sequence['StopDesktopBeforeValidation'] -ge $sequence['InstallValidate']) {
    throw 'The desktop must close before Windows Installer checks for files in use'
}

# The registered service is installed on demand. MSI still owns its protected payload and shutdown.
foreach ($query in @(
    'SELECT * FROM `ServiceControl` WHERE `Name`=''Veilmesh'' AND `Event`=162 AND `Wait`=1',
    'SELECT * FROM `Wix4CloseApplication` WHERE `Target`=''Veilmesh.Desktop.exe'' AND `Attributes`=32 AND `TerminateExitCode`=0',
    'SELECT * FROM `DuplicateFile` WHERE `File_`=''DesktopExe'' AND `DestFolder`=''SERVICEDIR''',
    'SELECT * FROM `DuplicateFile` WHERE `File_`=''CoreDll'' AND `DestFolder`=''SERVICEDIR'''
)) {
    $view = $db.OpenView($query)
    $view.Execute()
    if ($null -eq $view.Fetch()) { throw "Missing MSI service or desktop integration: $query" }
    $view.Close()
}
