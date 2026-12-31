using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json;

namespace CodexPanes;

public sealed record ProjectSection(string Id, string Name, bool Collapsed = false);

internal static class SidebarOrder
{
    private const string Project = "codex:project:";
    internal static readonly ProjectSection General = new("projects", "项目");

    private static JsonElement Parse(string? json)
    {
        if (string.IsNullOrEmpty(json)) return default;
        try { using var doc = JsonDocument.Parse(json); return doc.RootElement.Clone(); }
        catch (JsonException) { return default; }
    }
    private static JsonElement Field(JsonElement obj, string key) =>
        obj.ValueKind==JsonValueKind.Object && obj.TryGetProperty(key,out var v) ? v : default;
    private static IEnumerable<string> Strings(JsonElement array)
    {
        if(array.ValueKind!=JsonValueKind.Array) yield break;
        foreach (var item in array.EnumerateArray())
            if(item.ValueKind==JsonValueKind.String && item.GetString() is {Length:>0} value) yield return value;
    }

    // The root project table and the desktop sidebar are independently ordered.
    // Resolve the signed-in account's scope before reading its pins and sections.
    internal static List<string> Read(string[][] rows,string? account) =>
        ReadWithSections(rows, account).Entries.Select(entry => entry.Key).ToList();

    internal static (List<(string Key, ProjectSection Section)> Entries, ProjectSection Default)
        ReadWithSections(string[][] rows, string? account)
    {
        JsonElement Get(string? scope,string key) =>
            Parse(rows.FirstOrDefault(r=>r[0]==scope && r[1]==key)?[2]);
        string? scope=null;
        JsonElement config=default;
        if(!string.IsNullOrWhiteSpace(account))
        {
            foreach(var row in rows.Where(r=>r[1]=="sidebar-custom-sections-v3"))
            {
                var entry=Field(Parse(row[2]),account);
                if(entry.ValueKind!=JsonValueKind.Object) continue;
                config=entry;
                scope=row[0];
                break;
            }
        }
        var collapsed = Strings(Field(config, "collapsedSectionIds")).ToHashSet(StringComparer.Ordinal);
        var general = General with { Collapsed = collapsed.Contains(General.Id) };
        var pins = new ProjectSection("pinned", "已置顶", collapsed.Contains("pinned"));
        var order = new List<(string Key, ProjectSection Section)>();
        var seen=new HashSet<string>(StringComparer.Ordinal);
        void Add(string id, ProjectSection section)
        {
            if (id.Length > 0 && seen.Add(id)) order.Add((id, section));
        }
        void AddKeys(JsonElement keys, ProjectSection section)
        {
            foreach(var item in Strings(keys))
                if(item.StartsWith(Project,StringComparison.Ordinal)) Add(item[Project.Length..], section);
        }

        var pinned=Get(scope,"unified-sidebar-pinned-order-v1");
        if(pinned.ValueKind==JsonValueKind.Array) AddKeys(pinned, pins);
        else foreach(var key in Strings(Get("global","pinned-project-ids"))) Add(key, pins);

        var sections=Field(config,"sections");
        var items=new Dictionary<string,JsonElement>(StringComparer.Ordinal);
        if(sections.ValueKind==JsonValueKind.Array)
            foreach(var section in sections.EnumerateArray())
            {
                var id=Field(section,"id");
                if(id.ValueKind==JsonValueKind.String && id.GetString() is {Length:>0} key)
                    items.TryAdd(key,section);
            }
        void AddSection(string key, JsonElement section)
        {
            var name = Field(section, "name");
            string? label = name.ValueKind == JsonValueKind.String ? name.GetString()?.Trim() : null;
            string id = "custom:" + key;
            var group = new ProjectSection(id, string.IsNullOrEmpty(label) ? "自定义分区" : label,
                collapsed.Contains(id) || collapsed.Contains(key));
            AddKeys(Field(section, "itemKeys"), group);
        }
        foreach(var id in Strings(Field(config,"sectionOrder")))
        {
            string key=id.StartsWith("custom:",StringComparison.Ordinal)?id[7..]:id;
            if(items.Remove(key,out var section)) AddSection(key, section);
        }
        foreach(var pair in items) AddSection(pair.Key, pair.Value);
        AddKeys(Get(scope,"unified-sidebar-project-order-v1"), general);
        foreach(var key in Strings(Get("global","project-order"))) Add(key, general);
        return (order, general);
    }
}
