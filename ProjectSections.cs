using System.ComponentModel;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Data;

namespace CodexPanes;

internal sealed class SectionView(string id,string label,bool folded) : INotifyPropertyChanged
{
    public string Id {get;} = id;
    public string Label {get;} = label;
    public string Hint => "查看「"+Label+"」分区的全部会话 · 右键更改颜色";
    public string FoldHint => (Folded?"展开":"折叠")+"「"+Label+"」";
    public bool Folded {get;private set;} = folded;
    public bool Highlighted {get;private set;}
    public string ColorKey {get;private set;}="";
    public GroupPaint? Paint {get;private set;}
    public void SetPaint(string key, GroupPaint paint)
    {
        ColorKey=key;
        Paint=paint;
        PropertyChanged?.Invoke(this,new(nameof(Paint)));
    }
    public event PropertyChangedEventHandler? PropertyChanged;

    public void Highlight(bool value)
    {
        if (Highlighted==value) return;
        Highlighted=value;
        PropertyChanged?.Invoke(this,new(nameof(Highlighted)));
    }
    public void Toggle()
    {
        Folded=!Folded;
        PropertyChanged?.Invoke(this,new(nameof(Folded)));
        PropertyChanged?.Invoke(this,new(nameof(FoldHint)));
    }
}

public partial class MainWindow
{
    private readonly Dictionary<string,SectionView> _sections=new();
    private readonly Dictionary<string,bool> _folds=new();
    private string? _selectedSection;
    private string FilterKey=>_currentPath??(_selectedSection==null?"*":"section:"+_selectedSection);

    private SectionView GetSection(ProjectRow project)
    {
        var section=project.Section;
        string id=project.Path.Length==0?"":section?.Id??"projects";
        if(!_sections.TryGetValue(id,out var view))
        {
            var collapsed=id!="" && _folds.GetValueOrDefault(id,section?.Collapsed??false);
            view=new(id,section?.Name??"项目",collapsed);
            PaintSection(view);
            _sections[id]=view;
        }
        return view;
    }
    private void BindSections()
    {
        if(_selectedSection!=null && !_sections.ContainsKey(_selectedSection)) _selectedSection=null;
        var view=new ListCollectionView(_folders.Values.ToList());
        view.GroupDescriptions.Add(new PropertyGroupDescription(nameof(Folder.Section)));
        Projects.ItemsSource=view;
    }
    private void HighlightSections()
    {
        var selectedParent=_currentPath!=null?_folders[_currentPath].Section.Id:null;
        foreach(var view in _sections.Values)
            view.Highlight(view.Id==_selectedSection || view.Folded && selectedParent==view.Id);
    }
    private void ToggleSection(object sender,RoutedEventArgs e)
    {
        if(sender is not Button {DataContext:CollectionViewGroup {Name:SectionView section}} || section.Id=="")return;
        section.Toggle();
        _folds[section.Id]=section.Folded;
        HighlightSections();
        Persist();
        e.Handled=true;
    }
    private void SelectSection(object sender,RoutedEventArgs e)
    {
        if(sender is not Button {DataContext:CollectionViewGroup {Name:SectionView section}} || section.Id=="")return;
        Choose(null,section.Id);
        e.Handled=true;
    }
}
