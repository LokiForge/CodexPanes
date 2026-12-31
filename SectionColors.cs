using System.Windows;
using System.Windows.Controls;
using System.Windows.Data;
using System.Windows.Input;
using System.Windows.Media;

namespace CodexPanes;

internal sealed record GroupSwatch(string Key,string Label,string Dark,string Light)
{
    // Pair each pastel for a dark sidebar with a darker ink for a light sidebar.
    internal static readonly GroupSwatch[] Choices =
    [
        new("gray","灰色","BCC1CA","555E69"),
        new("blue","蓝色","8AB4F8","185ABC"),
        new("red","红色","F28B82","B3261E"),
        new("yellow","黄色","FDD663","805900"),
        new("green","绿色","81C995","137333"),
        new("pink","粉色","F8A7CF","AF236B"),
        new("purple","紫色","C4A1FA","7139B8"),
        new("cyan","青色","71D7CB","007369"),
        new("orange","橙色","FFB071","AE4D00")
    ];
    internal static GroupSwatch? Find(string? key)=>Choices.FirstOrDefault(c=>c.Key==key);
    internal GroupPaint Paint(SidebarPalette palette)
    {
        var light=palette.Light;
        var ink=(Color)ColorConverter.ConvertFromString("#"+(light?Light:Dark));
        SolidColorBrush Brush(Color c){var b=new SolidColorBrush(c); b.Freeze(); return b;}
        SolidColorBrush Tint(double factor)=>Brush(SidebarPalette.Mix(palette.Background,ink,factor));
        return new(Brush(ink),Tint(light?.105:.15),Tint(light?.16:.22),Tint(.76),
            Brush(light?Colors.White:Color.FromRgb(18,20,23)),Tint(light?.88:.83));
    }
}

internal sealed record GroupPaint(Brush Ink,Brush Band,Brush Hover,Brush Guide,Brush OnInk,Brush Marker);

public partial class MainWindow
{
    private readonly Dictionary<string,string> _groupColors=new(StringComparer.Ordinal);
    private readonly Dictionary<string,string> _defaults=new(StringComparer.Ordinal);
    private static readonly string[] CustomOrder=["blue","orange","purple","pink","green","red","yellow","cyan"];
    private string? _editingSection;

    private void RestoreColors(Preferences pref)
    {
        if(pref.SectionColors!=null)
            foreach(var (id,color) in pref.SectionColors)
                if(id!="" && GroupSwatch.Find(color)!=null) _groupColors[id]=color;
        if(pref.AutoColors!=null)
            foreach(var (id,color) in pref.AutoColors)
                if(id.StartsWith("custom:",StringComparison.Ordinal) && CustomOrder.Contains(color)) _defaults[id]=color;
    }
    private string DefaultColor(string id)
    {
        if(id=="")return "gray";
        if(id=="projects")return "cyan";
        if(id=="pinned")return "yellow";
        if(_defaults.TryGetValue(id,out var previous))return previous;
        var used=_sections.Values.Select(s=>s.ColorKey).ToHashSet(StringComparer.Ordinal);
        string key=CustomOrder.FirstOrDefault(k=>!used.Contains(k) && !_defaults.ContainsValue(k))
            ?? CustomOrder.FirstOrDefault(k=>!used.Contains(k)) ?? CustomOrder[_defaults.Count%CustomOrder.Length];
        return _defaults[id]=key;
    }
    private void PaintSection(SectionView view)
    {
        if (_palette==null)return;
        var key=_groupColors.GetValueOrDefault(view.Id)??DefaultColor(view.Id);
        var swatch=GroupSwatch.Find(key)??GroupSwatch.Choices[0];
        view.SetPaint(swatch.Key,swatch.Paint(_palette));
    }

    private void SectionRightClick(object sender,MouseButtonEventArgs e)
    {
        if (sender is FrameworkElement { DataContext:CollectionViewGroup {Name:SectionView section}} element)
        {
            DisplayColors(section,element);
            e.Handled=true;
        }
    }
    internal void DisplayColors(SectionView section,FrameworkElement anchor)
    {
        if(section.Id=="" || _palette==null)return;
        var origin=anchor.TranslatePoint(new Point(),Frame);
        _editingSection=section.Id;
        PickerLabel.Text=section.Label;
        Swatches.Children.Clear();
        foreach(var swatch in GroupSwatch.Choices)
        {
            var paint=swatch.Paint(_palette);
            var option=new Button
            {
                Style=(Style)FindResource("ColorChoice"),Tag=swatch.Key,ToolTip=swatch.Label,
                Foreground=paint.OnInk,Background=paint.Ink,
                Content=swatch.Key==section.ColorKey?"✓":""
            };
            System.Windows.Automation.AutomationProperties.SetName(option,swatch.Label+(swatch.Key==section.ColorKey?"，当前颜色":""));
            option.Click+=PickColor;
            Swatches.Children.Add(option);
        }
        ColorLayer.Visibility=Visibility.Visible;
        ColorCard.Margin=new Thickness(0);
        ColorCard.Measure(new Size(300,210));
        var h=ColorCard.DesiredSize.Height;
        var y=origin.Y+anchor.ActualHeight+4;
        if(y+h>Frame.ActualHeight-7)y=origin.Y-h-4;
        ColorCard.Margin=new Thickness(8,Math.Clamp(y,7,Math.Max(7,Frame.ActualHeight-h-7)),0,0);
        if(!_test) Swatches.Children.OfType<Button>().FirstOrDefault(b=>Equals(b.Tag,section.ColorKey))?.Focus();
    }
    private void PickColor(object sender,RoutedEventArgs e)
    {
        if(_editingSection is { } id && _sections.TryGetValue(id,out var section) && sender is Button b)
        {
            if (b==UseDefault) _groupColors.Remove(id);
            else if(b.Tag is string color && GroupSwatch.Find(color)!=null) _groupColors[id]=color;
            PaintSection(section);
            Persist();
        }
        HideColors();
    }
    private void HideColors()
    {
        _editingSection=null;
        ColorLayer.Visibility=Visibility.Collapsed;
    }
    private void ColorBackdrop(object sender,MouseButtonEventArgs e)
    {
        if(ReferenceEquals(e.OriginalSource,ColorLayer)){HideColors();e.Handled=true;}
    }
    private void ColorClose(object s,RoutedEventArgs e)=>HideColors();
}
