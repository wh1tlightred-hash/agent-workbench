using System.Threading.Channels;
using static Workbench.Core.Wire;

namespace Workbench.Core;

public sealed class Coordinator : IDisposable
{
    private readonly object gate = new();
    private readonly Store store;
    private readonly ISecrets secrets;
    private readonly IAgent agent;
    private readonly List<Project> projects;
    private Appearance appearance;
    private Dictionary<Provider,bool> programs = [];
    private bool canInstall;
    private CancellationTokenSource? connecting;
    private const string DshSecret = "dsh:headless";
    private readonly Dictionary<Job, CancellationTokenSource> running = [];
    private bool disposed;
    private readonly Channel<string> updates = Channel.CreateUnbounded<string>();
    public ChannelReader<string> Updates => updates.Reader;

    public Coordinator(Store store, ISecrets secrets, IAgent agent)
    {
        this.store = store;
        this.secrets = secrets;
        this.agent = agent;
        projects = store.Load();
        appearance = store.LoadAppearance();
        if (projects.Count == 0)
        {
            var sample = new Project { Name = "我的第一个项目", Team = Team.Sample() };
            projects.Add(sample);
            store.Save(sample);
        }
        foreach (var project in projects)
        {
            bool changed = false;
            foreach (var g in project.Goals)
            {
                if (!g.Jobs.Any(j => j.State is Phase.Running or Phase.Queued)) continue;
                g.Paused = changed = true;
                foreach (var j in g.Jobs.Where(j => j.State == Phase.Running))
                {
                    j.State = Phase.Stopped;
                    j.Error = "上次执行中断，确认后可以重试。";
                }
            }
            if (changed) store.Save(project);
        }
    }

    private void Emit(string? notice = null, string? error = null, string? project = null, string? goal = null,
        bool probed = false, Connection? connection = null, string? changed = null, ActionPreview? preview = null)
    {
        updates.Writer.TryWrite(Write(new Reply(projects, notice, error, project, goal,
            Appearance: appearance, Programs: programs, Probed: probed, CanInstall: canInstall, Connection: connection,
            Changed: changed, Preview: preview)));
    }

    public void Execute(string message)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            try { Handle(Read<Request>(message)); }
            catch (InvalidDataException ex) { Emit(error: ex.Message); }
            catch (Exception) { Emit(error: "操作失败，请检查输入、存储空间和权限。"); }
        }
    }

    private void Handle(Request r)
    {
        if (r.Action is "init" or "probe")
        {
            programs = CliProgram.Detect();
            canInstall = CliProgram.CanInstall;
            Emit(r.Action == "probe" ? "已重新检测本机命令行工具。" : null, probed: r.Action == "probe");
            return;
        }
        if (r.Action == "appearance")
        {
            var value = r.Appearance ?? throw new InvalidDataException("缺少外观设置。");
            store.SaveAppearance(value);
            appearance = value;
            Emit("已保存外观。");
            return;
        }
        if (r.Action == "create")
        {
            Check(r.Text.Trim().Length is > 0 and <= 50, "项目名称限 1–50 字。");
            var team = r.Team ?? Team.Sample();
            team.Validate();
            var created = new Project { Name = r.Text.Trim(), Team = team };
            store.Save(created);
            projects.Insert(0, created);
            Emit("项目已创建，服务权限已重置。", project: created.Id);
            return;
        }

        var p = projects.FirstOrDefault(x => x.Id == r.ProjectId) ?? throw new InvalidDataException("找不到项目。");
        if (r.Action == "previewPlan")
        {
            Emit(preview: Workbench.Core.Schedule.Preview(p,r.GoalId,r.JobId));
            return;
        }
        if (r.Action is "milestone" or "removeMilestone" or "importPlan")
        {
            var original = p.Schedule;
            p.Schedule = Workbench.Core.Schedule.Apply(p,r);
            try { store.Save(p); }
            catch { p.Schedule = original; throw; }
            Emit(r.Action=="importPlan"?"行动项已加入项目计划。":"项目计划已更新。", changed:r.Action);
            return;
        }
        if (r.Action is "connect" or "install" or "login")
        {
            Check(connecting == null, "请等待上一次连接操作结束。");
            Check(r.Service is Provider.DeepSeekHarness or Provider.WorkBuddy, "未知服务。");
            Check(r.Key.Length <= 2048 && !r.Key.Any(char.IsControl) && r.Model.Length <= 150 &&
                !r.Model.StartsWith('-') && !r.Model.Any(char.IsControl), "请检查模型和密钥格式。");
            var service = r.Service!.Value;
            var key = service == Provider.DeepSeekHarness && r.Action == "connect" ?
                (r.Key.Trim() == "" ? secrets.Load(p.Id, DshSecret) : r.Key.Trim()) : "";
            var lease = connecting = new CancellationTokenSource(TimeSpan.FromMinutes(r.Action == "connect" ? 2 : 5));
            _ = Task.Run(() => Connect(p, service, r.Action, r.Model, key, lease));
            return;
        }
        if (r.Action == "cancelConnect") { connecting?.Cancel(); return; }
        if (r.Action == "delete")
        {
            Check(r.Text == p.Name && projects.Count > 1, "请核对项目名并至少保留一个项目。");
            Check(!p.Goals.SelectMany(g => g.Jobs).Any(running.ContainsKey), "请先停止该项目正在运行的任务。");
            secrets.Save(p.Id, p.ApiBase, "");
            secrets.Save(p.Id, DshSecret, "");
            store.Delete(p.Id);
            projects.Remove(p);
            Emit("已移除本地项目。", project: projects[0].Id);
            return;
        }
        if (r.Action == "team")
        {
            var team = r.Team ?? throw new InvalidDataException("未提供成员名单。");
            team.Validate();
            p.Team = team;
            store.Save(p);
            Emit("团队已保存，后续目标将采用新配置。");
            Schedule();
            return;
        }
        if (r.Action == "settings")
        {
            Check(connecting == null, "请等待连接操作结束后再修改权限。");
            var endpoint = ModelAgent.Normalize(r.ApiBase);
            Check(r.Allowed != null, "请指定授权。");
            if (r.Key != "" && r.Allowed!.Contains(Provider.Api)) secrets.Save(p.Id, endpoint, r.Key.Trim());
            if (p.ApiBase != endpoint || !r.Allowed!.Contains(Provider.Api))
                secrets.Save(p.Id, p.ApiBase, "");
            if (!r.Allowed!.Contains(Provider.DeepSeekHarness))
            {
                secrets.Save(p.Id, DshSecret, "");
                p.HasDshKey = false;
            }
            p.ApiBase = endpoint;
            p.Allowed = r.Allowed!.Distinct().ToArray();
            foreach (var g in p.Goals)
            foreach (var j in g.Jobs.Where(j => j.State == Phase.Running))
            {
                var member = g.Team.Get(j.Owner);
                if (!Authorized(p, g, member)) Stop(j, "服务权限已撤销或地址已变更。");
            }
            store.Save(p);
            Emit("已更新本项目的服务权限。");
            return;
        }
        if (r.Action == "clearKey")
        {
            secrets.Save(p.Id, p.ApiBase, "");
            Emit("已移除本项目保存的密钥。");
            return;
        }
        if (r.Action == "goal")
        {
            Check(r.Text.Trim().Length is > 0 and <= 1000 && r.Criteria.Length <= 2000 &&
                r.Brief.Length <= 12000, "请填写目标，资料片段最多 12000 字。");
            var goal = new Goal { Title = r.Text.Trim(), Criteria = r.Criteria.Trim(), Brief = r.Brief,
                Team = p.Team, ApiBase = p.ApiBase, Group = r.Group, Questions=DateReview.Find(r.Brief) };
            var workers = p.Team.Members.Where(x => string.IsNullOrEmpty(r.Group) || x.Group == r.Group).ToArray();
            Check(workers.Length > 0, "指定小组没有成员，请重新选择。");
            var participants = workers.Concat(workers.Where(m => m.Reviewer != "").Select(m => p.Team.Get(m.Reviewer)))
                .Append(p.Team.Get(p.Team.Lead)).Distinct().ToArray();
            if (!string.IsNullOrWhiteSpace(r.Brief) && participants.Any(a => a.ReadBrief))
            {
                Check(p.Team.Get(p.Team.Lead).ReadBrief,
                    "部分成果含资料片段，负责人无法汇总。请调整资料权限或移除片段。");
                foreach (var actor in workers.Where(x => x.ReadBrief && x.Reviewer != ""))
                    Check(p.Team.Get(actor.Reviewer).ReadBrief, $"请为「{actor.Name}」选择有资料权限的复核人。");
            }
            foreach (var actor in participants)
                Check(Authorized(p, goal, actor), $"请先在项目设置中授权「{actor.Provider}」。");
            if (r.Group == null) goal.Add(Step.Plan, p.Team.Lead, "拆解目标与分配任务", r.Text);
            else Planning.Assign(goal, new Plan(workers.Select(m => new Assignment(m.Name, m.Focus,
                $"请按「{m.Focus}」要求独立完成目标，写出你的分析、依据和建议。", [])).ToArray()));
            p.Goals.Insert(0, goal);
            store.Save(p);
            Emit(project: p.Id, goal: goal.Id);
            Schedule();
            return;
        }

        var current = p.Goals.FirstOrDefault(x => x.Id == r.GoalId) ?? throw new InvalidDataException("找不到目标。");
        var job = current.Jobs.FirstOrDefault(x => x.Id == r.JobId);
        switch (r.Action)
        {
            case "decide":
                Check(!current.Accepted && r.JobId>=0 && r.JobId<current.Questions.Count, "此问题已归档或不存在。");
                var question=current.Questions[r.JobId];
                Check(question.Decisions.Count==r.Version,"决定已更新，请重新核对。");
                Check(r.Text.Trim().Length is >0 and <=500,"请填写本次决定。");
                question.Decisions.Add(new(r.Text.Trim(),DateTimeOffset.UtcNow));
                try { store.Save(p); }
                catch { question.Decisions.RemoveAt(question.Decisions.Count-1); throw; }
                Emit("已记录决定，原文和原成果保留。",changed:r.Action);
                return;
            case "rework":
                Check(job!=null && r.Version==current.Result?.Id && !current.Accepted, "请核对最新成果版本。");
                var additions=Planning.Rework(current,job!,r.Text);
                Check(additions.All(j=>Authorized(p,current,current.Team.Get(j.Owner))), "需重新授权参与返工的成员。");
                current.Jobs.AddRange(additions);
                try { store.Save(p); }
                catch { current.Jobs.RemoveRange(current.Jobs.Count-additions.Length,additions.Length); throw; }
                Emit("已退回单项，后续工作将按依赖更新。",changed:r.Action);
                Schedule();
                return;
            case "chat":
                var to = current.Team.Get(string.IsNullOrWhiteSpace(r.Target) ? current.Team.Lead : r.Target);
                Check(r.Text.Trim().Length is > 0 and <= 3000, "请输入消息。");
                Check(Authorized(p, current, to), "该成员的服务未获授权，或项目地址已变更。");
                // Scope memory to this member and goal, even when several members share a CLI.
                var previous = current.Jobs.Where(j => j.Owner == to.Name && j.State == Phase.Done);
                var context = previous.Where(j => j.Step != Step.Plan && j.Step != Step.Chat).TakeLast(1)
                    .Concat(previous.Where(j => j.Step == Step.Chat).TakeLast(5))
                    .OrderBy(j => j.Id).Select(j => j.Id).ToArray();
                current.Add(Step.Chat, to.Name, "群聊提问", r.Text.Trim(), context);
                break;
            case "pause": current.Paused = true; break;
            case "resume": current.Paused = false; break;
            case "stop":
                if (job == null || job.State is not (Phase.Running or Phase.Queued))
                    throw new InvalidDataException("任务已结束。");
                Stop(job, "用户已停止本项。");
                break;
            case "retry":
                if (job == null || job.State is not (Phase.Failed or Phase.Stopped))
                    throw new InvalidDataException("仅支持重试失败或已停止的任务。");
                Check(Authorized(p, current, current.Team.Get(job.Owner)), "服务未授权或地址已变更。");
                job.State = Phase.Queued;
                job.Error = "";
                job.Finished = null;
                break;
            case "accept":
            case "revise":
                var result = current.Result;
                if (result?.State != Phase.Done || current.Accepted)
                    throw new InvalidDataException("当前没有待验收的成果。");
                if (r.Action == "accept")
                {
                    Check(current.Questions.All(q=>q.Decisions.Count>0),"请先核对资料中待确认的日期。");
                    current.Accepted = true;
                }
                else
                {
                    Check(r.Text.Trim().Length is > 0 and <= 2000, "请填写具体修改意见。");
                    current.Add(Step.Revision, current.Team.Lead, "修订交付成果", r.Text.Trim(), result.Id);
                }
                break;
            default: throw new InvalidDataException("未知操作。");
        }
        store.Save(p);
        Emit();
        Schedule();
    }

    private static bool Authorized(Project p, Goal g, Member m) =>
        m.Provider == Provider.Demo || (p.Allowed.Contains(m.Provider) &&
            (m.Provider != Provider.Api || g.ApiBase == p.ApiBase));

    private async Task Connect(Project p, Provider service, string action, string model, string key, CancellationTokenSource lease)
    {
        string? error = null;
        try
        {
            if (action == "connect")
            {
                // No project name, member profile, chat history or attachments in the probe.
                const string prompt = "请只回答 OK。";
                var m = new Member("测试", "", "", service, model, false, "");
                var call = new Call(m, new Team("测试", m.Name, [m]), Step.Chat, prompt, prompt, prompt, "", key);
                var answer = await agent.Invoke(call, lease.Token);
                Check(!string.IsNullOrWhiteSpace(answer), "服务返回空回复，请检查登录和模型。");
            }
            else await CliProgram.Setup(service, action == "login", lease.Token);
        }
        catch (InvalidDataException ex) { error = ex.Message; }
        catch (OperationCanceledException) { error = "操作已取消或超时。"; }
        catch (Exception) { error = "连接失败，请检查 Node.js 版本、网络及登录状态。"; }
        lock (gate)
        {
            if (lease.IsCancellationRequested) error = "操作已取消或超时。";
            lease.Dispose();
            connecting = null;
            if (disposed || !projects.Contains(p)) return;
            programs = CliProgram.Detect();
            canInstall = CliProgram.CanInstall;
            if (error == null && action == "connect")
            {
                var before = p.Allowed;
                try
                {
                    if (service == Provider.DeepSeekHarness && key != "")
                    {
                        secrets.Save(p.Id, DshSecret, key);
                        p.HasDshKey = true;
                    }
                    p.Allowed = [.. before.Append(service).Distinct()];
                    store.Save(p);
                }
                catch (Exception) { p.Allowed = before; error = "连接成功，项目授权保存失败。"; }
            }
            var message = error ?? (action switch
            {
                "login" => "已完成登录，可以测试连接。",
                "install" => "安装完成，可以测试连接。",
                _ => "连接成功，已为本项目授权。"
            });
            Emit(connection: new Connection(p.Id, service, action, message, error == null));
        }
    }

    private void Stop(Job j, string reason)
    {
        if (running.Remove(j, out var lease)) lease.Cancel();
        j.State = Phase.Stopped;
        j.Error = reason;
        j.Finished = DateTimeOffset.UtcNow;
    }

    private void Schedule()
    {
        foreach (var p in projects)
        {
            var active = p.Goals.Sum(g => g.Jobs.Count(running.ContainsKey));
            bool changed = false;
            var pending = new List<(Goal Goal, Job Job, Call Call)>();
            foreach (var g in p.Goals.Where(x => !x.Paused))
            foreach (var job in g.Jobs.Where(j => j.State == Phase.Queued)
                .OrderByDescending(j => j.Step == Step.Chat))
            {
                if (active >= p.Team.Parallelism) break;
                if (job.Depends.Any(id => g.Jobs[id - 1].State != Phase.Done)) continue;
                changed = true;
                var m = g.Team.Get(job.Owner);
                if (!Authorized(p, g, m))
                {
                    Stop(job, "服务未授权或已切换地址。");
                    continue;
                }
                try
                {
                    var input = Planning.Input(g, job, m);
                    var key = m.Provider switch
                    {
                        Provider.Api => secrets.Load(p.Id, g.ApiBase),
                        Provider.DeepSeekHarness => secrets.Load(p.Id, DshSecret),
                        _ => ""
                    };
                    var call = new Call(m, g.Team, job.Step, g.Title, job.Input, input, g.ApiBase, key);
                    job.State = Phase.Running;
                    job.Attempt++;
                    pending.Add((g, job, call));
                    active++;
                }
                catch (InvalidDataException err)
                {
                    job.State = Phase.Failed;
                    job.Error = err.Message;
                }
            }
            if (!changed) continue;
            // Persist all newly leased jobs together before making external calls.
            try { store.Save(p); }
            catch
            {
                foreach (var (_, job, _) in pending) { job.State = Phase.Queued; job.Attempt--; }
                throw;
            }
            foreach (var (g, job, call) in pending)
            {
                var lease = new CancellationTokenSource(TimeSpan.FromMinutes(5));
                running.Add(job, lease);
                _ = Task.Run(() => Run(p, g, job, call, lease));
            }
            Emit();
        }
    }

    private async Task Run(Project p, Goal g, Job j, Call call, CancellationTokenSource lease)
    {
        string output = "";
        string? error = null;
        try
        {
            output = await agent.Invoke(call, lease.Token);
            lease.Token.ThrowIfCancellationRequested();
            Check(!string.IsNullOrWhiteSpace(output) && output.Length <= 64000, "返回内容为空或超过 64000 字。");
        }
        catch (OperationCanceledException) { error = "任务超时或已取消。"; }
        catch (InvalidDataException e) { error = e.Message; }
        catch (Exception) { error = "调用失败，请检查连接、工具版本和返回格式。"; }
        lock (gate)
        {
            lease.Dispose();
            // Stopped runs cannot overwrite the result of a later retry.
            if (disposed || !running.TryGetValue(j, out var live) || live != lease) return;
            running.Remove(j);
            if (error == null && j.Step == Step.Plan)
            {
                try { output = Planning.Expand(g, output); }
                catch (InvalidDataException e) { error = e.Message; }
            }
            j.Error = error ?? "";
            j.Output = error == null ? output.Trim() : "";
            j.State = error == null ? Phase.Done : Phase.Failed;
            j.Finished = DateTimeOffset.UtcNow;
            try
            {
                store.Save(p);
                Emit();
                Schedule();
            }
            catch (Exception) { Emit(error: "无法保存项目进度，检查磁盘空间后重启。"); }
        }
    }

    public void Dispose()
    {
        lock (gate)
        {
            disposed = true;
            connecting?.Cancel();
            foreach (var lease in running.Values) lease.Cancel();
            updates.Writer.TryComplete();
        }
    }
}
