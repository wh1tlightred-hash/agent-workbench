using System.Net;
using System.Net.Sockets;
using System.Text;
using Workbench.Core;
using static Workbench.Core.Wire;

var dir = Directory.CreateTempSubdirectory("workbench-spec-");
try
{
    var path = Path.Combine(dir.FullName, "test.sqlite");
    var secrets = new MemoryKeys();
    if (args.Contains("--bridge"))
    {
        await Worker.Serve(Console.OpenStandardInput(), Console.OpenStandardOutput(), path, secrets);
        return;
    }
    CheckOffice(dir.FullName);
    var team = Team.Sample();
    var bad = team with { Members = [team.Members[0], team.Members[0]] };
    Reject(bad.Validate);
    Reject(() => ModelAgent.Normalize("http://public.example/api"));
    Reject(() => ModelAgent.Normalize("https://user:secret@example.com/"));
    Check(ModelAgent.Normalize("http://localhost:1234/v1/") == "http://localhost:1234/v1", "loopback");
    var isolated = new Goal { Team = team, Title = "test", Criteria = "", Brief = "priv", ApiBase = "" };
    Reject(() => Planning.Expand(isolated, "nope"));
    Reject(() => Planning.Expand(isolated, Write(new Plan([new("苏禾", "test", "go", [1])]))));
    Reject(() => Planning.Expand(isolated, Write(new Plan([new("外人", "test", "go", [])]))));
    Check(isolated.Jobs.Count == 0, "partial plan");
    Planning.Expand(isolated, Write(new Plan([new("苏禾", "test", "go", [])])));
    var denied = team.Members[0] with { ReadBrief = false };
    Reject(() => Planning.Input(isolated, isolated.Jobs[1], denied));
    Check(!Planning.Input(isolated, isolated.Jobs[0], denied).Contains("priv"), "denied brief");
    Console.WriteLine("PASS 配置、地址、依赖、越权与原子计划检查");

    string id, gid;
    var fake = new Stub();
    using (var db = new Store(path))
    using (var host = new Coordinator(db, secrets, fake))
    {
        var snapshot = await Send(host, new("init"));
        id = snapshot.Projects[0].Id;
        var real = team with { Members = team.Members.Select(m => m with { Provider = Provider.Codex }).ToArray() };
        await Send(host, new("team", id, Team: real));
        var refused = await Send(host, new("goal", id, Text:"unauthorized"));
        Check(refused.Error != null && refused.Projects[0].Goals.Count == 0, "deny by default");
        await Send(host, new("team", id, Team: team));
        var created = await Send(host, new("goal", id, Text:"release", Criteria:"evidence"));
        gid = created.FocusGoal!;
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        await fake.Both.Task.WaitAsync(timeout.Token);
        Check(fake.Max == 2, "parallelism");
        host.Execute(Write(new Request("pause", id, gid)));
        fake.Release.TrySetResult();
        var paused = await Until(host, g => g.Paused && g.Jobs.Count(j => j.State == Phase.Done) == 3);
        Check(paused.Jobs.All(j => j.State != Phase.Running), "pause");
        host.Execute(Write(new Request("resume", id, gid)));
        var done = await Until(host, g => g.Result?.State == Phase.Done);
        Check(done.Jobs.Count == 5 && done.Result!.Output.Contains("review-output"), "review and aggregate");
        host.Execute(Write(new Request("chat", id, gid, Text:"补充", Target:"苏禾")));
        var chat = await Until(host, g => g.Jobs.Any(j => j.Step == Step.Chat && j.State == Phase.Done));
        Check(chat.Jobs.Last().Owner == "苏禾" && chat.Jobs.Count == 6, "targeted chat");
        host.Execute(Write(new Request("revise", id, gid, Text:"rethink")));
        await Until(host, g => g.Result is { Step: Step.Revision, State: Phase.Done });
        host.Execute(Write(new Request("accept", id, gid)));
        var accepted = await Until(host, g => g.Accepted);
        Check(accepted.Jobs.Count(j => j.Step == Step.Summary) == 1, "keep versions");
        Console.WriteLine("PASS 双路并行、复核、暂停恢复、定向对话、修订与验收");

        await Send(host, new("settings", id, Allowed:[Provider.Api], ApiBase:"https://example.org/v1", Key:"fake-key"));
        Check(!Write(db.Load()).Contains("fake-key"), "key leaked");
        var copy = await Send(host, new("create", Text:"复制", Team:team));
        Check(copy.Projects[0].Goals.Count == 0 && copy.Projects[0].Allowed.Length == 0, "project isolation");
        await Send(host, new("delete", copy.FocusProject, Text:"复制"));
        host.Execute(Write(new Request("chat", id, gid, Text:"hang", Target:"苏禾")));
        var hanging = await Until(host, g => g.Jobs.Last().State == Phase.Running);
        var jid = hanging.Jobs.Last().Id;
        host.Execute(Write(new Request("stop", id, gid, jid)));
        await Until(host, g => g.Jobs.Last().State == Phase.Stopped);
        host.Execute(Write(new Request("retry", id, gid, jid)));
        await Until(host, g => g.Jobs.Last().Attempt == 2 && g.Jobs.Last().State == Phase.Done);
        host.Execute(Write(new Request("chat", id, gid, Text:"hang", Target:"苏禾")));
        await Until(host, g => g.Jobs.Last().State == Phase.Running);
    }
    using (var db = new Store(path))
    using (var host = new Coordinator(db, secrets, fake))
    {
        var g = (await Send(host, new("init"))).Projects.Single().Goals.Single();
        Check(g.Paused && g.Accepted && g.Jobs.Last().State == Phase.Stopped, "recovery");
    }
    Console.WriteLine("PASS 数据隔离、停止与重试、SQLite 重启恢复");
    await TestApi();
    Console.WriteLine("PASS 本地 HTTP 模型端点、鉴权和响应解析");
}
finally { dir.Delete(true); }

static void Reject(Action fn)
{
    try { fn(); } catch (InvalidDataException) { return; }
    throw new Exception("Unexpectedly allowed");
}

static void CheckOffice(string dir)
{
    var pdf = Path.Combine(dir, "text.pdf");
    var builder = new UglyToad.PdfPig.Writer.PdfDocumentBuilder();
    var font = builder.AddStandard14Font(UglyToad.PdfPig.Fonts.Standard14Fonts.Standard14Font.Helvetica);
    var page = builder.AddPage(UglyToad.PdfPig.Content.PageSize.A4);
    page.AddText("Evidence", 12, new UglyToad.PdfPig.Core.PdfPoint(25, 700), font);
    File.WriteAllBytes(pdf, builder.Build());
    var pdfClip = Materials.Preview(pdf).First();
    Check(pdfClip.Place.EndsWith("第 1 页") && pdfClip.Text.Contains("Evidence"), "pdf");
    var word = Path.Combine(dir,"review.docx");
    var excel = Path.Combine(dir,"items.xlsx");
    var raw = "项目提案 [S1]\n|事项|负责人|截止日期|状态|依据|\n|---|---|---|---|---|\n|=2+2|小陈|待确认|待审核|[S1]|";
    using (var f = File.Create(word)) Deliverables.Word(f,"项目","中文",raw);
    var rows = Deliverables.Actions(raw);
    Check(rows.Count == 1 && rows[0][0] == "=2+2", "parse action");
    using (var f = File.Create(excel)) Deliverables.Excel(f,rows);
    var wordClips = Materials.Preview(word);
    var xlsxClips = Materials.Preview(excel);
    Check(wordClips.Any(x=>x.Text=="项目提案 [S1]" && x.Place.Contains("第 5 段")), "word position");
    Check(xlsxClips.Count == 2 && xlsxClips[1].Text.Contains("B2=小陈") && xlsxClips[1].Text.Contains("A2==2+2"), "cells");
    using var doc=DocumentFormat.OpenXml.Packaging.WordprocessingDocument.Open(word,false);
    using var book=DocumentFormat.OpenXml.Packaging.SpreadsheetDocument.Open(excel,false);
    var validator=new DocumentFormat.OpenXml.Validation.OpenXmlValidator();
    foreach(var error in validator.Validate(doc).Concat(validator.Validate(book)))
        throw new InvalidDataException(error.Description);
    Check(!book.WorkbookPart!.WorksheetParts.First().Worksheet!
        .Descendants<DocumentFormat.OpenXml.Spreadsheet.CellFormula>().Any(), "no formulas");
    foreach (var ext in new[] {".csv",".txt",".md"})
    {
        var path=Path.Combine(dir,"示例"+ext);
        File.WriteAllText(path,"示例\n\n第二条");
        Check(Materials.Preview(path).Last().Place.EndsWith("第 3 行"), "line number");
    }
    Console.WriteLine("PASS 6 类资料位置、Office 结构验证、行动表解析与公式安全");
}
static async Task<Reply> Send(Coordinator c, Request req)
{
    c.Execute(Write(req));
    using var timeout = new CancellationTokenSource(5000);
    return Read<Reply>(await c.Updates.ReadAsync(timeout.Token));
}
static async Task<Goal> Until(Coordinator c, Func<Goal,bool> match)
{
    using var timeout = new CancellationTokenSource(7000);
    while (true)
    {
        var reply = Read<Reply>(await c.Updates.ReadAsync(timeout.Token));
        Check(reply.Error == null, reply.Error ?? "");
        var g = reply.Projects[0].Goals[0];
        if (match(g)) return g;
    }
}

static async Task TestApi()
{
    using var tcp = new TcpListener(IPAddress.Loopback, 0);
    tcp.Start();
    using var cts = new CancellationTokenSource(5000);
    var server = Task.Run(async () =>
    {
        using var client = await tcp.AcceptTcpClientAsync(cts.Token);
        var stream = client.GetStream();
        using var reader = new StreamReader(stream, Encoding.UTF8, leaveOpen:true);
        Check(await reader.ReadLineAsync() == "POST /v1/chat/completions HTTP/1.1", "API path");
        var auth = false;
        while (await reader.ReadLineAsync() is { Length: >0 } h)
            if (h == "Authorization: Bearer fake-key") auth = true;
        Check(auth, "no auth");
        await stream.WriteAsync(Encoding.UTF8.GetBytes("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n"+
            "{\"choices\":[{\"message\":{\"content\":\"你好\"}}]}"));
    });
    var agent = new ModelAgent();
    var team = Team.Sample();
    var call = new Call(team.Members[0] with { Provider=Provider.Api, Model="test" }, team,
        Step.Chat,"test","test","{}",$"http://{tcp.LocalEndpoint}/v1","fake-key");
    Check(await agent.Invoke(call, cts.Token) == "你好", "api");
    await server;
}

class MemoryKeys : ISecrets
{
    private readonly Dictionary<(string,string),string> data = [];
    public string Load(string p, string e) => data.GetValueOrDefault((p,e),"");
    public void Save(string p,string e,string v) => data[(p,e)] = v;
}

class Stub : IAgent
{
    public readonly TaskCompletionSource Both = new(TaskCreationOptions.RunContinuationsAsynchronously);
    public readonly TaskCompletionSource Release = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private int workers, waits;
    public int Max => workers;
    public async Task<string> Invoke(Call call, CancellationToken ct)
    {
        switch (call.Step)
        {
            case Step.Plan: return Write(new Plan([new("陈屿","A","go",[]),new("苏禾","B","go",[])]));
            case Step.Work:
                if (Interlocked.Increment(ref workers)==2) Both.TrySetResult();
                await Release.Task.WaitAsync(ct);
                return "work";
            case Step.Review: return "review-output";
            case Step.Chat when call.Request == "hang":
                if (Interlocked.Increment(ref waits) != 2) await Task.Delay(-1,ct);
                return "ok";
            default: return call.Context;
        }
    }
}
