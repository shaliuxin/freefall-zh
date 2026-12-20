<#
.SYNOPSIS
  Install the built Freefall MSI, check what a user sees, then remove it.

.DESCRIPTION
  For a throwaway Windows machine (the msi CI job), run as administrator. It
  installs the MSI silently and checks:
  - Apps and features lists Freefall (an uninstall entry named Freefall, with
    its version and the uninstall command);
  - the Start menu entries "Freefall" (points at freefall.cmd) and the
    Chinese-named pet entry (points at bin\freefall-pet.exe; read through the
    Win32 shell API, see below) are there and resolve to the installed files;
  - the installed files are there, and the installed brain imports, with the
    parts of pywin32 that mcp uses;
  - bin\ is on the machine PATH, and freefall-brain.cmd, freefall-windows.exe
    and freefall-pet.exe found by name there are the installed ones;
  - removing it takes away the entry, the Start menu entry, the folder and the
    PATH entry.
  Both msiexec logs are written next to the MSI.

.EXAMPLE
  pwsh clients/windows/packaging/check-msi.ps1 -Msi clients/windows/packaging/out/Freefall-0.3.0-x64.msi
#>
param(
  [Parameter(Mandatory = $true)] [string] $Msi,
  # Default: the version in the file name build-msi.ps1 gives it.
  [string] $Version = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Msi = (Resolve-Path -LiteralPath $Msi).Path
if (-not $Version) {
  if ((Split-Path -Leaf $Msi) -notmatch '^Freefall-(\d+\.\d+\.\d+)-x64\.msi$') { throw "pass -Version: no version in the file name $Msi" }
  $Version = $Matches[1]
}
$Logs = Split-Path -Parent $Msi
$InstallDir = Join-Path $env:ProgramFiles "Freefall"
$Shortcut = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\Freefall.lnk"
$UninstallKeys = @(
  "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*",
  "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"
)

function Get-AppsEntry {
  @(Get-ItemProperty -Path $UninstallKeys -ErrorAction SilentlyContinue |
    Where-Object { $_.PSObject.Properties["DisplayName"] -and $_.DisplayName -ceq "Freefall" })
}

function Invoke-Msiexec([string[]] $Arguments) {
  $p = Start-Process -FilePath "msiexec.exe" -ArgumentList $Arguments -Wait -PassThru
  # 3010: done, a restart is needed to finish; 1641: done, a restart was started.
  if ($p.ExitCode -notin @(0, 3010, 1641)) { throw "msiexec $($Arguments -join ' ') exited with $($p.ExitCode)" }
}

if (Get-AppsEntry) { throw "Freefall is already installed on this machine; this check needs a clean one" }

Write-Host "install"
Invoke-Msiexec @("/i", "`"$Msi`"", "/qn", "/norestart", "/l*v", "`"$(Join-Path $Logs 'install.log')`"")

$Entry = @(Get-AppsEntry)
if ($Entry.Count -ne 1) { throw "Apps and features: expected one Freefall entry, found $($Entry.Count)" }
$Entry = $Entry[0]
if ($Entry.DisplayVersion -ne $Version) { throw "Apps and features: version $($Entry.DisplayVersion), expected $Version" }
if ($Entry.Publisher -ne "Freefall") { throw "Apps and features: publisher '$($Entry.Publisher)'" }
if (-not ($Entry.UninstallString -match "MsiExec\.exe")) { throw "Apps and features: no uninstall command ($($Entry.UninstallString))" }
Write-Host "Apps and features: $($Entry.DisplayName) $($Entry.DisplayVersion)"

foreach ($f in @("freefall.cmd", "freefall-brain.cmd", "bin\freefall-brain.cmd", "bin\freefall-windows.exe", "bin\freefall-pet.exe", "brain\python\python.exe", "LICENSE.txt")) {
  if (-not (Test-Path -LiteralPath (Join-Path $InstallDir $f))) { throw "missing after install: $f" }
}

# What a user types in a new CMD window finds both commands on PATH (public
# #1105: freefall-brain.cmd was only in the install folder, not on PATH). A new
# terminal reads PATH from the registry; this process still has the old one.
# The installer adds bin\ to the machine PATH (System="yes"), and the
# uninstall takes it away again (public #1131).
function Get-MachinePathEntries {
  @(([Environment]::GetEnvironmentVariable("Path", "Machine") + "") -split ";" |
    Where-Object { $_ } | ForEach-Object { $_.TrimEnd("\") })
}
$BinDir = Join-Path $InstallDir "bin"
if ((Get-MachinePathEntries) -notcontains $BinDir) { throw "machine PATH is missing $BinDir" }
# cmd.exe and where.exe look in the current folder before PATH: run from one
# with no launcher in it, so only the installed copy can answer (public #1131).
Push-Location -LiteralPath $env:TEMP
$OldPath = $env:Path
$env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [Environment]::GetEnvironmentVariable("Path", "User")
try {
  foreach ($Name in @("freefall-brain.cmd", "freefall-windows.exe", "freefall-pet.exe")) {
    $Found = @(& where.exe $Name 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $Found) { throw "$Name is not on PATH after install" }
    $Want = Join-Path $BinDir $Name
    if ($Found[0].Trim() -ne $Want) { throw "$Name resolves to '$($Found[0])', expected '$Want'" }
    Write-Host "on PATH: $Name -> $($Found[0])"
  }
  # By name, through the bin\ launcher, to the brain: it answers --help.
  $Help = & cmd.exe /d /c "freefall-brain.cmd --help" | Out-String
  if ($LASTEXITCODE -ne 0 -or $Help -notmatch "usage") { throw "freefall-brain.cmd --help by name failed: $Help" }
  Write-Host "freefall-brain.cmd by name: starts the brain"
} finally {
  $env:Path = $OldPath
  Pop-Location
}
# The launchers keep CRLF line ends (cmd can miss a goto label in LF-only files).
$Launcher = [IO.File]::ReadAllText((Join-Path $InstallDir "freefall.cmd"))
if ($Launcher -match "[^\r]`n") { throw "freefall.cmd was installed with LF-only line ends" }

if (-not (Test-Path -LiteralPath $Shortcut)) { throw "no Start menu entry at $Shortcut" }
$Link = (New-Object -ComObject WScript.Shell).CreateShortcut($Shortcut)
$Want = Join-Path $InstallDir "freefall.cmd"
if ($Link.TargetPath -ne $Want) { throw "the Start menu entry points at '$($Link.TargetPath)', expected '$Want'" }
Write-Host "Start menu: Freefall -> $($Link.TargetPath)"

# The desktop pet has its own Start menu entry next to the first one. Its file
# name is Chinese, so find it by what it points at, not by file name (this
# script stays ASCII-only on purpose).
#
# The pet entry is read through the Win32 shell API, not WScript.Shell: on the
# CI image, CreateShortcut().TargetPath came back empty for the Chinese-named
# .lnk while resolving all 18 ASCII-named .lnk files in the same folder (runs
# 50680898546..50694026307). The exported bytes of that file are a valid
# MS-SHLLINK and the shell API below resolves it to its real target, so the
# shortcut the user gets is fine; the empty read is a WScript.Shell quirk with
# non-ASCII file names, not a bad entry.
$PetWant = Join-Path $InstallDir "bin\freefall-pet.exe"
$MenuDir = Split-Path -LiteralPath $Shortcut
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class LnkApi {
  [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
  private static extern int SHGetPathFromIDListW(IntPtr pidl, StringBuilder path);
  // Resolve a .lnk file the way the shell does: header -> LinkFlags ->
  // LinkTargetIDList -> SHGetPathFromIDListW. Returns null when the file is
  // not a shell link or its target id list does not resolve.
  public static string TargetOf(string lnkPath) {
    byte[] b = System.IO.File.ReadAllBytes(lnkPath);
    int hdr = BitConverter.ToInt32(b, 0);         // HeaderSize (0x4C)
    uint flags = BitConverter.ToUInt32(b, 0x14);  // LinkFlags
    if (hdr < 0x4C || (flags & 0x01) == 0) return null;
    int size = BitConverter.ToUInt16(b, hdr);     // IDList size in bytes
    if (size <= 2 || hdr + 2 + size > b.Length) return null;
    IntPtr pidl = Marshal.AllocHGlobal(size);
    try {
      Marshal.Copy(b, hdr + 2, pidl, size);
      StringBuilder sb = new StringBuilder(260);
      return SHGetPathFromIDListW(pidl, sb) != 0 ? sb.ToString() : null;
    } finally { Marshal.FreeHGlobal(pidl); }
  }
}
'@
function Get-LnkTarget([string] $Path) { [LnkApi]::TargetOf($Path) }
function Try-WshTarget([string] $Path) {
  try { (New-Object -ComObject WScript.Shell).CreateShortcut($Path).TargetPath }
  catch { "EX: $($_.Exception.Message)" }
}

# --- EXPERIMENT (temporary, one CI round): the WScript.Shell empty read above
# is correlated with the Chinese file name; confirm it by swapping names. Copy
# the pet entry's bytes to an ASCII name, and Freefall.lnk's bytes to the name
# 桌宠.lnk (built from code points, so this script stays ASCII), then read each
# both ways. Remove once the run answers it. ---
Write-Host "DIAG MenuDir=$MenuDir"
$PetLnk = @(Get-ChildItem -LiteralPath $MenuDir -Filter *.lnk |
  Where-Object { $_.Name -match '[^\x00-\x7F]' })
Write-Host "DIAG cjkNamedLnkCount=$($PetLnk.Count) petTargetByApi=[$(if ($PetLnk.Count -ge 1) { Get-LnkTarget $PetLnk[0].FullName })]"
if ($PetLnk.Count -ge 1) {
  $asciiCopy = Join-Path $env:TEMP "ff-pet-ascii-copy.lnk"
  Copy-Item -LiteralPath $PetLnk[0].FullName -Destination $asciiCopy -Force
  Write-Host "DIAG petContent+asciiName via WSH=[$(Try-WshTarget $asciiCopy)]"
  Remove-Item -LiteralPath $asciiCopy -Force
}
$cjkCopy = Join-Path $env:TEMP (([string][char]0x684C) + ([string][char]0x5BA0) + ".lnk")  # 桌宠.lnk
Copy-Item -LiteralPath $Shortcut -Destination $cjkCopy -Force
Write-Host "DIAG freefallContent+cjkName via WSH=[$(Try-WshTarget $cjkCopy)]"
Remove-Item -LiteralPath $cjkCopy -Force
# --- END EXPERIMENT ---

$PetLinks = @(Get-ChildItem -LiteralPath $MenuDir -Filter *.lnk |
  Where-Object { (Get-LnkTarget $_.FullName) -eq $PetWant })
if ($PetLinks.Count -ne 1) { throw "expected one Start menu entry for the pet, found $($PetLinks.Count)" }
Write-Host "Start menu: pet -> $($PetLinks[0].Name) -> $(Get-LnkTarget $PetLinks[0].FullName)"

$Python = Join-Path $InstallDir "brain\python\python.exe"
& $Python -I -B -c "import freefall.cli, pywintypes, win32api, win32con, win32job, mcp.os.win32.utilities; print('installed brain imports')"
if ($LASTEXITCODE -ne 0) { throw "the installed brain does not import" }

Write-Host "uninstall"
Invoke-Msiexec @("/x", "`"$Msi`"", "/qn", "/norestart", "/l*v", "`"$(Join-Path $Logs 'uninstall.log')`"")
if (Get-AppsEntry) { throw "Apps and features still lists Freefall after uninstall" }
if (Test-Path -LiteralPath $Shortcut) { throw "the Start menu entry is still there after uninstall" }
$PetLeft = @(Get-ChildItem -LiteralPath $MenuDir -Filter *.lnk -ErrorAction SilentlyContinue |
  Where-Object { (Get-LnkTarget $_.FullName) -eq $PetWant })
if ($PetLeft.Count) { throw "the pet Start menu entry is still there after uninstall" }
if (Test-Path -LiteralPath $InstallDir) { throw "$InstallDir is still there after uninstall" }
if ((Get-MachinePathEntries) -contains $BinDir) { throw "machine PATH still has $BinDir after uninstall" }
Write-Host "install check: PASS"
