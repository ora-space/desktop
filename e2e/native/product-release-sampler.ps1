param([Parameter(Mandatory)][int]$DesktopPid, [int]$IntervalMs = 100, [int]$DebugPort)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class OraReleaseWindow {
    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")]
    private static extern bool IsIconic(IntPtr window);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint process);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool Process32FirstW(IntPtr snapshot, ref ProcessEntry entry);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool Process32NextW(IntPtr snapshot, ref ProcessEntry entry);
    [DllImport("kernel32.dll")]
    private static extern bool CloseHandle(IntPtr handle);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ProcessEntry {
        public uint size, usage, pid;
        public IntPtr heap;
        public uint module, threads, parent;
        public int priority;
        public uint flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string executable;
    }

    public static bool IsForeground(int pid) {
        var window = GetForegroundWindow();
        if (window == IntPtr.Zero || !IsWindowVisible(window) || IsIconic(window)) return false;
        uint owner;
        GetWindowThreadProcessId(window, out owner);
        return owner == (uint)pid;
    }

    // Enumerate descendants only; never inspect other applications' command lines or data.
    public static List<int> WebViewChildren(int root) {
        var entries = new List<ProcessEntry>();
        var snapshot = CreateToolhelp32Snapshot(2, 0);
        if (snapshot == new IntPtr(-1)) throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            var entry = new ProcessEntry { size = (uint)Marshal.SizeOf(typeof(ProcessEntry)) };
            if (!Process32FirstW(snapshot, ref entry)) throw new Win32Exception(Marshal.GetLastWin32Error());
            do { entries.Add(entry); } while (Process32NextW(snapshot, ref entry));
        } finally { CloseHandle(snapshot); }
        var parents = new HashSet<uint> { (uint)root };
        bool changed;
        do {
            changed = false;
            foreach (var entry in entries)
                if (parents.Contains(entry.parent) && parents.Add(entry.pid)) changed = true;
        } while (changed);
        var result = new List<int>();
        foreach (var entry in entries)
            if (parents.Contains(entry.pid) &&
                string.Equals(entry.executable, "msedgewebview2.exe", StringComparison.OrdinalIgnoreCase))
                result.Add((int)entry.pid);
        return result;
    }
}
'@

function Test-WebViewDebugListeners([string[]]$Rows, [int]$Port, [int[]]$WebViewIds) {
    $listeners = @($Rows | ForEach-Object {
        if ($_ -match '^\s*TCP\s+(?<local>\S+)\s+(?:0\.0\.0\.0|\[::\]):0\s+\S+\s+(?<pid>\d+)\s*$' -and
            $Matches.local.EndsWith(":${Port}")) {
            [pscustomobject]@{ Local = $Matches.local; OwningProcess = [int]$Matches.pid }
        }
    })
    return $listeners.Count -gt 0 -and @($listeners | Where-Object {
        $_.Local -notin @("127.0.0.1:${Port}", "[::1]:${Port}") -or $_.OwningProcess -notin $WebViewIds
    }).Count -eq 0
}

$desktop = Get-Process -Id $DesktopPid
$startedAt = $desktop.StartTime
if ($DebugPort) {
    # The standard user can connect to its WebView2 listener even when the CIM
    # connection provider omits that row. Use the local TCP endpoint table.
    $rows = @(& "$env:windir/System32/netstat.exe" -ano)
    if ($LASTEXITCODE) { throw 'Could not read the local TCP endpoint table.' }
    $webviewIds = [OraReleaseWindow]::WebViewChildren($DesktopPid)
    if (!(Test-WebViewDebugListeners $rows $DebugPort $webviewIds)) {
        throw 'The debug listener must bind loopback and belong to the target WebView2 process tree.'
    }
}
while (!$desktop.HasExited) {
    $desktop.Refresh()
    if ($desktop.StartTime -ne $startedAt) { break }
    $webviews = @([OraReleaseWindow]::WebViewChildren($DesktopPid) | ForEach-Object {
        Get-Process -Id $_ -ErrorAction SilentlyContinue
    })
    $webviewBytes = ($webviews | Measure-Object -Property WorkingSet64 -Sum).Sum
    [pscustomobject]@{
        atMs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        foreground = [OraReleaseWindow]::IsForeground($DesktopPid)
        desktopWorkingSet = $desktop.WorkingSet64
        webviewWorkingSet = [long]$webviewBytes
        webviewProcesses = $webviews.Count
    } | ConvertTo-Json -Compress
    Start-Sleep -Milliseconds $IntervalMs
}
