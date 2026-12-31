using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Windows.Media;
using Microsoft.Win32;

namespace CodexPanes;

// Read only the small set of appearance fields written by the desktop client.
// Retain just theme choices and validated RGB values, never the config contents.
internal sealed class DesktopTheme
{
    private readonly string _file;
    private DateTime _modified;
    private long _length = -1;
    private ThemeSettings? _current;

    internal DesktopTheme(string? file = null)
    {
        string home = Environment.GetEnvironmentVariable("CODEX_HOME") is string path && !string.IsNullOrWhiteSpace(path)
            ? path : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),".codex");
        _file = file ?? Path.Combine(home,"config.toml");
    }

    internal ThemeSettings Read()
    {
        try
        {
            var file = new FileInfo(_file);
            if (file.Exists && file.Length is >0 and <8388608 &&
                (_current == null || file.LastWriteTimeUtc != _modified || file.Length != _length))
            {
                using var stream = new FileStream(file.FullName,FileMode.Open,FileAccess.Read,FileShare.ReadWrite | FileShare.Delete);
                using var reader = new StreamReader(stream,Encoding.UTF8,true);
                var parsed=ThemeSettings.Parse(reader);
                if (stream.Length != file.Length) return _current ?? new();
                _current=parsed;
                _modified=file.LastWriteTimeUtc;
                _length=file.Length;
            }
        }
        catch (Exception ex) when(ex is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        {
            // The app may be replacing the file. Keep the last working colors.
        }
        return _current ?? new();
    }

    internal static bool SystemLight(bool fallback)
    {
        try
        {
            return Registry.GetValue(@"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "AppsUseLightTheme",null) is int value ? value!=0 : fallback;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        { return fallback; }
    }
}

internal sealed record ThemeSettings(string Mode="system",string? DarkSurface=null,string? DarkInk=null,
    string? LightSurface=null,string? LightInk=null)
{
    private static readonly Regex Field = new(
        """^(?<key>(?:desktop\.)?(?:(?:appearanceDarkChromeTheme|appearanceLightChromeTheme)\.)?(?:appearanceTheme|surface|ink))\s*=\s*["'](?<value>dark|light|system|auto|#[0-9a-fA-F]{6})["']\s*(?:#.*)?$""",
        RegexOptions.CultureInvariant | RegexOptions.IgnoreCase | RegexOptions.NonBacktracking);

    internal static ThemeSettings Parse(TextReader reader)
    {
        var values = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        string section="";
        while(reader.ReadLine() is { } text)
        {
            var line = text.Trim();
            if(line.StartsWith('['))
            {
                int close=line.IndexOf(']');
                section=close>0 ? line[1..close].Trim().Replace("\"","").Replace("'","")+"." : "-";
                continue;
            }
            if(line.Length>256 || (section.Length>0 && !section.StartsWith("desktop.",StringComparison.OrdinalIgnoreCase))) continue;
            var match=Field.Match(line);
            if(!match.Success)continue;
            string key=section+match.Groups["key"].Value;
            string value=match.Groups["value"].Value;
            if(key.Equals("desktop.appearanceTheme",StringComparison.OrdinalIgnoreCase))
            {
                if(!value.StartsWith('#'))values[key]=value.ToLowerInvariant();
            }
            else if(value.StartsWith('#')) values[key]=value;
        }
        return new(values.GetValueOrDefault("desktop.appearanceTheme","system"),
            values.GetValueOrDefault("desktop.appearanceDarkChromeTheme.surface"),
            values.GetValueOrDefault("desktop.appearanceDarkChromeTheme.ink"),
            values.GetValueOrDefault("desktop.appearanceLightChromeTheme.surface"),
            values.GetValueOrDefault("desktop.appearanceLightChromeTheme.ink"));
    }

    internal SidebarPalette Resolve(string preference,bool systemLight)
    {
        bool light=(preference=="auto"?Mode:preference) switch {"light"=>true,"dark"=>false,_=>systemLight};
        Color surface=(Color)ColorConverter.ConvertFromString(light?LightSurface??"#FFFFFF":DarkSurface??"#111111");
        Color ink=(Color)ColorConverter.ConvertFromString(light?LightInk??"#111111":DarkInk??"#FCFCFC");
        // The sidebar is slightly darker than the chat surface. Calibrate the
        // tints against the native dark sidebar and selected row (#101010/#232323).
        var background=SidebarPalette.Mix(surface,Colors.Black,light?.023:.06);
        static double Luma(Color c)=>.213*c.R+.715*c.G+.072*c.B;
        if(Math.Abs(Luma(ink)-Luma(background))<100)
            ink = Luma(background)>128?Color.FromRgb(17,17,17):Color.FromRgb(252,252,252);
        return new(light,background,ink);
    }
}

internal sealed record SidebarPalette(bool Light,Color Background,Color Foreground)
{
    internal static Color Mix(Color a,Color b,double amount)
    {
        byte Blend(byte x,byte y)=>(byte)Math.Round(x+(y-x)*amount);
        return Color.FromRgb(Blend(a.R,b.R),Blend(a.G,b.G),Blend(a.B,b.B));
    }
    internal IEnumerable<KeyValuePair<string,Color>> Brushes()
    {
        Color Tint(double t)=>Mix(Background,Foreground,t);
        return new Dictionary<string,Color>{
            ["LeftPane"]=Background, ["Mid"]=Background, ["Ink"]=Tint(.8), ["Sub"]=Tint(.78),
            ["Muted"]=Tint(.59), ["Line"]=Tint(.095), ["Field"]=Tint(.048), ["Hover"]=Tint(.055),
            ["Selected"]=Tint(.08), ["Accent"]=Tint(.5), ["Strong"]=Foreground, ["Soft"]=Tint(.25),
            ["Info"]=Tint(.065)
        };
    }
}
