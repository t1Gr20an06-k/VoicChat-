# Run after build-release.ps1. Installs into target/, checks the actual GUI EXEs,
# then uninstalls that test copy. Use a separate installer identity if VoicChat is installed.
param([string]$InnoCompiler = "$PSScriptRoot\..\target\tools\inno\ISCC.exe")
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$registryKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{F1D39875-2203-4D21-9D10-1D6AD90733EA}_is1'
$destination = Join-Path $root 'target\install-smoke'
if (Test-Path -LiteralPath $destination) { throw 'Test destination already exists; choose a clean workspace.' }
$installer = Join-Path $root 'target\dist\VoicChat-Setup-0.3.4-windows-x64.exe'
if (Test-Path -LiteralPath $registryKey) {
    $registryKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{0CD1F255-B266-48E4-B76B-2F3746601C2A}_is1'
    if (Test-Path -LiteralPath $registryKey) { throw 'A previous test installation is still registered.' }
    & $InnoCompiler /Q /DSmokeTest (Join-Path $root 'packaging\voicechat.iss')
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the isolated test installer' }
    $installer = Join-Path $root 'target\dist\VoicChat-Smoke-0.3.4-windows-x64.exe'
}
$install = Start-Process -FilePath $installer -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/NOICONS',"/DIR=$destination" -WindowStyle Hidden -PassThru -Wait
if ($install.ExitCode -ne 0) { throw "Install failed: $($install.ExitCode)" }
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class VoiceSmoke {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc callback, IntPtr value);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc callback, IntPtr value);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint process);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder name, int size);
    [DllImport("user32.dll", EntryPoint="GetWindowLongPtrW")] static extern IntPtr GetWindowLongPtr(IntPtr hwnd, int index);
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    [DllImport("user32.dll")] static extern IntPtr GetWindowDpiAwarenessContext(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool AreDpiAwarenessContextsEqual(IntPtr a, IntPtr b);
    [DllImport("user32.dll", EntryPoint="SendMessageW")] public static extern IntPtr SendMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    public static IntPtr Find(uint process) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, value) => {
            uint id; GetWindowThreadProcessId(hwnd, out id);
            var name = new StringBuilder(256); GetClassName(hwnd,name,256);
            if (id == process && (name.ToString() == "VoicChatWindow" || name.ToString() == "VoicChatServerWindow")) { found = hwnd; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static int Children(IntPtr hwnd) {
        int count = 0;
        EnumChildWindows(hwnd, (child, value) => { count++; return true; }, IntPtr.Zero);
        return count;
    }
    public static bool Ready(IntPtr hwnd) { return hwnd != IntPtr.Zero && GetWindowLongPtr(hwnd,-21) != IntPtr.Zero && Children(hwnd) >= 10; }
    public static bool IsPerMonitorV2(IntPtr hwnd) { return AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(hwnd), new IntPtr(-4)); }
}
'@
try {
    foreach ($name in @('voicechat-client', 'voicechat-server')) {
        $installedExe = Join-Path $destination "$name.exe"
        $compiledExe = Join-Path $root "target\release\$name.exe"
        if ((Get-FileHash -LiteralPath $installedExe).Hash -ne (Get-FileHash -LiteralPath $compiledExe).Hash) {
            throw "Installed $name does not match the compiled EXE"
        }
        $previousLocalAppData = $env:LOCALAPPDATA
        $previousLogLevel = $env:RUST_LOG
        $role = $name.Substring('voicechat-'.Length)
        $testAppData = Join-Path $root "target\smoke-appdata-$PID"
        $themeFolder = Join-Path $testAppData 'VoicChat'
        New-Item -ItemType Directory -Force -Path $themeFolder | Out-Null
        $themeFile = Join-Path $themeFolder "$role-theme.txt"
        $initialChoice = if ($role -eq 'client') { 1 } else { 0 }
        $labels = @('light', 'dark')
        [IO.File]::WriteAllText($themeFile, $labels[$initialChoice])
        try {
            $env:LOCALAPPDATA = $testAppData
            $env:RUST_LOG = 'info'
            $process = Start-Process -FilePath $installedExe -WorkingDirectory $destination -WindowStyle Hidden -PassThru
        } finally {
            $env:LOCALAPPDATA = $previousLocalAppData
            $env:RUST_LOG = $previousLogLevel
        }
        try {
            $deadline = [DateTime]::UtcNow.AddSeconds(10)
            do {
                Start-Sleep -Milliseconds 100
                $window = [VoiceSmoke]::Find($process.Id)
            } while (-not [VoiceSmoke]::Ready($window) -and -not $process.HasExited -and [DateTime]::UtcNow -lt $deadline)
            if ($window -eq [IntPtr]::Zero) { throw "$name did not open a window" }
            if (-not [VoiceSmoke]::Ready($window)) { throw "$name controls did not initialize" }
            if (-not [VoiceSmoke]::IsPerMonitorV2($window)) { throw "$name did not load the PerMonitorV2 manifest" }
            $inviteControls = if ($role -eq 'client') { @(12) } else { @(8, 9, 10) }
            foreach ($id in $inviteControls) {
                if ([VoiceSmoke]::GetDlgItem($window, $id) -eq [IntPtr]::Zero) {
                    throw "$name is missing an invitation or room password control"
                }
            }
            $themeId = if ($role -eq 'client') { 10 } else { 7 }
            $selector = [VoiceSmoke]::GetDlgItem($window, $themeId)
            if ($selector -eq [IntPtr]::Zero) { throw "$name theme selector is missing" }
            if ([VoiceSmoke]::SendMessage($selector, 0x0146, [IntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne 2) {
                throw "$name must offer exactly two themes"
            }
            if ([VoiceSmoke]::SendMessage($selector, 0x0147, [IntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne $initialChoice) {
                throw "$name did not load its own saved theme"
            }
            foreach ($choice in @((1 - $initialChoice), $initialChoice)) {
                [void][VoiceSmoke]::SendMessage($selector, 0x014e, [IntPtr]$choice, [IntPtr]::Zero)
                [void][VoiceSmoke]::PostMessage($window, 0x0111, [IntPtr](0x10000 + $themeId), $selector)
                $themeDeadline = [DateTime]::UtcNow.AddSeconds(3)
                do {
                    Start-Sleep -Milliseconds 50
                    $saved = [IO.File]::ReadAllText($themeFile).Trim()
                } while ($saved -ne $labels[$choice] -and [DateTime]::UtcNow -lt $themeDeadline)
                if ($saved -ne $labels[$choice]) { throw "$name did not save theme $($labels[$choice])" }
            }
            Write-Output "$name loaded its theme and switched both ways"
            $process.Refresh()
            Write-Output "$name GUI opened; idle working set: $([Math]::Round($process.WorkingSet64/1MB,1)) MiB"
            [void][VoiceSmoke]::PostMessage($window, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
            if (-not $process.WaitForExit(5000)) { throw "$name did not close" }
            if ($process.ExitCode -ne 0) { throw "$name exit code $($process.ExitCode)" }
            $log = Get-ChildItem -LiteralPath (Join-Path $testAppData 'VoicChat\logs') -Filter "$role-*-$($process.Id).log"
            if (-not $log -or -not (Select-String -LiteralPath $log.FullName -Pattern 'VoicChat started' -SimpleMatch)) {
                throw "$name did not write its startup event to the test log"
            }
        } finally { if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit() } }
    }
    foreach ($file in @('START-HERE.html','USER_GUIDE.md','THIRD-PARTY-NOTICES.txt')) {
        if (-not (Test-Path -LiteralPath (Join-Path $destination $file))) { throw "Missing $file" }
    }
} finally {
    $uninstaller = Join-Path $destination 'unins000.exe'
    if (Test-Path -LiteralPath $uninstaller) {
        $uninstall = Start-Process -FilePath $uninstaller -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -WindowStyle Hidden -PassThru -Wait
        if ($uninstall.ExitCode -ne 0) { throw "Uninstall failed: $($uninstall.ExitCode)" }
    }
}
if (Test-Path -LiteralPath $registryKey) { throw 'Uninstaller left the application registration behind' }
Write-Output 'Installation, GUI launch, close and uninstallation passed.'
