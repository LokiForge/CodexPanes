#nullable enable
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Threading;

namespace CodexPanes;

/// <summary>A WPF top-level window owned by the client. No embedding, global
/// topmost flag or host-side changes. Call only from the panel's UI thread.</summary>
internal sealed class OverlayHost
{
    internal const int TabWidth=38, TabHeight=58;
    private readonly DispatcherTimer timer = new(DispatcherPriority.Input)
        { Interval = TimeSpan.FromMilliseconds(32) };
    private Window? panel;
    private nint host, pane, previousOwner;
    private uint hostPid;
    private Placement previous;
    private bool watchAvatar;
    private double width = 440, top = 150, bottom = 88;

    public bool Attached => host != 0;
    public bool Compact { get; private set; }
    // Current state is already set; the UI can now switch templates and minimum
    // dimensions before this class positions or restores its own window.
    public event Action? Changed;

    public OverlayHost() => timer.Tick += (_, _) => Update();

    public bool Attach(Window panel, out string error) =>
        Connect(panel, WindowPair.FindHost(), true, out error);

    // Tests can supply a private dummy HWND. Never inspect input in this path.
    internal bool AttachTo(Window panel, nint mockHwnd, out string error) =>
        Connect(panel, mockHwnd, false, out error);

    public void SetBounds(double width, double top, double bottom)
    {
        this.width = double.IsFinite(width) ? Math.Clamp(width, 344, 1200) : 440;
        this.top = double.IsFinite(top) ? Math.Clamp(top, 42, 1600) : 150;
        this.bottom = double.IsFinite(bottom) ? Math.Clamp(bottom, 70, 1600) : 88;
        Update();
    }

    public void SetCompact(bool value)
    {
        if (!Attached || Compact == value) return;
        Compact = value;
        Update(true);
    }

    private bool Connect(Window window, nint target, bool avatar, out string error)
    {
        error = "";
        if (Attached) return true;
        var helper = new WindowInteropHelper(window);
        nint handle = helper.Handle;
        if (target == 0 || target == handle || !IsWindowVisible(target) ||
            GetWindowThreadProcessId(target, out uint pid) == 0)
        {
            error = "请先在当前桌面打开 Codex 主窗口。";
            return false;
        }
        if (IsIconic(target) || Cloaked(target) || !IsWindowEnabled(target))
        {
            error = "请先还原 Codex 主窗口，并关闭弹出的对话框。";
            return false;
        }
        previous = new Placement { Size = Marshal.SizeOf<Placement>() };
        if (handle == 0 || !GetWindowPlacement(handle, ref previous))
        {
            error = "无法保存分栏窗口的位置。";
            return false;
        }

        host = target;
        hostPid = pid;
        pane = handle;
        panel = window;
        previousOwner = helper.Owner;
        watchAvatar = avatar;
        window.Closed += Closed;
        try
        {
            if (window.WindowState != WindowState.Normal) window.WindowState = WindowState.Normal;
            helper.Owner = target;
            if (GetWindow(handle, 4 /* GW_OWNER */) == target && Layout(true))
            {
                timer.Start();
                return true;
            }
        }
        catch (Exception ex) when (ex is Win32Exception or ArgumentException or InvalidOperationException)
        {
            // For example the target closed between discovery and assigning Owner.
        }
        Detach();
        error = "无法贴靠到 Codex。请确认两端权限相同，且主窗口有足够空间。";
        return false;
    }

    private void Closed(object? sender, EventArgs e) => Detach();

    public void Detach()
    {
        if (panel == null) return;
        timer.Stop();
        var window = panel;
        var handle = pane;
        window.Closed -= Closed;
        panel = null;
        pane = host = 0;
        watchAvatar = Compact = false;
        var helper = new WindowInteropHelper(window);
        if (helper.Handle == handle && IsWindow(handle))
        {
            try { helper.Owner = IsWindow(previousOwner) ? previousOwner : 0; }
            catch (Exception ex) when (ex is Win32Exception or ArgumentException or InvalidOperationException)
            {
                // WPF can already be disposing the handle when the owner exits.
            }
        }
        Changed?.Invoke();
        if (helper.Handle == handle && IsWindow(handle))
        {
            if (previous.Show == 1) previous.Show = 4; // SW_SHOWNOACTIVATE
            SetWindowPlacement(handle, ref previous);
        }
    }

    private void Update(bool notify = false)
    {
        if (Attached && !Layout(notify)) Detach();
    }

    private bool Layout(bool notify)
    {
        if (GetWindowThreadProcessId(host, out uint pid) == 0 || pid != hostPid ||
            GetWindow(pane, 4) != host || !IsWindowVisible(host)) return false;
        if (IsIconic(host) || Cloaked(host) || !IsWindowEnabled(host))
        {
            if (notify) Changed?.Invoke();
            // Windows normally hides owned popups on minimize. Cover transient
            // modal states and virtual desktop switches too, without activating.
            return !IsWindowVisible(pane) ||
                SetWindowPos(pane, 0, 0, 0, 0, 0, PreserveZ | Hide | NoMove | NoSize);
        }

        var monitor = new Monitor { Size = Marshal.SizeOf<Monitor>() };
        if (!GetMonitorInfoW(MonitorFromWindow(host, 2), ref monitor)) return false;
        if (GetFrame(host, 9 /* extended frame */, out Box frame, 16) != 0 ||
            frame.Right <= frame.Left || frame.Bottom <= frame.Top)
            if (!GetWindowRect(host, out frame)) return false;
        double dpi = GetDpiForWindow(host) / 96.0;
        if (dpi <= 0) return false;
        int Px(double value) => (int)Math.Ceiling(value * dpi);

        // Clip to the visible work area. Keep account controls and part of the
        // conversation accessible even if the client becomes unusually narrow.
        Box area = monitor.Work;
        int edge = Math.Max(area.Left, frame.Left);
        int x = edge + Px(6);
        int y = Math.Max(area.Top + Px(4), frame.Top + Px(42));
        int right = Math.Min(area.Right - Px(4), frame.Right - Px(6));
        int limit = Math.Min(area.Bottom - Px(4), frame.Bottom - Px(70));
        if (right - edge < Px(TabWidth) || limit - y < Px(TabHeight)) return false;
        int fullWidth = Math.Min(Px(width), right - x - Px(180));
        bool small = fullWidth < Px(344) || limit - y < Px(240);
        if (!Compact && (small || (watchAvatar && InAccountClick(frame, Px(300), Px(70)))))
        {
            Compact = true;
            notify = true;
        }
        if (notify) Changed?.Invoke();
        if (!Attached) return false;

        int w,h;
        if (Compact)
        {
            // Independent of the open panel's margins, even if the user moves
            // the window to another monitor or changes the system scale.
            x=edge;
            w=Px(TabWidth);
            h=Px(TabHeight);
            y=Math.Clamp(frame.Top+(frame.Bottom-frame.Top-h)/2,y,limit-h);
        }
        else
        {
            int end = Math.Clamp(frame.Bottom - Px(bottom), y + Px(240), limit);
            y = Math.Clamp(frame.Top + Px(top), y, end - Px(240));
            w=fullWidth;
            h=end-y;
        }
        if (IsIconic(pane)) return true;
        if (IsWindowVisible(pane) && GetWindowRect(pane, out Box current) &&
            current.Left == x && current.Top == y &&
            current.Right == x + w && current.Bottom == y + h) return true;
        return SetWindowPos(pane, 0, x, y, w, h, PreserveZ | Show);
    }

    private bool InAccountClick(Box frame, int w, int h)
    {
        // No input hooks. Ask only about a currently held primary button over the
        // foreground client's account area, never about keys or other windows.
        if (GetForegroundWindow() != host || !GetCursorPos(out CursorPoint point) ||
            point.X < frame.Left || point.X >= frame.Left + w ||
            point.Y < frame.Bottom - h || point.Y >= frame.Bottom ||
            GetAncestor(WindowFromPoint(point), 2 /* GA_ROOT */) != host) return false;
        int primary = GetSystemMetrics(23 /* SM_SWAPBUTTON */) != 0 ? 2 : 1;
        return (GetAsyncKeyState(primary) & 0x8000) != 0;
    }

    private static bool Cloaked(nint hwnd) =>
        GetCloaked(hwnd, 14 /* DWMWA_CLOAKED */, out int hidden, sizeof(int)) == 0 && hidden != 0;

    [StructLayout(LayoutKind.Sequential)]
    private struct CursorPoint { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)]
    private struct Box { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    private struct Placement
    {
        public int Size, Flags, Show, MinX, MinY, MaxX, MaxY;
        public Box Normal;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct Monitor
    {
        public int Size;
        public Box Bounds, Work;
        public int Flags;
    }

    private const uint PreserveZ = 0x4 | 0x10 | 0x200; // NOZORDER, NOACTIVATE, NOOWNERZORDER
    private const uint Show = 0x40, Hide = 0x80, NoMove = 2, NoSize = 1;
    private const string User = "user32.dll";
    [DllImport(User)] private static extern bool IsWindow(nint hwnd);
    [DllImport(User)] private static extern bool IsWindowVisible(nint hwnd);
    [DllImport(User)] private static extern bool IsWindowEnabled(nint hwnd);
    [DllImport(User)] private static extern bool IsIconic(nint hwnd);
    [DllImport(User)] private static extern nint GetWindow(nint hwnd, int command);
    [DllImport(User)] private static extern uint GetWindowThreadProcessId(nint hwnd, out uint pid);
    [DllImport(User)] private static extern nint MonitorFromWindow(nint hwnd, int flags);
    [DllImport(User)] private static extern bool GetMonitorInfoW(nint monitor, ref Monitor info);
    [DllImport(User)] private static extern uint GetDpiForWindow(nint hwnd);
    [DllImport(User)] private static extern bool GetWindowPlacement(nint hwnd, ref Placement placement);
    [DllImport(User)] private static extern bool SetWindowPlacement(nint hwnd, ref Placement placement);
    [DllImport(User)] private static extern bool GetWindowRect(nint hwnd, out Box bounds);
    [DllImport(User)] private static extern bool SetWindowPos(nint hwnd, nint after, int x, int y, int width, int height, uint flags);
    [DllImport(User)] private static extern nint GetForegroundWindow();
    [DllImport(User)] private static extern bool GetCursorPos(out CursorPoint point);
    [DllImport(User)] private static extern nint WindowFromPoint(CursorPoint point);
    [DllImport(User)] private static extern nint GetAncestor(nint hwnd, uint flags);
    [DllImport(User)] private static extern int GetSystemMetrics(int index);
    [DllImport(User)] private static extern short GetAsyncKeyState(int primaryButton);
    [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")]
    private static extern int GetFrame(nint hwnd, int attribute, out Box data, int size);
    [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")]
    private static extern int GetCloaked(nint hwnd, int attribute, out int data, int size);
}
