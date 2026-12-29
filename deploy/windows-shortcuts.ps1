# Run after copying both executables and arzion.ico to the private installation.
# The startup switch is separate so installing a shortcut does not imply autostart.
param([switch]$StartAtSignIn,[string]$InstallRoot)
$ErrorActionPreference = 'Stop'
$old = Join-Path $env:LOCALAPPDATA 'Relay'
$root = if($InstallRoot) { $InstallRoot } elseif(Test-Path -LiteralPath (Join-Path $old 'coordinator/devices.json')) {
    $old
} else {
    Join-Path $env:LOCALAPPDATA 'Arzion'
}
$root = (Resolve-Path -LiteralPath $root).Path
$bin = Join-Path $root 'bin'
$target = Join-Path $bin 'arzion-desktop.exe'
foreach ($name in @('arzion-desktop.exe','arzion.exe','arzion.ico')) {
    if (!(Test-Path -LiteralPath (Join-Path $bin $name) -PathType Leaf)) { throw "Missing $name in $bin" }
}
$links = New-Object -ComObject WScript.Shell
function Set-ArzionShortcut {
    param([string]$Destination,[string]$LaunchArguments,[string]$Description)
    $path = Join-Path ([Environment]::GetFolderPath($Destination)) 'Arzion.lnk'
    $item = $links.CreateShortcut($path)
    if ((Test-Path -LiteralPath $path) -and $item.TargetPath -ne $target) {
        throw "Another application owns $path"
    }
    $item.TargetPath = $target
    $item.WorkingDirectory = $bin
    $item.Arguments = $LaunchArguments
    $item.Description = $Description
    $item.IconLocation = (Join-Path $bin 'arzion.ico') + ',0'
    $item.Save()
    $check = $links.CreateShortcut($path)
    if ($check.TargetPath -ne $target -or $check.Arguments -ne $LaunchArguments) {
        throw "Shortcut verification failed for $Destination"
    }
    # Retire only our own equivalent shortcut, after the replacement is verified.
    $legacyPath = Join-Path ([Environment]::GetFolderPath($Destination)) 'Relay.lnk'
    if ((Test-Path -LiteralPath $legacyPath -PathType Leaf) -and ($root -eq $old)) {
        $legacy = $links.CreateShortcut($legacyPath)
        if ($legacy.TargetPath -eq (Join-Path $bin 'relay-desktop.exe') -and $legacy.Arguments -eq $LaunchArguments) {
            Remove-Item -LiteralPath $legacyPath
        }
    }
    Write-Output "Verified $Destination shortcut"
}
Set-ArzionShortcut -Destination 'Programs' -LaunchArguments '' -Description 'Open Arzion Deck'
if ($StartAtSignIn) {
    Set-ArzionShortcut -Destination 'Startup' -LaunchArguments '--startup' -Description 'Start Arzion Core and Arzion Forge at sign-in'
}
