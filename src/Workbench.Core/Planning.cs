using System.Text.Json;

namespace Workbench.Core;

public static class Planning
{
    public static string Prompt(Team team) => """
        请根据目标和验收条件，为现有团队安排工作。只使用下列成员名。
        只返回 JSON 对象，不要代码块。格式示例
        {"tasks":[{"owner":"成员名","title":"任务标题","instruction":"具体交付要求","depends":[]}]}
        按需生成 1 到 64 项任务，尽可能并行。depends 只填前面任务的序号（从 1 开始）。
        平台会自动添加复核和最终汇总。不要在任务分配中包含私有资料。
        成员未指定职责时，可根据目标安排合适分工。
        团队成员
        """ + "\n" + Wire.Write(team.Members.Select(m => new { m.Name, m.Role, m.Group }));

    public static string Expand(Goal g, string output)
    {
        var raw = output.Trim();
        if (raw.StartsWith("\u0060\u0060\u0060") && raw.EndsWith("\u0060\u0060\u0060") && raw.Contains('\n'))
            raw = raw[(raw.IndexOf('\n') + 1)..^3].Trim();
        Plan plan;
        try { plan = Wire.Read<Plan>(raw); }
        catch (JsonException) { throw new InvalidDataException("负责人没有返回规定的 JSON 计划，请检查模型设置并重试。"); }
        return Assign(g, plan);
    }

    internal static string Assign(Goal g, Plan plan)
    {
        Wire.Check(plan.Tasks is { Length: >= 1 and <= Team.Capacity }, "计划须包含 1–64 个任务。");
        // Validate every assignment before changing the queue. A forward reference would allow a cycle.
        for (int i = 0; i < plan.Tasks.Length; i++)
        {
            var a = plan.Tasks[i];
            if (a == null || string.IsNullOrWhiteSpace(a.Title) || a.Title.Length > 120 ||
                string.IsNullOrWhiteSpace(a.Instruction) || a.Instruction.Length > 4000 ||
                a.Depends == null || a.Depends.Any(d => d <= 0 || d > i))
                throw new InvalidDataException($"第 {i+1} 项任务的内容或依赖无效。");
            g.Team.Get(a.Owner);
        }

        var final = new List<int>();
        foreach (var a in plan.Tasks)
        {
            var j = g.Add(Step.Work, a.Owner, a.Title, a.Instruction,
                a.Depends.Distinct().Select(i => final[i - 1]).ToArray());
            var reviewer = g.Team.Get(a.Owner).Reviewer;
            if (reviewer != "")
                j = g.Add(Step.Review, reviewer, $"复核 · {a.Title}", "对照验收标准核查上游成果，给出修正后的完整结果及待确认问题。", j.Id);
            final.Add(j.Id);
        }
        g.Add(Step.Summary, g.Team.Lead, "汇总交付成果", "结合成员交付物，按验收条件汇总最终成果。列明依据、缺项和下一步。", final.ToArray());
        return $"已安排 {plan.Tasks.Length} 项工作，全部完成后由{g.Team.Lead}汇总。";
    }

    public static string Input(Goal g, Job job, Member actor)
    {
        var selected = new List<string>();
        const int budget = 30000;
        var visited = new HashSet<int>();
        foreach (var dep in job.Depends)
        {
            var previous = g.Jobs[dep - 1];
            // A result derived from restricted notes retains the same restriction through all handoffs.
            if (!actor.ReadBrief && g.Brief != "" && Tainted(g, previous, visited))
                throw new InvalidDataException($"「{actor.Name}」无权接收含项目资料的上游成果。请调整权限后新建目标。");
            var title = previous.Step == Step.Chat ? previous.Input : previous.Title;
            var text = $"#{dep} {title}（{previous.Owner}）\n{previous.Output}";
            selected.Add(text);
        }
        // Allocate the remaining space across long answers after keeping short answers intact.
        var remaining = budget;
        var count = selected.Count;
        foreach (var index in Enumerable.Range(0, count).OrderBy(i => selected[i].Length))
        {
            int limit = remaining / count--;
            if (selected[index].Length > limit)
            {
                const string suffix = "\n[节选，完整内容见原任务]";
                int end = limit - suffix.Length;
                if (char.IsHighSurrogate(selected[index][end-1])) end--;
                selected[index] = selected[index][..end] + suffix;
            }
            remaining -= selected[index].Length;
        }
        return Wire.Write(new
        {
            goal = g.Title, acceptance = g.Criteria,
            request = job.Step == Step.Plan ? Prompt(g.Team) : job.Input +
                (job.Step is Step.Summary or Step.Revision ? "\n" + Deliverables.Format : "\n引用资料请标注 [S编号]。"),
            references = actor.ReadBrief && job.Step != Step.Plan ? g.Brief : "",
            deliveries = selected
        });
    }

    private static bool Tainted(Goal g, Job j, HashSet<int> visited)
    {
        var todo = new Stack<Job>();
        todo.Push(j);
        while (todo.TryPop(out var current))
        {
            if (!visited.Add(current.Id)) continue;
            if (g.Team.Get(current.Owner).ReadBrief) return true;
            foreach (int id in current.Depends) todo.Push(g.Jobs[id - 1]);
        }
        return false;
    }
}
