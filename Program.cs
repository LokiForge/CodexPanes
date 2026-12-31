using System.Diagnostics;
using System.IO;
using System.Text.Json;
using System.Windows;
using System.Windows.Threading;

namespace CodexPanes;

internal static class Program
{
    [STAThread]
    public static int Main(string[] args)
    {
        var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
        if (args is ["--check", var output]) return Checks.Run(output);
        const string instance = @"Local\CodexPanes_D1393AA2";
        using var gate = new Mutex(true, instance, out bool first);
        if (!first)
        {
            try
            {
                using var evt = EventWaitHandle.OpenExisting(instance + "_BringBack");
                evt.Set();
            }
            catch (WaitHandleCannotBeOpenedException) { }
            return 0;
        }
        using var activate = new EventWaitHandle(false, EventResetMode.AutoReset, instance + "_BringBack");
        var window = new MainWindow();
        var signal = ThreadPool.RegisterWaitForSingleObject(activate, (_, _) =>
            window.Dispatcher.BeginInvoke(new Action(window.BringBack)), null, Timeout.Infinite, false);
        try { return app.Run(window); }
        finally { signal.Unregister(null); gate.ReleaseMutex(); }
    }
}

internal sealed record Preferences(bool Light = false, double Width = 504, double FolderWidth = 168, bool OldFirst = false,
    bool UseOverlay = true, double PanelWidth = 440, double TopGap = 150, double BottomGap = 88, bool FoldOnChat = false,
    string ThemeMode="auto",Dictionary<string,bool>? SectionFolds=null,
    Dictionary<string,string>? SectionColors=null,Dictionary<string,string>? AutoColors=null)
{
    private static readonly string Target = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "CodexPanes", "layout.json");
    public static Preferences Read()
    {
        try { return JsonSerializer.Deserialize<Preferences>(File.ReadAllText(Target)) ?? new(); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or JsonException) { return new(); }
    }
    public void Save()
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(Target)!);
            File.WriteAllText(Target + ".new",JsonSerializer.Serialize(this));
            File.Move(Target + ".new",Target,true);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
    }
}

internal static class Navigation
{
    public static string Existing(string id) => Guid.TryParseExact(id,"D",out Guid key) && key != Guid.Empty
        ? "codex://threads/" + key.ToString("D") : throw new ArgumentException("不支持的会话 ID。");

    public static string Create(string? directory)
    {
        const string link = "codex://threads/new";
        if (string.IsNullOrWhiteSpace(directory)) return link;
        if (!Path.IsPathFullyQualified(directory) || directory.Length < 3 || !char.IsAsciiLetter(directory[0])
            || directory[1] != ':' || !Directory.Exists(directory))
            throw new ArgumentException("项目目录不在本机或已移动。可在 Codex 中手动选择目录。");
        return link + "?path=" + Uri.EscapeDataString(directory);
    }

    public static void Open(string link)
    {
        if (!link.StartsWith("codex://threads/", StringComparison.Ordinal)) throw new ArgumentException();
        using var process = Process.Start(new ProcessStartInfo(link) { UseShellExecute = true });
    }
}
