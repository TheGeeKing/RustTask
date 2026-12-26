#Requires -Version 7.6
<#
.SYNOPSIS
Retakes the README screenshots with mock data.

.DESCRIPTION
Builds a debug copy of RustTask, starts it with the mock data from src/mock.rs, and saves every
tab in the light and dark themes to assets/screenshots. The window opens behind the others, and an
installed copy of RustTask can keep running.

.EXAMPLE
pwsh scripts/screenshots.ps1

.EXAMPLE
./scripts/screenshots.ps1 -Tab Processes, Performance -Theme dark
#>
param(
    [ValidateSet('Processes', 'Performance', 'Startup', 'Users', 'Details', 'Services')]
    [string[]] $Tab = @('Processes', 'Performance', 'Startup', 'Users', 'Details', 'Services'),
    [ValidateSet('light', 'dark')]
    [string[]] $Theme = @('light', 'dark'),
    [string] $Output = "$PSScriptRoot/../assets/screenshots"
)
$ErrorActionPreference = 'Stop'

# What src/main.rs calls its window, controls and commands.
$tabs = 'Processes', 'Performance', 'Startup', 'Users', 'Details', 'Services'
# Any casing is accepted, but the lookups and file names below need this one.
$Tab = $tabs | Where-Object { $_ -in $Tab }
$Theme = $Theme.ToLowerInvariant()
$firstTab = 20
$exit = 8
$testName = 'Screenshots'
$class = "RustTaskWindowDev$testName"
# At 96 DPI, as in place_near_cursor.
$width, $height = 940, 720

Add-Type -ReferencedAssemblies System.Memory, System.Drawing.Common, System.Drawing.Primitives, System.Private.Windows.GdiPlus, System.Private.Windows.Core -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public static class Shot {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowW(string type, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] static extern IntPtr SendMessageTimeoutW(IntPtr window, uint message, IntPtr w, IntPtr l, uint flags, uint timeout, out IntPtr answer);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect r);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr window, int what, out Rect r, int size);
    [DllImport("dwmapi.dll")] static extern int DwmFlush();

    /// The window of this process, or zero while it has none.
    public static IntPtr Find(string type, int process) {
        IntPtr window = FindWindowW(type, null);
        GetWindowThreadProcessId(window, out uint pid);
        return pid == process ? window : IntPtr.Zero;
    }

    /// Sends a message and waits for the program to be done with it.
    public static void Send(IntPtr window, uint message, int w) {
        if (SendMessageTimeoutW(window, message, w, IntPtr.Zero, 2, 10000, out _) == IntPtr.Zero)
            throw new TimeoutException("RustTask doesn't answer.");
    }

    /// Shows the window behind all others, without giving it the focus.
    public static void Show(IntPtr window, int width, int height) {
        // Real pixels, whatever PowerShell itself was started with.
        SetThreadDpiAwarenessContext(-4);
        int dpi = (int)GetDpiForWindow(window);
        const uint NoActivate = 0x10, ShowWindow = 0x40;
        SetWindowPos(window, 1, 60, 60, width * dpi / 96, height * dpi / 96, NoActivate | ShowWindow);
    }

    /// The window as it looks on screen, without its invisible borders.
    public static Bitmap Take(IntPtr window) {
        SetThreadDpiAwarenessContext(-4);
        DwmFlush();
        GetWindowRect(window, out Rect all);
        const int ExtendedFrameBounds = 9;
        if (DwmGetWindowAttribute(window, ExtendedFrameBounds, out Rect seen, 16) != 0) seen = all;
        using var whole = new Bitmap(all.Right - all.Left, all.Bottom - all.Top);
        using (var g = Graphics.FromImage(whole)) {
            IntPtr dc = g.GetHdc();
            const uint RenderFullContent = 2;
            bool ok = PrintWindow(window, dc, RenderFullContent);
            g.ReleaseHdc(dc);
            if (!ok) throw new InvalidOperationException("Windows couldn't draw the window.");
        }
        var part = new Rectangle(seen.Left - all.Left, seen.Top - all.Top, seen.Right - seen.Left, seen.Bottom - seen.Top);
        return whole.Clone(part, PixelFormat.Format24bppRgb);
    }

    public static bool Same(Bitmap a, Bitmap b) {
        return a.Size == b.Size && Pixels(a).AsSpan().SequenceEqual(Pixels(b));
    }

    static byte[] Pixels(Bitmap image) {
        var all = new Rectangle(Point.Empty, image.Size);
        var data = image.LockBits(all, ImageLockMode.ReadOnly, PixelFormat.Format32bppRgb);
        var bytes = new byte[data.Stride * data.Height];
        Marshal.Copy(data.Scan0, bytes, 0, bytes.Length);
        image.UnlockBits(data);
        return bytes;
    }
}
'@

function Wait-Until([string] $What, [scriptblock] $Ready) {
    foreach ($i in 1..200) {
        $answer = & $Ready
        if ($answer) { return $answer }
        Start-Sleep -Milliseconds 50
    }
    throw "Waited in vain: $What"
}

# Windows redraws a moment after a change, so take pictures until two in a row are the same.
function Get-SettledPicture([IntPtr] $Window) {
    $last = [Shot]::Take($Window)
    foreach ($i in 1..20) {
        Start-Sleep -Milliseconds 200
        $next = [Shot]::Take($Window)
        $same = [Shot]::Same($last, $next)
        $last.Dispose()
        if ($same) { return $next }
        $last = $next
    }
    throw 'The window keeps changing.'
}

$root = Resolve-Path "$PSScriptRoot/.."
$manifest = Join-Path $root 'Cargo.toml'
cargo build --locked --manifest-path $manifest
if ($LASTEXITCODE) { throw 'The build failed.' }
$target = (cargo metadata --no-deps --format-version 1 --manifest-path $manifest | ConvertFrom-Json).target_directory
$exe = Join-Path $target 'debug/rusttask.exe'
$Output = (New-Item -ItemType Directory -Force $Output).FullName

foreach ($t in $Theme) {
    $process = Start-Process $exe '--hidden' -PassThru -Environment @{
        RUSTTASK_MOCK = $t
        # Apart from any other copy and its settings.
        RUSTTASK_TEST = $testName
    }
    try {
        $window = Wait-Until 'a window' {
            if ($process.HasExited) { throw 'RustTask ended. Is another copy taking pictures?' }
            $w = [Shot]::Find($class, $process.Id)
            if ($w -ne [IntPtr]::Zero) { $w }
        }
        # It answers once it has filled its lists.
        $null = $process.WaitForInputIdle(10000)
        [Shot]::Show($window, $width, $height)
        foreach ($name in $Tab) {
            $WM_COMMAND = 0x111
            [Shot]::Send($window, $WM_COMMAND, $firstTab + $tabs.IndexOf($name))
            $picture = Get-SettledPicture $window
            $file = Join-Path $Output "$($name.ToLower())-$t.png"
            $picture.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
            $picture.Dispose()
            Write-Host "Saved $file"
        }
        [Shot]::Send($window, $WM_COMMAND, $exit)
        $null = $process.WaitForExit(5000)
    }
    finally {
        if (-not $process.HasExited) { $process.Kill() }
    }
}
