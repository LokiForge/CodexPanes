using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;
using System.Windows.Interop;

namespace CodexPanes;

// Offscreen rendering uses synthetic data only. No navigation requests leave this process.
internal static class Checks
{
    public static int Run(string output)
    {
        Directory.CreateDirectory(output);
        using var report = new StreamWriter(Path.Combine(output,"check.txt")) { AutoFlush=true };
        try
        {
            string link="";
            var window=new MainWindow(true, s=>link=s);
            var names=new[]{"Codex 工具箱","商城后台","个人博客","数据看板","自动化脚本","移动端应用","设计系统","文档中心","API 服务","临时工作区","实验室"};
            var topics=new[]{"调整会话列表布局","修复订单筛选条件丢失","首页文章卡片样式","Windows 端美化插件","周报数据导出为 Excel","整理下载文件夹","登录页适配小屏幕","库存预警规则调整","统一按钮与图标间距","补充本地运行说明","切换项目时保留滚动位置","分页接口返回值设计","比较两个项目的目录结构","测试本地全文检索"};
            var indexes=new[]{0,1,2,0,3,4,5,1,6,7,0,8,9,10};
            var custom=new ProjectSection("custom:work","开发项目");
            var extra=new ProjectSection("custom:short","临时");
            var roots=names.Select((n,i)=>new ProjectRow(Directory.CreateDirectory(Path.Combine(output,"示例项目 + "+i)).FullName,n,i<6?custom:i==6?extra:SidebarOrder.General)).ToArray();
            var sample=Enumerable.Range(0,24).Select(i=>new ChatRow(Guid.NewGuid().ToString(),
                i<topics.Length?topics[i]:"示例会话 "+i, roots[i<indexes.Length?indexes[i]:i%11].Path,
                new DateTimeOffset(DateTime.Today.AddHours(16).AddMinutes(42).AddDays(-(i/5)).AddMinutes(-82*(i%5))).ToUnixTimeSeconds())).ToArray();
            var snapshot=new CatalogSnapshot(roots,sample);
            window.ApplyCatalog(snapshot);
            window.Chats.SelectedIndex=0;
            var element=window.Frame;
            void Draw(int w,int h,string name)
            {
                var size=new Size(w,h);
                element.Measure(size);element.Arrange(new Rect(size));element.UpdateLayout();
                window.Dispatcher.Invoke(()=>{},DispatcherPriority.ContextIdle);
                element.UpdateLayout();
                var bitmap=new RenderTargetBitmap(w,h,96,96,PixelFormats.Pbgra32);
                bitmap.Render(element);
                var encoder=new PngBitmapEncoder();
                encoder.Frames.Add(BitmapFrame.Create(bitmap));
                using var file=File.Create(Path.Combine(output,name+".png"));
                encoder.Save(file);
            }
            void Assert(bool pass,string name)
            {
                if(!pass) throw new InvalidOperationException(name);
                report.WriteLine("PASS "+name);
            }
            static void Click(Button b)=>b.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            CheckColors(window,output,Assert);
            Draw(504,800,"example");
            bool AllReleased()=>window.All.Template.FindName("ActionSurface",window.All) is Border
                { Background:SolidColorBrush { Color.A:0 } } && !window.All.IsPressed;
            Assert(AllReleased() && !Descendants(window.All).OfType<System.Windows.Shapes.Path>().Any() &&
                window.AllCount.Text=="24" && window.AllCount.Visibility==Visibility.Visible,"plain All button with count and no icon");
            Assert(window.SearchBorder.Visibility==Visibility.Collapsed && window.Toolbar.Children.Count==3 &&
                window.Toolbar.Children.Cast<UIElement>().SequenceEqual(new UIElement[]{window.OpenSearch,window.Mode,window.Minimize}),
                "search, settings and minimize only in top bar");
            Assert(window.Chats.ActualHeight>740 && window.Projects.ActualHeight>700,"both lists reclaim footer space");
            Assert(window.ChatHeader.IsAncestorOf(window.All) && !window.Projects.IsAncestorOf(window.All) &&
                window.All.TranslatePoint(new Point(),window.Frame).X>window.LeftColumn.ActualWidth &&
                window.All.TranslatePoint(new Point(window.All.ActualWidth,0),window.ChatHeader).X<=window.Toolbar.TranslatePoint(new Point(),window.ChatHeader).X,
                "all chats in session header next to tools");
            Click(window.OpenSearch);
            Draw(440,540,"search");
            Assert(window.SearchBorder.Visibility==Visibility.Visible && window.Toolbar.Visibility==Visibility.Collapsed,"expand search in place");
            Assert(window.All.ActualWidth>0 && window.All.Visibility==Visibility.Visible &&
                window.SearchBorder.TranslatePoint(new Point(),window.ChatHeader).X>window.All.ActualWidth,"All remains available during search");
            Click(window.Clear);
            Assert(window.SearchBorder.Visibility==Visibility.Collapsed && window.Toolbar.Visibility==Visibility.Visible,"close empty search");
            Click(window.Mode);
            Draw(440,570,"layout-options");
            Assert(window.Options.Visibility==Visibility.Visible && window.Options.IsAncestorOf(window.Sort) &&
                window.Options.IsAncestorOf(window.RefreshList) && window.Options.IsAncestorOf(window.Status),"secondary actions in gear settings");
            Click(window.Done);
            Assert(window.FindName("Usage")==null && window.FindName("Settings")==null && window.FindName("UsagePage")==null,"native account menu only");
            Assert(window.FindName("ListTitle")==null && Grid.GetRow(window.All)==0,"no title bar");
            Assert(window.Mode.Content is Viewbox && window.FindName("PairLabel")==null,"gear icon only");
            string[][] settings = [
                ["ignored","sidebar-custom-sections-v3","""{"other":{"sections":[]}}"""],
                ["ignored","unified-sidebar-project-order-v1","""["codex:project:foreign"]"""],
                ["active","sidebar-custom-sections-v3","""{"test":{"sections":[{"id":"one","itemKeys":["codex:project:1","codex:project:3"]},{"id":"two","itemKeys":["codex:project:2","codex:thread:abc"]}],"sectionOrder":["custom:two","custom:one"]}}"""],
                ["active","unified-sidebar-pinned-order-v1","""["codex:project:3"]"""],
                ["active","unified-sidebar-project-order-v1","""["codex:project:1","codex:project:5","codex:project:4","codex:project:2"]"""],
                ["global","project-order","""["1","2","3","4","5","6"]"""]
            ];
            Assert(SidebarOrder.Read(settings,"test").SequenceEqual(new[]{"3","2","1","5","4","6"}),"scoped pins, section order, deduplication and fallback");
            Assert(SidebarOrder.Read(settings,null).SequenceEqual(new[]{"1","2","3","4","5","6"}),"no account-specific order when unscoped");
            Assert(window.Chats.Items.Count==24 && window.Projects.Items.Count==11,"default view");
            Draw(440,680,"section-start");
            Button GroupAction(string id,string tag)=>Descendants(window.Projects).OfType<Button>()
                .Single(b=>b.Tag as string==tag && b.DataContext is System.Windows.Data.CollectionViewGroup {Name:SectionView section} && section.Id==id);
            SectionView SectionFor(string id)=>(SectionView)((System.Windows.Data.CollectionViewGroup)GroupAction(id,"section-select").DataContext).Name;
            var firstSection=SectionFor(custom.Id);
            var autoKey=firstSection.ColorKey;
            Assert(autoKey=="blue" && SectionFor(extra.Id).ColorKey=="orange" && SectionFor("projects").ColorKey=="cyan","distinct automatic browser-style groups");
            var label=GroupAction(custom.Id,"section-select");
            window.DisplayColors(firstSection,label);
            Draw(440,680,"group-colors");
            Assert(window.Swatches.Children.Count==9 && window.ColorLayer.Visibility==Visibility.Visible,"nine section color choices");
            Click(window.Swatches.Children.OfType<Button>().Single(b=>Equals(b.Tag,"purple")));
            Assert(window.ColorLayer.Visibility==Visibility.Collapsed && firstSection.ColorKey=="purple" &&
                ((Conversation)window.Chats.Items[0]).Section==firstSection && SectionFor(extra.Id).ColorKey=="orange" &&
                window.Chats.Items.Count==24 && !firstSection.Folded, "same color for project and conversation, no change to filters");
            var darkInk=firstSection.Paint!.Ink;
            Click(window.LightTheme);
            Assert(firstSection.ColorKey=="purple" && !ReferenceEquals(firstSection.Paint!.Ink,darkInk),"chosen color follows light theme");
            Click(window.AutoTheme);
            window.ApplyCatalog(snapshot);
            window.UpdateLayout();
            Assert(SectionFor(custom.Id).ColorKey=="purple","manual choice survives live catalog refresh");
            window.DisplayColors(SectionFor(custom.Id),GroupAction(custom.Id,"section-select"));
            Click(window.UseDefault);
            Assert(SectionFor(custom.Id).ColorKey==autoKey,"restore original color");
            Click(GroupAction(custom.Id,"section-select"));
            Draw(440,650,"section-selected");
            int inCustom=sample.Count(c=>roots.Take(6).Any(r=>r.Path==c.ProjectPath));
            Assert(window.Chats.Items.Count==inCustom && window.Projects.SelectedItem==null,"filter chats across section projects");
            Click(GroupAction(custom.Id,"section-fold"));
            Draw(440,600,"section-folded");
            var groupView=(SectionView)((System.Windows.Data.CollectionViewGroup)GroupAction(custom.Id,"section-select").DataContext).Name;
            Assert(groupView.Folded && groupView.Highlighted && window.Chats.Items.Count==inCustom,"collapse keeps section selection");
            Click(window.All);
            Assert(window.Chats.Items.Count==24,"all includes collapsed projects");
            Assert(AllReleased(),"no persistent All selection background after resetting group filter");
            var renamed=roots.Select(r=>r.Section==custom?r with {Section=custom with {Name="新名称"}}:r).ToArray();
            window.ApplyCatalog(new(renamed,sample));
            window.UpdateLayout();
            var refreshed=(SectionView)((System.Windows.Data.CollectionViewGroup)GroupAction(custom.Id,"section-select").DataContext).Name;
            Assert(refreshed.Label=="新名称" && refreshed.Folded,"fold retained across rename and refresh");
            Click(GroupAction(custom.Id,"section-fold"));
            Click(GroupAction("projects","section-select"));
            int extraCount=sample.Count(c=>c.ProjectPath==roots[6].Path);
            Assert(window.Chats.Items.Count==sample.Length-inCustom-extraCount,"remaining project group");
            Click(GroupAction(extra.Id,"section-select"));
            Assert(window.Chats.Items.Count==extraCount,"single-project custom group");
            window.ApplyCatalog(snapshot);
            Click(window.All);
            for(int i=0;i<roots.Length;i++)
            {
                window.Projects.SelectedIndex=i;
                if(window.Chats.Items.Count!=sample.Count(c=>c.ProjectPath==roots[i].Path) ||
                    !window.Chats.Items.Cast<Conversation>().All(c=>c.Project==names[i] && c.Clock.Length==5))
                    throw new InvalidOperationException("project filter or timestamp");
            }
            Assert(link=="","all project filters, no automatic navigation");
            Click(window.All);
            var first=(Conversation)window.Chats.Items[0];
            window.Open(first);
            Assert(link==Navigation.Existing(sample[0].Id),"dispatch to selected thread");
            Click(window.OpenSearch);
            window.Search.Text="Excel";
            Assert(window.Chats.Items.Count==1,"search");
            Click(window.Clear);
            Assert(window.SearchBorder.Visibility==Visibility.Collapsed && window.Chats.Items.Count==24 && window.Search.Text=="","close search clears filter");
            Click(window.Sort);
            Assert(window.Chats.Items.Count==24 && ((Conversation)window.Chats.Items[0]).Id==sample.Last().Id,"reset and order");
            Click(window.Sort);
            window.Projects.SelectedIndex=1;
            window.UpdateLayout();
            var prior=window.Projects.SelectedItem;
            var priorCount=window.Chats.Items.Count;
            var buttons=Descendants(window.Projects).OfType<Button>().Where(b=>Equals(b.Tag,"project-new")).ToList();
            Assert(buttons.Count==roots.Length && buttons.All(b=>b.DataContext is Folder),"all project rows include a new chat action");
            foreach (var button in buttons)
            {
                var target=(Folder)button.DataContext;
                link="";
                Click(button);
                if(link!="codex://threads/new?path="+Uri.EscapeDataString(target.Path))
                    throw new InvalidOperationException("row action opened incorrect directory");
            }
            Assert(ReferenceEquals(prior,window.Projects.SelectedItem) && window.Chats.Items.Count==priorCount,"all row actions use their own folder and preserve filter");
            Click(window.All);
            var folder=Path.Combine(output,"目录 + & 1");
            Directory.CreateDirectory(folder);
            Assert(Navigation.Create(folder)=="codex://threads/new?path="+Uri.EscapeDataString(folder),"encoded path");
            Assert(Navigation.Existing(sample[0].Id)=="codex://threads/"+sample[0].Id,"existing conversation");
            bool refused=false;
            try{Navigation.Existing("bad?id=q");}catch(ArgumentException){refused=true;}
            Assert(refused,"invalid ID rejected");
            Click(window.LightTheme);window.Projects.SelectedIndex=0;
            window.LeftColumn.Width=new GridLength(130);
            Draw(360,500,"narrow");
            Assert(window.Chats.Items.Count==4,"narrow/light mode");
            Assert(window.All.ActualWidth>=40 && window.All.TranslatePoint(new Point(window.All.ActualWidth,0),window.ChatHeader).X<=window.Toolbar.TranslatePoint(new Point(),window.ChatHeader).X,"compact all chats button fits narrow toolbar");
            Assert(GroupAction(custom.Id,"section-fold").TranslatePoint(new Point(),window.Frame).X<GroupAction(custom.Id,"section-select").TranslatePoint(new Point(),window.Frame).X,
                "group chevron is to left of group name");
            Click(window.OpenSearch);
            window.Search.Text="Excel";
            Click(window.All);
            Assert(window.SearchBorder.Visibility==Visibility.Collapsed && window.Chats.Items.Count==24,"all projects closes search");
            Assert(AllReleased(),"no persistent All selection background after clearing search");
            CheckOwnedWindow(snapshot, Assert);
            report.WriteLine("Store host recognized (read-only): "+WindowPair.CanFindHost());
            try
            {
                var real=SessionCatalog.Read();
                report.WriteLine("Local project section sizes="+string.Join(",",real.Projects.Where(p=>p.Path!="").GroupBy(p=>p.Section?.Id).Select(g=>g.Count())));
                Assert(real.Chats.All(c=>real.Projects.Any(p=>p.Path==c.ProjectPath) &&
                    Navigation.Existing(c.Id).StartsWith("codex://threads/",StringComparison.Ordinal)),"catalog IDs and project membership");
                report.WriteLine($"Local main conversations={real.Chats.Count}, project roots={real.Projects.Count(p=>p.Path!="")}");
            }
            catch(AccountChoiceRequiredException){report.WriteLine("Account chooser required");}
            catch(IOException){report.WriteLine("No compatible local index");}
            return 0;
        }
        catch(Exception e){report.WriteLine(e);return 1;}
    }

    private static IEnumerable<DependencyObject> Descendants(DependencyObject root)
    {
        for(int i=0;i<VisualTreeHelper.GetChildrenCount(root);i++)
        {
            var child=VisualTreeHelper.GetChild(root,i);
            yield return child;
            foreach (var node in Descendants(child)) yield return node;
        }
    }

    private static void CheckColors(MainWindow window,string output, Action<bool,string> verify)
    {
        var file = Path.Combine(output,"theme-fixture.toml");
        File.WriteAllText(file,"""
            [desktop]
            appearanceTheme = "dark"
            [desktop.appearanceDarkChromeTheme]
            surface = "#111111"
            ink = "#fcfcfc"
            [desktop.appearanceDarkChromeTheme.semanticColors]
            ink = "#000000"
            """);
        var reader=new DesktopTheme(file);
        var dark=reader.Read().Resolve("auto",true);
        var colors=dark.Brushes().ToDictionary(x=>x.Key,x=>x.Value);
        verify(!dark.Light && colors["LeftPane"]==Color.FromRgb(16,16,16) && colors["Mid"]==colors["LeftPane"] &&
            colors["Selected"]==Color.FromRgb(35,35,35) && colors["Ink"]==Color.FromRgb(205,205,205),"native dark surface and selected colors");
        File.WriteAllText(file,"[desktop]\nappearanceTheme='light'\n[desktop.appearanceLightChromeTheme]\nsurface='#EFF1F5'\nink='#4C4F69'");
        var light=reader.Read().Resolve("auto",false);
        verify(light.Light && light.Foreground==Color.FromRgb(76,79,105) && light.Background.R>215,"re-read changed app colors");
        File.WriteAllText(file,"[desktop]\nappearanceTheme='system'");
        verify(reader.Read().Resolve("auto",true).Light && !reader.Read().Resolve("auto",false).Light,"follow OS only in system mode");
        var original=window.Chats.SelectedItem;
        void ClickTheme(Button b)=>b.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
        ClickTheme(window.LightTheme);
        verify(((SolidColorBrush)window.Resources["Mid"]).Color.R>230,"manual light override");
        ClickTheme(window.AutoTheme);
        verify(((SolidColorBrush)window.Resources["Mid"]).Color==dark.Background && ReferenceEquals(original,window.Chats.SelectedItem),"switch back without changing chat");
    }

    // Use only invisible fixtures, never attach this test to the real desktop client.
    private static void CheckOwnedWindow(CatalogSnapshot snapshot, Action<bool,string> verify)
    {
        Application.Current.ShutdownMode=ShutdownMode.OnExplicitShutdown;
        var work=SystemParameters.WorkArea;
        if(work.Width<690 || work.Height<560) return;
        var owner=new Window { Title="Mock host",Width=Math.Min(920,work.Width-10),Height=Math.Min(780,work.Height-10),
            Left=work.Left,Top=work.Top,Opacity=0,ShowActivated=false,ShowInTaskbar=false,
            WindowStyle=WindowStyle.None,ResizeMode=ResizeMode.NoResize,IsHitTestVisible=false };
        string? result=null;
        var pane=new MainWindow(true,uri=>result=uri){ Opacity=0,ShowActivated=false,IsHitTestVisible=false };
        try
        {
            owner.Show();
            pane.Show();
            pane.ApplyCatalog(snapshot);
            verify(!pane.ShowInTaskbar,"no independent taskbar button on launch");
            var key=new WindowInteropHelper(owner).Handle;
            pane.PrepareMockOverlay(key);
            pane.UpdateLayout();
            verify(pane.Layout.IsVisible && pane.Title.Contains("浮层") && Math.Abs(pane.ActualWidth-440)<2,"owned overlay WPF layout");
            verify(!pane.ShowInTaskbar && new WindowInteropHelper(pane).Owner==key,"overlay remains owned without a taskbar button");
            var scroll=Descendants(pane.Chats).OfType<ScrollViewer>().First();
            var bar=Descendants(scroll).OfType<System.Windows.Controls.Primitives.ScrollBar>().First();
            var handle=Descendants(bar).OfType<Border>().First(b=>b.Name=="Handle");
            verify(bar.ActualWidth>=8 && handle.Width<3 && bar.Opacity==0,
                "thin idle scrollbar with a larger drag target");
            scroll.ScrollToVerticalOffset(54);
            pane.UpdateLayout();
            verify(scroll.VerticalOffset>0 && Descendants(pane.Projects).OfType<ScrollViewer>().First().VerticalOffset==0,
                "scrolling chats leaves the project list in place");
            scroll.ScrollToTop();
            pane.UpdateLayout();
            var band=Descendants(pane.Projects).OfType<Border>().First(x=>x.Name=="GroupBand");
            var rightClick=new System.Windows.Input.MouseButtonEventArgs(System.Windows.Input.Mouse.PrimaryDevice,0,System.Windows.Input.MouseButton.Right)
                { RoutedEvent=UIElement.PreviewMouseRightButtonUpEvent };
            band.RaiseEvent(rightClick);
            pane.UpdateLayout();
            verify(rightClick.Handled && pane.ColorLayer.IsVisible && pane.ColorCard.ActualWidth<=pane.Frame.ActualWidth,"right-click header opens palette");
            pane.UseDefault.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            verify(pane.FoldOnChat.IsChecked==false,"automatic collapse off by default");
            pane.OpenSearch.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            pane.Search.Text="Excel";
            var escape=new System.Windows.Input.KeyEventArgs(System.Windows.Input.Keyboard.PrimaryDevice,
                PresentationSource.FromVisual(pane)!,0,System.Windows.Input.Key.Escape)
                { RoutedEvent=System.Windows.Input.Keyboard.PreviewKeyDownEvent };
            pane.Search.RaiseEvent(escape);
            verify(escape.Handled && pane.Toolbar.IsVisible && !pane.SearchBorder.IsVisible && pane.Chats.Items.Count==24 &&
                !pane.Mini.IsVisible,"Escape clears query without collapsing the overlay");
            bool stayedOpen=true;
            foreach (int i in new[]{0,1,3,1,0})
            {
                var target=(Conversation)pane.Chats.Items[i];
                pane.Open(target);
                pane.UpdateLayout();
                stayedOpen &= pane.Layout.IsVisible && !pane.Mini.IsVisible && Math.Abs(pane.ActualWidth-440)<2 &&
                    result==Navigation.Existing(snapshot.Chats[i].Id) && ReferenceEquals(pane.Chats.SelectedItem,target);
            }
            verify(stayedOpen,"five consecutive chat switches keep both columns expanded");
            var create=Descendants(pane.Projects).OfType<Button>().First(b=>Equals(b.Tag,"project-new"));
            create.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            pane.UpdateLayout();
            verify(pane.Layout.IsVisible && !pane.Mini.IsVisible && result==Navigation.Create(((Folder)create.DataContext).Path),"new chat keeps both columns expanded");
            pane.FoldOnChat.IsChecked=true;
            pane.Open((Conversation)pane.Chats.Items[0]);
            pane.UpdateLayout();
            verify(pane.Mini.IsVisible && !pane.Layout.IsVisible && Math.Abs(pane.ActualWidth-38)<2 && Math.Abs(pane.ActualHeight-58)<2 &&
                   result==Navigation.Existing(snapshot.Chats[0].Id),"opt-in collapse after selected chat");
            verify(!pane.ShowInTaskbar,"edge tab without taskbar button");
            var hostMiddle=owner.PointToScreen(new Point(0,owner.ActualHeight/2));
            var miniMiddle=pane.PointToScreen(new Point(0,pane.ActualHeight/2));
            verify(Math.Abs(hostMiddle.Y-miniMiddle.Y)<3 && Math.Abs(hostMiddle.X-miniMiddle.X)<3,$"left edge, vertical center: host={hostMiddle}, panel={miniMiddle}");
            pane.TopGap.Value=230;pane.BottomGap.Value=110;
            pane.UpdateLayout();
            verify(Math.Abs(pane.PointToScreen(new Point(0,pane.ActualHeight/2)).Y-miniMiddle.Y)<2,"tab unaffected by expanded margins");
            pane.TopGap.Value=150;pane.BottomGap.Value=88;
            pane.FoldOnChat.IsChecked=false;
            pane.Mini.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            pane.UpdateLayout();
            verify(pane.Layout.IsVisible && pane.ActualWidth>340,"expand from compact button");
            pane.Mode.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            pane.PanelWidth.Value=384;
            pane.UpdateLayout();
            verify(pane.Options.IsVisible && Math.Abs(pane.ActualWidth-384)<2,"live width change");
            pane.Done.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            pane.Minimize.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            verify(pane.Mini.IsVisible && result==Navigation.Existing(snapshot.Chats[0].Id),"manual collapse without navigation");
            pane.Mini.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            pane.Free.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            verify(pane.Layout.IsVisible && pane.Title=="Codex Panes" && pane.MinWidth==360,"release overlay");
            verify(!pane.ShowInTaskbar,"detached window without taskbar button");
        }
        finally { pane.Close();owner.Close(); }
    }
}
