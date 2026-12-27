using System.Text.Json;
using System.Text.Json.Serialization;

namespace Workbench.Core;

public static class Wire
{
    public static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.Create(System.Text.Unicode.UnicodeRanges.All),
        Converters = { new JsonStringEnumConverter(JsonNamingPolicy.CamelCase, false) }
    };

    public static T Read<T>(string value) => JsonSerializer.Deserialize<T>(value, Json)
        ?? throw new InvalidDataException("缺少必要数据。");
    public static string Write<T>(T value) => JsonSerializer.Serialize(value, Json);
    public static string Id() => Guid.NewGuid().ToString("N");
    public static void Check(bool condition, string reason)
    {
        if (!condition) throw new InvalidDataException(reason);
    }
}

public enum Provider { Demo, Codex, Claude, Api, WorkBuddy, DeepSeekHarness }
public enum Step { Plan, Work, Review, Summary, Chat, Revision }
public enum Phase { Queued, Running, Done, Failed, Stopped }
public record Member(string Name, string? Role, string Prompt, Provider Provider, string Model,
    bool ReadBrief, string Reviewer)
{
    public string Group { get; init; } = "";
    [JsonIgnore] public string Focus => string.IsNullOrWhiteSpace(Role) ? "自主分析" : Role;
}

public record Appearance(string Mode = "system", string Background = "#e3eaf4", int Tint = 35,
    string Accent = "#007aff", string Island = "follow")
{
    public void Validate()
    {
        static bool Color(string value) => value is { Length: 7 } && value[0] == '#' && value.Skip(1).All(Uri.IsHexDigit);
        Wire.Check(Mode is "light" or "dark" or "system" && Island is "light" or "dark" or "follow" &&
            Color(Background) && Color(Accent) &&
            Tint is >= 0 and <= 100, "请检查外观模式和颜色。");
    }
}

public record Team(string Name, string Lead, Member[] Members)
{
    public const int Capacity = 64;
    public int Parallelism { get; init; } = 2;
    public Member Get(string name) => Members.FirstOrDefault(x => x.Name == name)
        ?? throw new InvalidDataException($"找不到成员「{name}」。");

    public void Validate()
    {
        Wire.Check(!string.IsNullOrWhiteSpace(Name) && Name.Length <= 40, "请填写团队名称。");
        Wire.Check(Members.Length is >= 1 and <= Capacity, $"每支团队需要 1 到 {Capacity} 名成员。");
        Wire.Check(Parallelism is >= 1 and <= 8, "项目并发任务数须为 1–8。");
        Wire.Check(Members.Select(a => a.Name).Distinct(StringComparer.OrdinalIgnoreCase).Count() ==
            Members.Length, "成员名称不能重复。");
        Get(Lead);
        foreach (var m in Members)
        {
            Wire.Check(m.Group.Length <= 24 && m.Group == m.Group.Trim() && !m.Group.Any(char.IsControl),
                "小组名称限 24 字，首尾不能有空格。");
            Wire.Check(Enum.IsDefined(m.Provider), "未知的 Agent。");
            Wire.Check(m.Name.Length is > 0 and <= 20 && !m.Name.Any(c => char.IsWhiteSpace(c) || c == '@'),
                "成员名限 1–20 字，不能包含空格或 @。");
            Wire.Check(m.Role is not { Length: > 100 } && m.Prompt.Length <= 3000,
                "职责最多 100 字，提示词最多 3000 字。");
            Wire.Check(m.Model.Length <= 150 && !m.Model.StartsWith('-') && !m.Model.Any(char.IsControl),
                "模型名称无效。");
            Wire.Check(m.Provider != Provider.Api || !string.IsNullOrWhiteSpace(m.Model), "使用 API 时请指定模型。");
            if (m.Reviewer != "")
            {
                Wire.Check(m.Reviewer != m.Name, "不能把本人选为复核人。");
                Get(m.Reviewer);
            }
        }
    }

    public static Team Sample() => new("交付小组", "林岚", [
        new("林岚", "项目负责人", "拆解目标，识别依赖，汇总可验收的成果。", Provider.Demo, "", true, ""),
        new("陈屿", "方案设计", "分析范围，给出可执行的方案。", Provider.Demo, "", true, ""),
        new("苏禾", "风险分析", "识别风险与缺失证据，明确下一步。", Provider.Demo, "", true, "林岚")
    ]);
}

public sealed class Project
{
    public string Id { get; init; } = Wire.Id();
    public required string Name { get; set; }
    public required Team Team { get; set; }
    public Provider[] Allowed { get; set; } = [];
    public bool HasDshKey { get; set; }
    public string ApiBase { get; set; } = "https://api.openai.com/v1";
    public List<Goal> Goals { get; init; } = [];
    public Schedule Schedule { get; set; } = new();
}

public sealed class Goal
{
    public string Id { get; init; } = Wire.Id();
    public required string Title { get; init; }
    public required string Criteria { get; init; }
    public required string Brief { get; init; }
    public required Team Team { get; init; }
    public required string ApiBase { get; init; }
    // null delegates to the lead, "" targets everyone, any other value names a group.
    public string? Group { get; init; }
    public bool Paused { get; set; }
    public bool Accepted { get; set; }
    public List<DateQuestion> Questions { get; init; } = [];
    public List<Job> Jobs { get; init; } = [];
    [JsonIgnore] public Job? Result => Jobs.LastOrDefault(x => x.Step is Step.Summary or Step.Revision);

    internal Job Add(Step step, string owner, string title, string input, params int[] dependencies)
    {
        var job = new Job { Id = Jobs.Count + 1, Step = step, Owner = owner, Title = title,
            Input = input, Depends = dependencies };
        Jobs.Add(job);
        return job;
    }
}

public sealed class Job
{
    public int Id { get; init; }
    public required Step Step { get; init; }
    public required string Owner { get; init; }
    public required string Title { get; init; }
    public required string Input { get; init; }
    public int[] Depends { get; init; } = [];
    public Phase State { get; set; }
    public string Output { get; set; } = "";
    public string Error { get; set; } = "";
    public int Replaces { get; set; }
    public string Feedback { get; set; } = "";
    public int Attempt { get; set; }
    public DateTimeOffset Created { get; init; } = DateTimeOffset.UtcNow;
    public DateTimeOffset? Finished { get; set; }
}

public record Assignment(string Owner, string Title, string Instruction, int[] Depends);
public record Plan(Assignment[] Tasks);
public record Request(string Action, string? ProjectId = null, string? GoalId = null, int JobId = 0,
    string Text = "", string Criteria = "", string Brief = "", string Target = "",
    Team? Team = null, Provider[]? Allowed = null, string ApiBase = "", string Key = "",
    Appearance? Appearance = null, string? Group = null, Provider? Service = null, string Model = "",
    Milestone? Item = null, int Version = 0, int[]? Rows = null);
public record Connection(string Project, Provider Service, string Action, string Message, bool Success);
public record Reply(List<Project> Projects, string? Notice = null, string? Error = null,
    string? FocusProject = null, string? FocusGoal = null, bool KeySaved = false,
    Appearance? Appearance = null, Dictionary<Provider,bool>? Programs = null, bool Probed = false,
    bool CanInstall = false, Connection? Connection = null, string? Changed = null,
    ActionPreview? Preview = null);
