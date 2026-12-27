using System.Globalization;
using System.Text.RegularExpressions;
using static Workbench.Core.Wire;

namespace Workbench.Core;

public enum MilestoneState { Todo, Active, Blocked, Done }

public record Milestone(int Id = 0, string Name = "", string Owner = "", string Due = "",
    MilestoneState State = MilestoneState.Todo, string Evidence = "", string Blocker = "",
    int[]? Depends = null, string GoalId = "", int SourceJob = 0, int SourceRow = 0, bool Recheck = false)
{
    public int[] Depends { get; init; } = Depends ?? [];
}

public record Change(int Id, string Description, DateTimeOffset At);
public record ActionPreview(string GoalId, int JobId, List<string[]> Rows, int[] Imported);

public sealed record Schedule
{
    public int Version { get; init; }
    public int NextId { get; init; } = 1;
    public List<Milestone> Items { get; init; } = [];
    public List<Change> History { get; init; } = [];

    public static ActionPreview Preview(Project project, string? goalId, int jobId)
    {
        var goal = project.Goals.FirstOrDefault(g => g.Id == goalId);
        if (goal?.Result is not { State:Phase.Done } job || job.Id != jobId)
            throw new InvalidDataException("成果版本已改变，请打开最新成果。");
        var rows = Deliverables.PlanRows(job.Output);
        Check(rows.Count <= 500, "超过 500 项，请拆分目标。");
        var imported = project.Schedule.Items.Where(m => m.GoalId == goalId && m.SourceJob == jobId)
            .Select(m => m.SourceRow).ToArray();
        return new(goal.Id, jobId, rows, imported);
    }

    public static Schedule Apply(Project p, Request req)
    {
        var current = p.Schedule;
        Check(req.Version == current.Version, "计划已更新，请重新打开后再试。");
        // Prepare a new snapshot. A failed edit or a partial selection never mutates the active plan.
        var items = current.Items.ToList();
        int next = current.NextId;
        var history = current.History.ToList();
        void Log(int id, string message) => history.Add(new(id,message,DateTimeOffset.UtcNow));

        if (req.Action == "importPlan")
        {
            var preview = Preview(p, req.GoalId, req.JobId);
            Check(req.Rows is { Length: > 0 and <= 500 }, "请勾选需要加入计划的行动项。");
            var map = items.Where(m=>m.GoalId==preview.GoalId && m.SourceJob==preview.JobId)
                .ToDictionary(m=>m.SourceRow,m=>m.Id);
            foreach (int row in req.Rows!)
                Check(row>0 && row<=preview.Rows.Count && map.TryAdd(row,next++), "存在无效或重复导入的行。");
            foreach (int row in req.Rows)
            {
                var cols = preview.Rows[row-1];
                var name = cols[0].Trim();
                var date = ParseDate(cols[2]);
                var dep = cols[4].Trim();
                var ids = new List<int>();
                if (dep is not ("" or "无" or "-" or "—" or "无依赖" or "待确认"))
                {
                    foreach (var part in Regex.Split(dep, @"[,，、\s]+"))
                    {
                        if (!int.TryParse(part.TrimStart('#'),out int n) || !map.TryGetValue(n,out int id))
                            throw new InvalidDataException($"第 {row} 行依赖「{part}」，请同时选中对应行。依赖需使用 #行号。");
                        ids.Add(id);
                    }
                }
                var state = cols[3] == "进行中" ? MilestoneState.Active :
                    cols[3] == "阻塞" ? MilestoneState.Blocked : MilestoneState.Todo;
                var m = new Milestone(map[row],name,cols[1]=="待确认"?"":cols[1],date,state,
                    cols[5],state==MilestoneState.Blocked?"请核实阻塞原因":"",ids.Distinct().ToArray(),
                    preview.GoalId,preview.JobId,row);
                items.Add(m);
                Log(m.Id,$"从成果 #{preview.JobId} 第 {row} 行导入「{name}」 · {Display(date)}");
            }
        }
        else
        {
            var input = req.Item ?? throw new InvalidDataException("请提供里程碑。");
            var prior = items.Find(m=>m.Id==input.Id);
            Check(input.Id==0 || prior!=null,"找不到要编辑的里程碑。");
            if (req.Action=="removeMilestone")
            {
                Check(prior!=null && !items.Any(m=>m.Depends.Contains(input.Id)), "后续事项仍依赖此项，请先解除依赖。");
                items.Remove(prior!);
                Log(input.Id,$"移除「{prior!.Name}」");
            }
            else
            {
                var goalId=prior is { SourceJob: > 0 } ? prior.GoalId : input.GoalId;
                Check(goalId=="" || p.Goals.Any(g=>g.Id==goalId),"关联目标不属于当前项目。");
                var m = input with
                {
                    Id=prior?.Id??next++, Name=input.Name.Trim(), Owner=input.Owner.Trim(),
                    GoalId=goalId, SourceJob=prior?.SourceJob??0, SourceRow=prior?.SourceRow??0,
                    Evidence=input.Evidence.Trim(), Blocker=input.State==MilestoneState.Blocked?input.Blocker.Trim():"",
                    Recheck=false, Depends=input.Depends.Distinct().Order().ToArray()
                };
                if (prior==null)
                {
                    items.Add(m);
                    Log(m.Id,$"新建「{m.Name}」 · {Display(m.Due)}");
                }
                else
                {
                    items[items.IndexOf(prior)] = m;
                    bool moved = prior.Due!=m.Due || !prior.Depends.SequenceEqual(m.Depends) ||
                        prior.State==MilestoneState.Done && m.State!=MilestoneState.Done;
                    var affected = new HashSet<int>();
                    if(moved)
                    {
                        // Follow edges in both chronologically ordered and arbitrarily edited lists.
                        var children = items.SelectMany(x=>x.Depends.Select(id=>(id,x.Id)))
                            .ToLookup(x=>x.id,x=>x.Id);
                        var queue = new Queue<int>();
                        queue.Enqueue(m.Id);
                        while(queue.TryDequeue(out int id))
                            foreach(int child in children[id])
                                if(affected.Add(child)) queue.Enqueue(child);
                        for(int i=0;i<items.Count;i++)
                            if(affected.Contains(items[i].Id)) items[i]=items[i] with { Recheck=true };
                    }
                    var reason = prior.Due!=m.Due ? $"改期 {Display(prior.Due)} → {Display(m.Due)}" :
                        prior.Recheck?"已复核排期":"更新事项";
                    Log(m.Id,$"「{m.Name}」{reason} · {StateLabel(m.State)}"+
                        (affected.Count==0?"":$" · 影响 {affected.Count} 项"));
                }
            }
        }
        Validate(items);
        return new Schedule { Items=items, Version=current.Version+1, NextId=next, History=history.TakeLast(500).ToList() };
    }

    public static string Display(string value) => value==""?"待确认":value;
    public static string StateLabel(MilestoneState state) => state switch
    {
        MilestoneState.Active=>"进行中", MilestoneState.Blocked=>"阻塞", MilestoneState.Done=>"已完成", _=>"未开始"
    };

    private static string ParseDate(string value) =>
        DateOnly.TryParseExact(value, ["yyyy-MM-dd","yyyy-M-d","yyyy/M/d","yyyy年M月d日"], CultureInfo.InvariantCulture,
            DateTimeStyles.None,out var date) ? date.ToString("yyyy-MM-dd",CultureInfo.InvariantCulture) : "";

    private static void Validate(List<Milestone> items)
    {
        Check(items.Count<=500,"每个项目最多保存 500 个里程碑。");
        var map=items.ToDictionary(x=>x.Id);
        var finished = new HashSet<int>();
        var path = new HashSet<int>();
        void Visit(int id)
        {
            if(finished.Contains(id))return;
            Check(path.Add(id),"里程碑不能依赖自身或形成循环。");
            if (!map.TryGetValue(id,out var m))throw new InvalidDataException("存在无效的前置事项。");
            foreach(int d in m.Depends)Visit(d);
            path.Remove(id);
            finished.Add(id);
        }
        foreach (var m in items)
        {
            Check(m.Name.Length is >0 and <=200 && m.Owner.Length<=100 && m.Evidence.Length<=2000 &&
                m.Blocker.Length<=500 && Enum.IsDefined(m.State), "请核对事项、负责人、状态和依据长度。");
            Check(m.Due=="" || ParseDate(m.Due)==m.Due,"日期请使用 YYYY-MM-DD。");
            Check(m.State!=MilestoneState.Blocked || m.Blocker!="","请说明阻塞原因。");
            Visit(m.Id);
            if(m.State!=MilestoneState.Done || m.Recheck)continue;
            Check(m.Evidence is not ("" or "待确认" or "无" or "-"),"标记完成前请补充验收依据。");
            Check(m.Depends.All(d=>map[d].State==MilestoneState.Done && !map[d].Recheck),
                "请先完成并复核前置事项。");
            Check(!m.Depends.Any(d=>m.Due!="" && string.CompareOrdinal(map[d].Due,m.Due)>0),
                "前置事项的截止日期更晚，请先核对排期。");
        }
    }
}
