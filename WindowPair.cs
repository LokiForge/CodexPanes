#nullable enable
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Interop;
using Microsoft.Win32.SafeHandles;

namespace CodexPanes;

/// <summary>One-shot, reversible window tiling. Never pins or continuously moves either window.</summary>
internal sealed class WindowPair
{
    private Snapshot? host, pane;
    public bool Attached => host != null;
    public static bool CanFindHost() => FindHost() != 0;

    public bool Attach(Window panel, out string error)
    {
        error = string.Empty;
        if (CheckAttached()) return true;

        nint client = FindHost();
        if (client == 0)
        {
            error = "请先在当前桌面打开 Codex 主窗口。";
            return false;
        }

        var monitor = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
        var original = Snapshot.Capture(client);
        var tool = Snapshot.Capture(new WindowInteropHelper(panel).Handle);
        if (original == null || tool == null ||
            !GetMonitorInfoW(MonitorFromWindow(client, 2 /* nearest */), ref monitor))
        {
            error = "无法获取窗口位置，请稍后再试。";
            return false;
        }

        // The process is PerMonitorV2. Use physical pixels on the client's monitor,
        // even when the panel currently lives on a different display.
        double scale = GetDpiForWindow(client) / 96.0;
        int Px(double dip) => (int)Math.Round(dip * scale);
        Bounds work = monitor.Work;
        int gap = Px(6);
        int minimum = Px(Math.Max(panel.MinWidth, 360));
        int maximum = work.Width - gap - Px(720);
        if (scale <= 0 || maximum < minimum || work.Height < Px(Math.Max(panel.MinHeight, 480)))
        {
            error = "当前屏幕工作区太小，无法同时容纳两个窗口。";
            return false;
        }

        int split = work.Left + Math.Clamp(Px(Math.Min(panel.ActualWidth, 640)), minimum, maximum);
        var left = work;
        var right = work;
        left.Right = split;
        right.Left = split + gap;

        if (!original.Place(right) || !tool.Place(left))
        {
            original.RollBack();
            tool.RollBack();
            error = "窗口无法按目标尺寸并排，已尝试还原原有布局。";
            return false;
        }
        host = original;
        pane = tool;
        return true;
    }

    public bool CheckAttached()
    {
        if (host?.Unchanged() == true) return true;
        // The client was closed or the user chose a different layout. Do not undo it.
        host = pane = null;
        return false;
    }

    public void Restore()
    {
        var previousHost = host;
        var previousPane = pane;
        host = pane = null;
        previousHost?.RestoreIfUnchanged();
        previousPane?.RestoreIfUnchanged();
    }

    internal static nint FindHost()
    {
        // Package family is stable across Store updates. Do not target the CLI,
        // unrelated ChatGPT apps, or an arbitrary window with a matching title.
        var ids = new HashSet<uint>();
        var family = new StringBuilder(256);
        foreach (string name in new[] { "ChatGPT", "Codex" })
        foreach (var process in Process.GetProcessesByName(name))
        using (process)
        {
            uint pid = (uint)process.Id;
            using var handle = OpenProcess(0x1000 /* QUERY_LIMITED_INFORMATION */, false, pid);
            int length = family.Capacity;
            if (!handle.IsInvalid && GetPackageFamilyName(handle, ref length, family) == 0 &&
                family.ToString().StartsWith("OpenAI.Codex_", StringComparison.OrdinalIgnoreCase))
                ids.Add(pid);
        }

        nint found = 0;
        const int resizableMain = 0x00040000 | 0x00010000; // WS_THICKFRAME | WS_MAXIMIZEBOX
        EnumWindows((hwnd, _) =>
        {
            GetWindowThreadProcessId(hwnd, out uint pid);
            if (!ids.Contains(pid) || !IsWindowVisible(hwnd) || !IsWindowEnabled(hwnd) ||
                GetWindow(hwnd, 4 /* owner */) != 0 || IsHungAppWindow(hwnd) ||
                (GetWindowLongW(hwnd, -16) & resizableMain) != resizableMain ||
                (GetWindowLongW(hwnd, -20) & 0x80 /* tool window */) != 0 ||
                (GetCloaked(hwnd, 14, out int cloaked, sizeof(int)) == 0 && cloaked != 0))
                return true;
            // Prefer the frontmost non-minimized client on this virtual desktop.
            bool minimized = IsIconic(hwnd);
            if (!minimized || found == 0) found = hwnd;
            return minimized;
        }, 0);
        return found;
    }

    private sealed class Snapshot(nint hwnd, uint pid, Placement before)
    {
        private bool attempted;
        private Bounds placed;

        public static Snapshot? Capture(nint hwnd)
        {
            var placement = new Placement { Size = Marshal.SizeOf<Placement>() };
            if (hwnd == 0 || GetWindowThreadProcessId(hwnd, out uint pid) == 0 ||
                !GetWindowPlacement(hwnd, ref placement)) return null;
            return new Snapshot(hwnd, pid, placement);
        }

        private bool Alive() => GetWindowThreadProcessId(hwnd, out uint current) != 0 &&
            current == pid && IsWindowVisible(hwnd);

        public bool Unchanged()
        {
            if (!Alive() || IsZoomed(hwnd)) return false;
            var now = new Placement { Size = Marshal.SizeOf<Placement>() };
            // NormalPosition is in workspace coordinates. Compare only with another
            // WINDOWPLACEMENT, so minimizing or a taskbar at the top is harmless.
            return GetWindowPlacement(hwnd, ref now) && now.Normal.Near(placed);
        }

        public bool Place(Bounds target)
        {
            if (!Alive() || IsHungAppWindow(hwnd)) return false;
            attempted = true;
            if (IsIconic(hwnd)) ShowWindow(hwnd, 9 /* SW_RESTORE */);
            if (IsZoomed(hwnd)) ShowWindow(hwnd, 9);
            if (IsIconic(hwnd) || IsZoomed(hwnd)) return false;

            // First move onto the target monitor. Then compensate for the actual
            // invisible resize frame, which can change on a per-monitor DPI switch.
            const uint flags = 0x10 | 0x200; // NOACTIVATE | NOOWNERZORDER, HWND_TOP
            if (!SetWindowPos(hwnd, 0, target.Left, target.Top, target.Width, target.Height, flags) ||
                !GetWindowRect(hwnd, out Bounds raw)) return false;
            var rect = target;
            if (GetFrame(hwnd, 9 /* EXTENDED_FRAME_BOUNDS */, out Bounds frame, 16) == 0 &&
                frame.Near(raw, 48))
            {
                rect.Left -= Math.Max(0, frame.Left - raw.Left);
                rect.Top -= Math.Max(0, frame.Top - raw.Top);
                rect.Right += Math.Max(0, raw.Right - frame.Right);
                rect.Bottom += Math.Max(0, raw.Bottom - frame.Bottom);
            }
            if (!raw.Near(rect, 0) &&
                !SetWindowPos(hwnd, 0, rect.Left, rect.Top, rect.Width, rect.Height, flags)) return false;

            var current = new Placement { Size = Marshal.SizeOf<Placement>() };
            if (!GetWindowRect(hwnd, out raw) || !raw.Near(rect) ||
                !GetWindowPlacement(hwnd, ref current)) return false;
            placed = current.Normal;
            return true;
        }

        public void RollBack()
        {
            if (attempted && Alive() && !IsHungAppWindow(hwnd))
            {
                var original = before;
                SetWindowPlacement(hwnd, ref original);
            }
        }

        public void RestoreIfUnchanged()
        {
            if (!Unchanged() || IsHungAppWindow(hwnd)) return;
            var original = before;
            if (IsIconic(hwnd) && original.Show != 2 /* SW_SHOWMINIMIZED */)
            {
                // Keep the user's minimized window minimized when closing the pane.
                if (original.Show == 3) original.Flags |= 2; // WPF_RESTORETOMAXIMIZED
                original.Show = 2;
            }
            SetWindowPlacement(hwnd, ref original);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Bounds
    {
        public int Left, Top, Right, Bottom;
        public readonly int Width => Right - Left;
        public readonly int Height => Bottom - Top;
        public readonly bool Near(Bounds b, int tolerance = 2) =>
            Math.Abs(Left - b.Left) <= tolerance && Math.Abs(Top - b.Top) <= tolerance &&
            Math.Abs(Right - b.Right) <= tolerance && Math.Abs(Bottom - b.Bottom) <= tolerance;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Placement
    {
        public int Size, Flags, Show, MinX, MinY, MaxX, MaxY;
        public Bounds Normal;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public int Size;
        public Bounds Monitor, Work;
        public int Flags;
    }

    private delegate bool Visitor(nint hwnd, nint parameter);
    private const string User = "user32.dll";
    [DllImport("kernel32.dll")] private static extern SafeProcessHandle OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetPackageFamilyName(SafeProcessHandle handle, ref int length, StringBuilder family);
    [DllImport(User)] private static extern bool EnumWindows(Visitor visitor, nint parameter);
    [DllImport(User)] private static extern uint GetWindowThreadProcessId(nint hwnd, out uint pid);
    [DllImport(User)] private static extern nint GetWindow(nint hwnd, int command);
    [DllImport(User)] private static extern int GetWindowLongW(nint hwnd, int index);
    [DllImport(User)] private static extern bool IsWindowVisible(nint hwnd);
    [DllImport(User)] private static extern bool IsWindowEnabled(nint hwnd);
    [DllImport(User)] private static extern bool IsHungAppWindow(nint hwnd);
    [DllImport(User)] private static extern bool IsZoomed(nint hwnd);
    [DllImport(User)] private static extern bool IsIconic(nint hwnd);
    [DllImport(User)] private static extern uint GetDpiForWindow(nint hwnd);
    [DllImport(User)] private static extern nint MonitorFromWindow(nint hwnd, int flags);
    [DllImport(User)] private static extern bool GetMonitorInfoW(nint monitor, ref MonitorInfo info);
    [DllImport(User)] private static extern bool GetWindowRect(nint hwnd, out Bounds bounds);
    [DllImport(User)] private static extern bool GetWindowPlacement(nint hwnd, ref Placement placement);
    [DllImport(User)] private static extern bool SetWindowPlacement(nint hwnd, ref Placement placement);
    [DllImport(User)] private static extern bool ShowWindow(nint hwnd, int mode);
    [DllImport(User)] private static extern bool SetWindowPos(nint hwnd, nint after, int x, int y, int width, int height, uint flags);
    [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")] private static extern int GetFrame(nint hwnd, int attribute, out Bounds data, int size);
    [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")] private static extern int GetCloaked(nint hwnd, int attribute, out int data, int size);
}
