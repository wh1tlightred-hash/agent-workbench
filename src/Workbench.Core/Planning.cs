using System.Text.Json;

namespace Workbench.Core;

public static class Planning
{
    public static string Prompt(Team team) => """
        请根据目标和验收条件，为现有团队安排工作。只使用下列成员名。
        只返回 JSON 对象，不要代码块。格式示例
        {"tasks":[{"owner":"成员名","title":"任务标题","instruction":"具体交付要求","depends":[]}]}
        生成 1 到 10 项任务，尽可能并行。depends 只填前面任务的序号（从 1 开始）。
        平台会自动添加复核和最终汇总。不要在任务分配中包含私有资料。
        团队成员
        """ + "\n" + Wire.Write(team.Members.Select(m => new { m.Name, m.Role }));

    public static string Expand(Goal g, string output)
    {
        var raw = output.Trim();
        if (raw.StartsWith("\u0060\u0060\u0060") && raw.EndsWith("\u0060\u0060\u0060") && raw.Contains('\n'))
            raw = raw[(raw.IndexOf('\n') + 1)..^3].Trim();
        Plan plan;
        try { plan = Wire.Read<Plan>(raw); }
        catch (JsonException) { throw new InvalidDataException("负责人没有返回规定的 JSON 计划，请检查模型设置并重试。"); }
        Wire.Check(plan.Tasks is { Length: >= 1 and <= 10 }, "计划须包含 1–10 个任务。");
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
        int remaining = 30000;
        foreach (var dep in job.Depends)
        {
            var previous = g.Jobs[dep - 1];
            // A result derived from restricted notes retains the same restriction through all handoffs.
            if (!actor.ReadBrief && g.Brief != "" && Tainted(g, previous))
                throw new InvalidDataException($"「{actor.Name}」无权接收含项目资料的上游成果。请调整权限后新建目标。");
            var text = $"#{dep} {previous.Title}（{previous.Owner}）\n{previous.Output}";
            if (text.Length > remaining)
                throw new InvalidDataException("上游成果超出单次上下文上限，请拆分目标。");
            remaining -= text.Length;
            selected.Add(text);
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

    private static bool Tainted(Goal g, Job j) =>
        g.Team.Get(j.Owner).ReadBrief || j.Depends.Any(id => Tainted(g, g.Jobs[id - 1]));
}
