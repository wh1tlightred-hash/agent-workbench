using System.Text.Json;
using System.Text.Json.Serialization;

namespace Workbench.Core;

public static class Wire
{
    public static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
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

public enum Provider { Demo, Codex, Claude, Api }
public enum Step { Plan, Work, Review, Summary, Chat, Revision }
public enum Phase { Queued, Running, Done, Failed, Stopped }
public record Member(string Name, string Role, string Prompt, Provider Provider, string Model,
    bool ReadBrief, string Reviewer);

public record Team(string Name, string Lead, Member[] Members)
{
    public Member Get(string name) => Members.FirstOrDefault(x => x.Name == name)
        ?? throw new InvalidDataException($"找不到成员「{name}」。");

    public void Validate()
    {
        Wire.Check(!string.IsNullOrWhiteSpace(Name) && Name.Length <= 40, "请填写团队名称。");
        Wire.Check(Members.Length is >= 1 and <= 12, "每支团队需要 1 到 12 名成员。");
        Wire.Check(Members.Select(a => a.Name).Distinct(StringComparer.OrdinalIgnoreCase).Count() ==
            Members.Length, "成员名称不能重复。");
        Get(Lead);
        foreach (var m in Members)
        {
            Wire.Check(m.Name.Length is > 0 and <= 20 && !m.Name.Any(c => char.IsWhiteSpace(c) || c == '@'),
                "成员名限 1–20 字，不能包含空格或 @。");
            Wire.Check(!string.IsNullOrWhiteSpace(m.Role) && m.Role.Length <= 100 && m.Prompt.Length <= 3000,
                "请填写职责，提示词最多 3000 字。");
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
    public string ApiBase { get; set; } = "https://api.openai.com/v1";
    public List<Goal> Goals { get; init; } = [];
}

public sealed class Goal
{
    public string Id { get; init; } = Wire.Id();
    public required string Title { get; init; }
    public required string Criteria { get; init; }
    public required string Brief { get; init; }
    public required Team Team { get; init; }
    public required string ApiBase { get; init; }
    public bool Paused { get; set; }
    public bool Accepted { get; set; }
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
    public int Attempt { get; set; }
    public DateTimeOffset Created { get; init; } = DateTimeOffset.UtcNow;
    public DateTimeOffset? Finished { get; set; }
}

public record Assignment(string Owner, string Title, string Instruction, int[] Depends);
public record Plan(Assignment[] Tasks);
public record Request(string Action, string? ProjectId = null, string? GoalId = null, int JobId = 0,
    string Text = "", string Criteria = "", string Brief = "", string Target = "",
    Team? Team = null, Provider[]? Allowed = null, string ApiBase = "", string Key = "");
public record Reply(List<Project> Projects, string? Notice = null, string? Error = null,
    string? FocusProject = null, string? FocusGoal = null, bool KeySaved = false);
