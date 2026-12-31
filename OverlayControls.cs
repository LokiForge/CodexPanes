using System.Windows;
using System.Windows.Controls;
using System.Windows.Shell;

namespace CodexPanes;

public partial class MainWindow
{
    private void Persist()
    {
        if (_test || !_ready) return;
        if (!_overlay.Attached && !_pair.Attached && WindowState == WindowState.Normal && ActualWidth>=360)
            _freeWidth=ActualWidth;
        new Preferences(_light, _freeWidth, _preferred, _oldest, _useOverlay, PanelWidth.Value,
                        TopGap.Value, BottomGap.Value, FoldOnChat.IsChecked==true, _themeMode, _folds,
                        _groupColors,_defaults).Save();
    }

    private void ShowSurface(UIElement view)
    {
        if(_editingSection!=null)HideColors();
        foreach(var element in new UIElement[]{Layout, Options, Mini})
            element.Visibility=element==view ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Back()=>ShowSurface(_overlay.Compact?Mini:Layout);
    private void ModeClick(object sender,RoutedEventArgs args)
    {
        var active=_overlay.Attached?Floating:_pair.Attached?Pair:Free;
        foreach(Button b in new[]{Floating,Pair,Free})
        {
            b.SetResourceReference(BackgroundProperty, b==active?"Selected":"LeftPane");
            b.SetResourceReference(ForegroundProperty, b==active?"Strong":"Sub");
        }
        ShowSurface(Options);
        Done.Focus();
    }
    private void DoneClick(object sender,RoutedEventArgs args){Back();Persist();}
    private void ApplyBounds()=>_overlay.SetBounds(PanelWidth.Value,TopGap.Value,BottomGap.Value);
    private void OverlayChange(object sender,RoutedPropertyChangedEventArgs<double> args)
    {
        if(_ready) ApplyBounds();
    }
    private void ResetOverlay(object s,RoutedEventArgs e)
    {
        PanelWidth.Value=440;TopGap.Value=150;BottomGap.Value=88;_preferred=168;FitColumns();
    }
    private void OverlayChanged()
    {
        if(_closed)return;
        bool attached=_overlay.Attached;
        if(!attached) ConfigureWindow(false);
        Title=!attached?"Codex Panes":_overlay.Compact?"Codex Panes · 已收起":"Codex Panes · 浮层";
        Frame.BorderThickness=new Thickness(_overlay.Compact?0:1);
        Mini.ToolTip="展开项目与会话 · 右键切换为独立窗口";
        Minimize.ToolTip=attached?"收起为小按钮 (Esc)":"最小化";
        Back();
        if(!_overlay.Compact)
        {
            FitColumns();
            if(IsLoaded && !_needsAccount && !_test) _=Refresh();
        }
    }
    private void ConfigureWindow(bool attach)
    {
        MinWidth=attach?OverlayHost.TabWidth:360;MinHeight=attach?OverlayHost.TabHeight:360;
        ResizeMode=attach?ResizeMode.NoResize:ResizeMode.CanResizeWithGrip;
        var chrome=WindowChrome.GetWindowChrome(this);
        if(chrome!=null)
        {
            if(chrome.IsFrozen){chrome=(WindowChrome)chrome.Clone();WindowChrome.SetWindowChrome(this,chrome);}
            chrome.ResizeBorderThickness=new Thickness(attach?0:5);
        }
    }
    private void StartOverlay()
    {
        if(_test || _closed || _overlay.Attached)return;
        if(_pair.Attached) _pair.Restore();
        Notice.Visibility=Visibility.Collapsed;
        if(WindowState!=WindowState.Normal)WindowState=WindowState.Normal;
        if(ActualWidth>=360) _freeWidth=ActualWidth;
        ConfigureWindow(true);
        ApplyBounds();
        if(!_overlay.Attach(this,out var error))
        {
            ConfigureWindow(false);
            NoticeMessage(error+" 可点顶栏齿轮重新选择浮层。");
        }
    }
    internal void PrepareMockOverlay(nint mock)
    {
        if(!_test)throw new InvalidOperationException();
        ConfigureWindow(true);
        ApplyBounds();
        if(!_overlay.AttachTo(this,mock,out var error)) throw new InvalidOperationException(error);
    }
    private void FloatingClick(object s,RoutedEventArgs e)
    {
        Back();
        _useOverlay=true;
        StartOverlay();
        Persist();
    }
    private void FreeClick(object s,RoutedEventArgs e)
    {
        Back();
        _useOverlay=false;
        if(_overlay.Attached)_overlay.Detach();
        if(_pair.Attached)_pair.Restore();
        Notice.Visibility=Visibility.Collapsed;
        Persist();
    }
    private void MiniClick(object s,RoutedEventArgs e)
    {
        if(_overlay.Attached)_overlay.SetCompact(false);
        else Back();
        if(_overlay.Compact) Mini.ToolTip="请先拉宽 Codex 窗口，或右键切换为独立窗口";
    }
    private void MiniRight(object s,System.Windows.Input.MouseButtonEventArgs e){FreeClick(s,e);e.Handled=true;}
}
