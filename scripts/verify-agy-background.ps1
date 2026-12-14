param(
    [string]$Cli = (Join-Path $PSScriptRoot '..\target\debug\agentmeter-cli.exe'),
    [int]$Runs = 3
)

$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class TerminalWindows {
    private delegate bool EnumWindowsProc(IntPtr window, IntPtr parameter);

    [DllImport("user32.dll")]
    private static extern bool EnumWindows(EnumWindowsProc callback, IntPtr parameter);
    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetClassName(IntPtr window, StringBuilder name, int maxCount);

    public static string[] Visible() {
        var windows = new List<string>();
        EnumWindows((window, parameter) => {
            if (IsWindowVisible(window)) {
                var name = new StringBuilder(256);
                GetClassName(window, name, name.Capacity);
                if (name.ToString() == "PseudoConsoleWindow" ||
                    name.ToString() == "CASCADIA_HOSTING_WINDOW_CLASS") {
                    windows.Add(window.ToString() + ":" + name);
                }
            }
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }
}
'@

$cliPath = (Resolve-Path $Cli).Path
$baselineWindows = @( [TerminalWindows]::Visible() )
$baselineTerminalIds = @(Get-Process WindowsTerminal -ErrorAction SilentlyContinue | ForEach-Object Id)
$newWindows = @()
$newTerminalIds = @()

for ($run = 1; $run -le $Runs; $run++) {
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $cliPath
    $start.Arguments = '--json'
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($start)
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    while (-not $process.HasExited) {
        $newWindows += @([TerminalWindows]::Visible() | Where-Object { $_ -notin $baselineWindows })
        $newTerminalIds += @(Get-Process WindowsTerminal -ErrorAction SilentlyContinue |
            ForEach-Object Id | Where-Object { $_ -notin $baselineTerminalIds })
        Start-Sleep -Milliseconds 20
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) {
        throw "CLI exited with code $($process.ExitCode): $($stderr.Result)"
    }
    $quotas = @($stdout.Result | ConvertFrom-Json | Where-Object { $_.provider -eq 'antigravity' })
    if ($quotas.Count -ne 1 -or
        @($quotas[0].windows | Where-Object { $_.window_minutes -eq 300 }).Count -lt 1 -or
        @($quotas[0].windows | Where-Object { $_.window_minutes -eq 10080 }).Count -lt 1) {
        throw "Run $run did not return both Antigravity quotas: $($stdout.Result)"
    }
    Write-Output "Run $run`: Antigravity 5h and weekly quotas returned"
}

if ($newWindows.Count -gt 0 -or $newTerminalIds.Count -gt 0) {
    throw "Visible terminal windows: $($newWindows | Sort-Object -Unique); new WindowsTerminal PIDs: $($newTerminalIds | Sort-Object -Unique)"
}
Write-Output "No visible terminal windows or new WindowsTerminal processes across $Runs runs"
