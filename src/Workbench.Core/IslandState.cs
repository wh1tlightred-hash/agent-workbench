namespace Workbench.Core;

public record IslandState(string? Project, string? Goal, string Headline, string Caption, string Status,
    int Running, int Review, int Failed, double Fraction)
{
    public static IslandState From(IEnumerable<Project> projects)
    {
        static bool HasIssue(Job j) => j.State is Phase.Failed or Phase.Stopped;
        static string StatusOf(Goal g)
        {
            if (g.Jobs.Any(HasIssue)) return "需处理";
            if (g.Questions.Any(q=>q.Decisions.Count==0)) return "待核对";
            if (g.Jobs.Any(j => j.State == Phase.Running)) return "执行中";
            if (!g.Accepted && g.Result?.State == Phase.Done) return "待验收";
            if (g.Accepted) return "已验收";
            return g.Paused ? "已暂停" : "待执行";
        }

        var list = projects.SelectMany(p => p.Goals.Select(g => new { p, g })).ToArray();
        if (list.Length == 0)
            return new(null,null,"Agent Workbench","点击开始团队协作","就绪",0,0,0,0);
        var first = list.OrderBy(x => StatusOf(x.g) switch
        {
            "需处理" => 0, "待核对" => 1, "执行中" => 2, "待验收" => 3, "已暂停" => 4, "待执行" => 5, _ => 6
        }).ThenByDescending(x => x.g.Jobs.LastOrDefault()?.Created).First();
        var g = first.g;
        var jobs = list.SelectMany(x => x.g.Jobs).ToArray();
        int running = jobs.Count(j => j.State == Phase.Running);
        int review = list.Count(x => !x.g.Accepted && x.g.Result?.State == Phase.Done &&
            x.g.Questions.All(q=>q.Decisions.Count>0));
        int failed = jobs.Count(HasIssue)+list.Sum(x=>x.g.Questions.Count(q=>q.Decisions.Count==0));
        var steps = g.Jobs.Where(j => j.Step != Step.Chat).ToArray();
        int done = steps.Count(j => j.State == Phase.Done);
        var focus = g.Jobs.FirstOrDefault(HasIssue) ?? g.Jobs.FirstOrDefault(j => j.State == Phase.Running);
        string caption = $"{done}/{steps.Length} 步  ·  {focus?.Owner ?? first.p.Name}";
        if (focus != null) caption += focus.Step == Step.Chat ? "  ·  对话" : "  ·  " + focus.Title;
        if (StatusOf(g)=="待核对")caption=g.Questions.First(q=>q.Decisions.Count==0).Topic+"  ·  点击核对资料";
        return new(first.p.Id, g.Id, g.Title.ReplaceLineEndings(" "), caption, StatusOf(g),
            running,review,failed,(double)done / Math.Max(1, steps.Length));
    }
}
