using System.ComponentModel;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Threading;

namespace CodexPanes;

internal sealed record Folder(string Path, string Name, int Count, SectionView Section)
{
    public string Hint => Name+" · "+Count+" 条会话"+(Path.Length>0 ? Environment.NewLine+Path : "");
    public string NewHint => "在「"+Name+"」中新建会话";
    public override string ToString() => Name;
}

internal sealed record Conversation(string Id, string Title, string Project, DateTime Time, string Day,SectionView Section)
{
    public string Clock => Time.ToString("HH:mm");
    public Visibility Header => Day.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    public string Hint => Title + Environment.NewLine + Project + "  ·  " + Time.ToString("yyyy-MM-dd HH:mm");
    public override string ToString() => Hint;
}

public partial class MainWindow : Window
{
    private readonly WindowPair _pair = new();
    private readonly OverlayHost _overlay = new();
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromSeconds(8) };
    private readonly Dictionary<string,Folder> _folders = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string,double> _offsets = new();
    private CatalogSnapshot _data = new([],[]);
    private readonly DesktopTheme _desktopTheme = new();
    private readonly DispatcherTimer _themeTimer = new() {Interval=TimeSpan.FromSeconds(2)};
    private string _themeMode="auto";
    private SidebarPalette? _palette;
    private readonly bool _test;
    private readonly Action<string> _launch;
    private bool _light, _oldest, _busy, _closed, _sync, _localAll, _needsAccount;
    private DateTime _day = DateTime.Today;
    private string? _currentPath, _selected;
    private double _preferred, _freeWidth, _beforeSearch;
    private bool _useOverlay, _ready;
    private int _renderVersion;

    public MainWindow() : this(false, Navigation.Open) { }
    internal MainWindow(bool test, Action<string> launch)
    {
        _test = test;
        _launch = launch;
        InitializeComponent();
        var pref = test ? new Preferences() : Preferences.Read();
        RestoreColors(pref);
        if(pref.SectionFolds!=null)
            foreach(var (id,folded) in pref.SectionFolds)_folds[id]=folded;
        var desktop = SystemParameters.WorkArea;
        Width = Math.Clamp(pref.Width, MinWidth, Math.Max(MinWidth,Math.Min(900,desktop.Width - 30)));
        Height = Math.Clamp(desktop.Height - 32, MinHeight, 960);
        Top = desktop.Top + Math.Max(0,(desktop.Height - Height) / 2);
        Left = desktop.Left + 14;
        _preferred = Math.Clamp(pref.FolderWidth,118,480);
        _freeWidth=Width;
        _useOverlay=pref.UseOverlay;
        PanelWidth.Value=Math.Clamp(pref.PanelWidth,344,650);
        TopGap.Value=Math.Clamp(pref.TopGap,48,350);
        BottomGap.Value=Math.Clamp(pref.BottomGap,72,260);
        FoldOnChat.IsChecked=pref.FoldOnChat;
        _oldest = pref.OldFirst;
        SizeChanged += (_,_) => FitColumns();
        _light=pref.Light;
        _themeMode=pref.ThemeMode is "light" or "dark"?pref.ThemeMode:"auto";
        SyncTheme();
        SetSort();
        _ready=true;
        _overlay.Changed+=OverlayChanged;
        ApplyBounds();
        if (!_test)
        {
            _timer.Tick += async (_,_) =>
            {
                if (_pair.Attached) _pair.CheckAttached();
                if (WindowState != WindowState.Minimized && !_needsAccount && !_overlay.Compact && IsVisible) await Refresh();
            };
            _themeTimer.Tick += (_,_) => { if(!_closed && IsVisible) SyncTheme(); };
            Loaded += async (_,_) => {
                if(_useOverlay) StartOverlay();
                _themeTimer.Start();
                _timer.Start();
                await Refresh();
            };
            Activated += async (_,_) => { if (IsLoaded && !_needsAccount) await Refresh(); };
        }
    }

    public void BringBack()
    {
        if (_closed) return;
        if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal;
        if (_overlay.Compact) _overlay.SetCompact(false);
        else if (_useOverlay && !_overlay.Attached && !_pair.Attached) StartOverlay();
        Activate();
    }

    private void SyncTheme()
    {
        var settings = _test ? new ThemeSettings("dark") : _desktopTheme.Read();
        bool system = _themeMode=="auto" && settings.Mode is "system" or "auto";
        var next = settings.Resolve(_themeMode,system ? DesktopTheme.SystemLight(_light) : _light);
        if(_palette==next)return;
        _palette=next;
        _light=next.Light;
        foreach(var (key,color) in next.Brushes())
        {
            var brush=new SolidColorBrush(color);
            brush.Freeze();
            Resources[key]=brush;
        }
        foreach(var view in _sections.Values) PaintSection(view);
        if(_editingSection!=null) HideColors();
        MarkTheme();
    }
    private void MarkTheme()
    {
        foreach(var option in new[]{AutoTheme,LightTheme,DarkTheme})
        {
            bool active=(string)option.Tag==_themeMode;
            option.SetResourceReference(BackgroundProperty,active?"Selected":"Field");
            option.SetResourceReference(ForegroundProperty,active?"Strong":"Sub");
            option.FontWeight=active?FontWeights.SemiBold:FontWeights.Normal;
        }
    }

    private void FitColumns()
    {
        if (ActualWidth < 340) return;
        LeftColumn.Width = new GridLength(Math.Clamp(_preferred, 118, Math.Max(118,ActualWidth - MiddleColumn.MinWidth - 4)));
        MiddleColumn.Width = new GridLength(1,GridUnitType.Star);
    }

    private static ScrollViewer? Scroll(DependencyObject? element)
    {
        if (element is ScrollViewer view) return view;
        if (element == null) return null;
        for(int i=0;i<VisualTreeHelper.GetChildrenCount(element);i++)
            if (Scroll(VisualTreeHelper.GetChild(element,i)) is { } viewer) return viewer;
        return null;
    }

    private void ShowScrollHint(object sender,ScrollChangedEventArgs e)
    {
        if(e.VerticalChange==0 || sender is not ScrollViewer view || !ReferenceEquals(view,e.OriginalSource) ||
           view.Template.FindName("PART_VerticalScrollBar",view) is not ScrollBar bar) return;
        var flash=new DoubleAnimationUsingKeyFrames { FillBehavior=FillBehavior.Stop };
        flash.KeyFrames.Add(new DiscreteDoubleKeyFrame(1,TimeSpan.Zero));
        flash.KeyFrames.Add(new DiscreteDoubleKeyFrame(1,TimeSpan.FromMilliseconds(550)));
        flash.KeyFrames.Add(new LinearDoubleKeyFrame(view.IsMouseOver?1:0,TimeSpan.FromMilliseconds(820)));
        bar.BeginAnimation(OpacityProperty,flash);
    }

    private async Task Refresh(bool manual=false)
    {
        if (_busy || _closed || _test) return;
        _busy=true;
        try
        {
            var result = await Task.Run(()=>SessionCatalog.Read(_localAll));
            if (_closed) return;
            var changed = _needsAccount || !_data.Projects.SequenceEqual(result.Projects)
                || !_data.Chats.SequenceEqual(result.Chats) || DateTime.Today != _day;
            _day=DateTime.Today;
            _needsAccount=false;
            LocalAll.Visibility=Visibility.Collapsed;
            if (changed || manual || _data.Chats.Count == 0) ApplyCatalog(result);
            if (Status.Text == "读取失败") Filter(false);
            Status.ToolTip = "最近刷新 " + DateTime.Now.ToString("HH:mm:ss") + " · 每 8 秒同步";
        }
        catch (AccountChoiceRequiredException)
        {
            _needsAccount=true;
            ApplyCatalog(new([],[]));
            ShowEmpty("无法确认当前账号。可退出后在 Codex 里选择 Codex Panes 的启动技能，或仅本次查看本机各账号和旧记录的会话标题。");
            LocalAll.Visibility=Visibility.Visible;
            Status.Text="等待选择";
        }
        catch (Exception ex)
        {
            string message=ex is IOException ? ex.Message : "暂时无法读取本地索引，请打开 Codex 后再点刷新。";
            Status.Text="读取失败";
            Status.ToolTip=message;
            if (_data.Chats.Count==0) ShowEmpty(message);
            else NoticeMessage("刷新失败，保留上次的列表。请按 F5 重试。");
        }
        finally { _busy=false; }
    }

    internal void ApplyCatalog(CatalogSnapshot snapshot)
    {
        _sync=true;
        double offset=Scroll(Projects)?.VerticalOffset??0;
        _data=snapshot;
        _folders.Clear();
        _sections.Clear();
        var counts=snapshot.Chats.GroupBy(t=>t.ProjectPath,StringComparer.OrdinalIgnoreCase)
            .ToDictionary(g=>g.Key,g=>g.Count(),StringComparer.OrdinalIgnoreCase);
        foreach(var p in snapshot.Projects)
        {
            _folders[p.Path]=new Folder(p.Path,p.Name,counts.GetValueOrDefault(p.Path),GetSection(p));
        }
        if (_currentPath!=null && !_folders.ContainsKey(_currentPath)) _currentPath=null;
        if (_selected!=null && !snapshot.Chats.Any(c=>c.Id==_selected)) _selected=null;
        AllCount.Text=snapshot.Chats.Count.ToString();
        SizeAllButton();
        BindSections();
        Projects.SelectedItem=_currentPath==null?null:_folders[_currentPath];
        Scroll(Projects)?.ScrollToVerticalOffset(offset);
        _sync=false;
        Filter(false);
    }

    private void ShowEmpty(string message)
    {
        Empty.Text=message;
        Placeholder.Visibility=Visibility.Visible;
    }
    private void Filter(bool reset, double? position=null)
    {
        var offset=position??(reset?0:Scroll(Chats)?.VerticalOffset??0);
        string keyword=Search.Text.Trim();
        HighlightSections();
        var list=new List<Conversation>();
        DateTime last=default;
        foreach(var c in _oldest?_data.Chats.Reverse():_data.Chats)
        {
            if (_currentPath!=null && c.ProjectPath!=_currentPath) continue;
            if (!_folders.TryGetValue(c.ProjectPath,out var folder)) continue;
            if (_selectedSection!=null && folder.Section.Id!=_selectedSection)continue;
            if (keyword.Length>0 && !c.Title.Contains(keyword,StringComparison.OrdinalIgnoreCase) &&
                !folder.Name.Contains(keyword,StringComparison.OrdinalIgnoreCase)) continue;
            var when=DateTimeOffset.FromUnixTimeSeconds(c.UpdatedAt).LocalDateTime;
            string header=when.Date==last?"":when.Date==_day?"今天":when.Date==_day.AddDays(-1)?"昨天":
                when.Year==_day.Year?when.ToString("M 月 d 日"):when.ToString("yyyy 年 M 月 d 日");
            last=when.Date;
            list.Add(new(c.Id,c.Title.ReplaceLineEndings(" "),folder.Name,when,header,folder.Section));
        }
        Chats.ItemsSource=list;
        Chats.SelectedItem=list.FirstOrDefault(r=>r.Id==_selected);
        Status.Text=(_localAll?"全部 · ":"")+list.Count+" 条会话";
        if (_needsAccount) {Status.Text="等待选择";return;}
        if (list.Count==0) ShowEmpty(keyword!=""?"没有匹配的会话":_currentPath!=null?"此项目还没有本地会话":"暂无本地会话");
        else Placeholder.Visibility=Visibility.Collapsed;
        var version=++_renderVersion;
        Dispatcher.BeginInvoke(DispatcherPriority.Loaded,new Action(()=>
        {
            if(version==_renderVersion) Scroll(Chats)?.ScrollToVerticalOffset(offset);
        }));
    }

    private void Choose(string? path,string? section=null)
    {
        _offsets[FilterKey]=Search.Text.Length==0 ? Scroll(Chats)?.VerticalOffset??0 : _beforeSearch;
        _currentPath=path;
        _selectedSection=section;
        _sync=true;
        if (path==null) Projects.SelectedItem=null;
        CloseSearch(false);
        _sync=false;
        Filter(true,_offsets.GetValueOrDefault(FilterKey));
    }
    private void ProjectWidthChanged(object sender,SizeChangedEventArgs e)
    {
        if(e.WidthChanged) ((ListBox)sender).Tag=e.NewSize.Width<136 ? "compact" : "normal";
    }
    private void HeaderResized(object sender,SizeChangedEventArgs e)=>SizeAllButton();
    private void SizeAllButton()
    {
        if(AllCount==null || SearchBorder==null)return;
        var room=ChatHeader.ActualWidth;
        var countSpace=8+AllCount.Text.Length*8;
        AllCount.Visibility=room>=200+countSpace ? Visibility.Visible : Visibility.Collapsed;
    }
    private void ShowSearchClick(object sender,RoutedEventArgs e)=>ShowSearch();
    private void ShowSearch()
    {
        if(_overlay.Compact) _overlay.SetCompact(false);
        if(_overlay.Compact) return;
        Back();
        if(SearchBorder.Visibility!=Visibility.Visible)
        {
            _beforeSearch=Scroll(Chats)?.VerticalOffset??0;
            Toolbar.Visibility=Visibility.Collapsed;
            SearchBorder.Visibility=Visibility.Visible;
            ChatHeader.UpdateLayout();
        }
        Search.Focus();
        Search.SelectAll();
    }
    private void CloseSearch(bool returnFocus)
    {
        if(SearchBorder.Visibility!=Visibility.Visible)return;
        Search.Clear();
        SearchBorder.Visibility=Visibility.Collapsed;
        Toolbar.Visibility=Visibility.Visible;
        if(returnFocus) OpenSearch.Focus();
    }
    private void OnSearch(object sender,TextChangedEventArgs e)
    {
        if (Prompt==null || Chats==null) return;
        var hasText=Search.Text.Length>0;
        Prompt.Visibility=hasText?Visibility.Collapsed:Visibility.Visible;
        if (!_sync && Status!=null && Projects!=null) Filter(true,hasText?0:_beforeSearch);
    }
    private void SearchFocus(object sender, KeyboardFocusChangedEventArgs e) =>
        SearchBorder.SetResourceReference(Border.BorderBrushProperty,Search.IsKeyboardFocusWithin?"Accent":"Line");
    private void ClearClick(object s,RoutedEventArgs e)=>CloseSearch(true);
    private void AllClick(object s,RoutedEventArgs e)=>Choose(null);
    private void ProjectChanged(object s,SelectionChangedEventArgs e)
    {
        if (!_sync && Projects.SelectedItem is Folder folder) Choose(folder.Path);
    }

    internal void Open(Conversation row)
    {
        try
        {
            _launch(Navigation.Existing(row.Id));
            _selected=row.Id;
            Chats.SelectedItem=row;
            if(FoldOnChat.IsChecked==true && _overlay.Attached) _overlay.SetCompact(true);
        }
        catch(Exception) {NoticeMessage("没有成功唤起会话，请确认系统已关联 codex:// 链接。");}
    }
    private string? _pressedId;
    internal Conversation? HitThread(Point position)
    {
        for(var n = Chats.InputHitTest(position) as DependencyObject; n is Visual && n!=Chats; n=VisualTreeHelper.GetParent(n))
            if(n is Border {Tag:"Thread",DataContext:Conversation row}) return row;
        return null;
    }
    private void ThreadDown(object s,MouseButtonEventArgs e)
    {
        _pressedId=HitThread(e.GetPosition(Chats))?.Id;
        if (_pressedId==null && e.OriginalSource is TextBlock) e.Handled=true;
    }
    private void ThreadClick(object s,MouseButtonEventArgs e)
    {
        var row=HitThread(e.GetPosition(Chats));
        if(row!=null && row.Id==_pressedId) Open(row);
        _pressedId=null;
    }
    private void ThreadKey(object s,KeyEventArgs e)
    {
        if(e.Key==Key.Enter && Chats.SelectedItem is Conversation c) { Open(c);e.Handled=true; }
    }
    private void NewClick(object s,RoutedEventArgs e)
    {
        e.Handled=true;
        if(s is Button { DataContext:Folder folder }) NewInProject(folder);
    }
    private void NewInProject(Folder folder)
    {
        if(string.IsNullOrWhiteSpace(folder.Path))return;
        try
        {
            _launch(Navigation.Create(folder.Path));
            if(FoldOnChat.IsChecked==true && _overlay.Attached) _overlay.SetCompact(true);
        }
        catch(ArgumentException ex) {NoticeMessage(ex.Message);}
        catch(Exception) {NoticeMessage("无法打开新会话，请确认已安装 Codex 桌面版。");}
    }
    private void OnKeyDown(object s,KeyEventArgs e)
    {
        if(_editingSection!=null)
        {
            if(e.Key==Key.Escape){ HideColors();e.Handled=true; }
            return;
        }
        if((e.Key==Key.Apps || (e.Key==Key.F10 && Keyboard.Modifiers==ModifierKeys.Shift)) &&
           Keyboard.FocusedElement is Button {DataContext:System.Windows.Data.CollectionViewGroup { Name:SectionView section }} button)
        {
            DisplayColors(section,button);
            e.Handled=true;
            return;
        }
        if(e.Key==Key.N && Keyboard.Modifiers==ModifierKeys.Control &&
           Projects.IsKeyboardFocusWithin && Projects.SelectedItem is Folder selected) NewInProject(selected);
        else if (e.Key==Key.Escape && Options.IsVisible) Back();
        else if ((e.Key==Key.K || e.Key==Key.F) && Keyboard.Modifiers==ModifierKeys.Control) ShowSearch();
        else if(e.Key==Key.Escape && SearchBorder.Visibility==Visibility.Visible && !_overlay.Compact) CloseSearch(true);
        else if(e.Key==Key.Escape && _overlay.Attached) _overlay.SetCompact(!_overlay.Compact);
        else if(e.Key==Key.F5) _=Refresh(true);
        else if(e.Key==Key.Enter && Search.IsKeyboardFocused && Chats.Items.Count>0) Open((Conversation)Chats.Items[0]);
        else return;
        e.Handled=true;
    }
    private void NoticeMessage(string text){NoticeText.Text=text;Notice.Visibility=Visibility.Visible;}
    private void DismissClick(object s,RoutedEventArgs e)=>Notice.Visibility=Visibility.Collapsed;
    private void ChangeTheme(object s,RoutedEventArgs e)
    {
        if(s is not Button {Tag:string mode} || mode is not ("auto" or "dark" or "light"))return;
        _themeMode=mode;SyncTheme();MarkTheme();Persist();
    }
    private void SetSort()
    {
        SortLabel.Text=_oldest?"最早更新优先":"最近更新优先";
        Sort.ToolTip=_oldest?"当前为最早优先，点击改为最近优先":"当前为最近优先，点击改为最早优先";
        SortGlyph.RenderTransformOrigin=new Point(0.5,0.5);
        SortGlyph.RenderTransform=new ScaleTransform(1,_oldest?-1:1);
    }
    private void SortClick(object s,RoutedEventArgs e){_oldest=!_oldest;SetSort();_offsets.Clear();Filter(true);}
    private async void RefreshClick(object s,RoutedEventArgs e)
    {
        await Refresh(true);
        if(!_closed && Options.IsVisible && !_needsAccount && Status.Text!="读取失败")
            Status.Text="已刷新 · "+Chats.Items.Count+" 条会话";
    }
    private async void LocalAllClick(object s,RoutedEventArgs e){_localAll=true;await Refresh(true);}
    private void ResetWidth(object s,MouseButtonEventArgs e){_preferred=168;FitColumns();}
    private void SplitDone(object s,DragCompletedEventArgs e){_preferred=LeftColumn.ActualWidth;FitColumns();}
    private void PairClick(object s,RoutedEventArgs e)
    {
        if(_test) return;
        Back();
        if(_overlay.Attached) _overlay.Detach();
        _useOverlay=false;
        if(_pair.Attach(this,out string error))
        {
            NoticeMessage("如原侧栏仍显示，请在右侧 Codex 窗口按 Ctrl+B 收起。");
        }
        else NoticeMessage(error);
        Persist();
    }
    private void MinimizeClick(object s,RoutedEventArgs e)
    {
        if(_overlay.Attached) _overlay.SetCompact(true);
        else WindowState=WindowState.Minimized;
    }
    private void CloseClick(object s,RoutedEventArgs e)=>Close();
    private void DragFreeSpace(object s,MouseButtonEventArgs e)
    {
        if(ReferenceEquals(s,e.OriginalSource))DragHeader(s,e);
    }
    private void DragHeader(object s,MouseButtonEventArgs e)
    {
        if(_overlay.Attached || e.ChangedButton!=MouseButton.Left || e.ButtonState!=MouseButtonState.Pressed)return;
        if(e.ClickCount==2) WindowState=WindowState==WindowState.Maximized?WindowState.Normal:WindowState.Maximized;
        else DragMove();
    }
    private void OnStateChanged(object? s,EventArgs e)
    {
        Frame.Margin=WindowState==WindowState.Maximized?new Thickness(7):new Thickness(0);
    }
    private void OnClosing(object? s,CancelEventArgs e)
    {
        if (_test) return;
        _closed=true;_timer.Stop();_themeTimer.Stop();
        Persist();
        _overlay.Changed-=OverlayChanged;
        if(_overlay.Attached) _overlay.Detach();
        _pair.Restore();
    }
}
