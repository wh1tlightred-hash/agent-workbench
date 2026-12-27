using DocumentFormat.OpenXml.Packaging;
using DocumentFormat.OpenXml.Validation;
using Workbench.Core;
using static Workbench.Core.Wire;
using S = DocumentFormat.OpenXml.Spreadsheet;

internal static class ProjectChecks
{
    static void Reject(Action fn)
    {
        try { fn(); } catch(InvalidDataException) { return; }
        throw new Exception("expected guard");
    }

    public static void Run(string dir)
    {
        var demoClips=Materials.PreviewMany(Directory.GetFiles(Path.Combine(AppContext.BaseDirectory,"samples")));
        var brief=string.Join("\n\n",demoClips.Select((clip,i)=>$"[S{i+1}] {clip.Place}\n{clip.Text}"));
        var check=DateReview.Find(brief);
        Check(check.Count==1 && check[0].Topic=="验收日期" && check[0].Claims.Select(c=>c.Date).Order()
            .SequenceEqual(["2027-06-12","2027-06-15"]), "sample dates should be compared across files");
        const string inputs="[S1] 纪要.docx 第 4 段\n拟于6月12日验收。\n\n[S2] 进度.xlsx\n验收时间为6月15日。";
        var issues=DateReview.Find(inputs);
        Check(issues.Count==1 && issues[0].Claims.Length==2 && issues[0].Claims[1].Source=="S2","conflict");
        Check(DateReview.Find(inputs.Replace("15","12")).Count==0,"no conflict");
        Check(DateReview.Find(inputs.Replace("6月15","2月31")).Count==0,"reject invalid date");
        var team=Team.Sample();
        var g=new Goal{Team=team,Title="验证目标",Brief=inputs,Criteria="试点",ApiBase="",Questions=issues};
        var p=new Project{Name="项目",Team=team,Goals=[g]};
        Planning.Expand(g,Write(new Plan([new("苏禾","证据","核验",[]),new("陈屿","方案","分析",[]),
            new("林岚","风险","分析",[1,2])])));
        foreach(var j in g.Jobs){j.State=Phase.Done;j.Output="初版 "+j.Id;}
        const string raw="""
            |事项|负责人|截止日期|状态|依赖|依据|
            |--|--|--|--|--|--|
            |联调|林岚|2027年6月2日|已完成|无|[S1]|
            |验收|陈屿|待确认|未开始|#1|[S2]|
            |=2+2|待确认|6月3日|未开始|#1,#2|进度表|
            """;
        g.Result!.Output=raw;
        var actions=Deliverables.PlanRows(raw);
        Check(actions.Count==3 && Deliverables.GoalText(g).Contains("待确认"),"questions in report");
        var request=new Request("importPlan",p.Id,g.Id,g.Result.Id,Rows:[1,2,3]);
        Check(IslandState.From([p]).Status=="待核对","island should prioritize pending decisions");
        Reject(()=>Schedule.Apply(p,request with {Rows=[2,3]}));
        Reject(()=>Schedule.Apply(p,request with {Rows=[1,1]}));
        Check(p.Schedule.Items.Count==0,"no partial changes");
        p.Schedule=Schedule.Apply(p,request);
        var first=p.Schedule.Items[0];var second=p.Schedule.Items[1];var third=p.Schedule.Items[2];
        Check(first.Due=="2027-06-02" && first.State==MilestoneState.Todo &&
            third.Due=="" && third.Depends.SequenceEqual([1,2]),"import semantics");
        void Save(Milestone m)=>p.Schedule=Schedule.Apply(p,new("milestone",p.Id,Item:m,Version:p.Schedule.Version));
        Reject(()=>Schedule.Apply(p,request with {Version=1}));
        Reject(()=>Schedule.Apply(p,new("milestone",p.Id,Item:second,Version:0)));
        Reject(()=>Save(first with {Depends=[3]}));
        Reject(()=>Save(first with {GoalId="x",Depends=[99]}));
        Reject(()=>Save(new Milestone(Name:"其他项目",GoalId:"missing")));
        Reject(()=>Save(second with {State=MilestoneState.Done}));
        Reject(()=>Save(first with {State=MilestoneState.Done,Evidence=""}));
        Reject(()=>Schedule.Apply(p,new("removeMilestone",p.Id,Item:first,Version:1)));
        Save(first with {Due="2027-06-06",State=MilestoneState.Done});
        Check(p.Schedule.Items.Count(m=>m.Recheck)==2 && p.Schedule.History.Count==4,"cascading impact");
        Reject(()=>Save(second with {Due="2027-06-05",State=MilestoneState.Done}));
        Save(second with {Due="2027-06-12",State=MilestoneState.Done});
        Check(p.Schedule.Items.Count(m=>m.Recheck)==1,"review of schedule");
        var path=Path.Combine(dir,"plan.sqlite");
        using(var db=new Store(path))db.Save(p);
        using(var db=new Store(path))
        {
            var s=db.Load()[0].Schedule;
            Check(s.Version==3 && s.Items[2].Recheck && s.Items[2].SourceRow==3,"restore schedule");
        }

        issues[0].Decisions.Add(new("以6月15日为准",DateTimeOffset.UtcNow));
        var book=Path.Combine(dir,"项目计划.xlsx");
        using(var file=File.Create(book))Deliverables.ProjectExcel(file,p);
        using(var doc=SpreadsheetDocument.Open(book,false))
        {
            Check(!new OpenXmlValidator().Validate(doc).Any(),"invalid plan workbook");
            var pages=doc.WorkbookPart!.WorksheetParts.ToArray();
            Check(pages.Length==3 && pages.Any(x=>x.Worksheet!.InnerText.Contains("以6月15日为准")),"decision sheet");
            Check(pages.All(x=>!x.Worksheet!.Descendants<S.CellFormula>().Any()),"avoid formulas");
        }
        var text=Deliverables.GoalText(g);
        Check(text.Contains("6月12日") && text.Contains("以6月15日为准") && text.Contains("进度.xlsx"),"traceable summary");
        var word=Path.Combine(dir,"项目总结.docx");
        using(var file=File.Create(word))Deliverables.Word(file,g.Title,g.Criteria,text);
        using(var doc=WordprocessingDocument.Open(word,false))
        {
            var validator=new OpenXmlValidator();
            foreach(var error in validator.Validate(doc))throw new InvalidDataException(error.Description);
            Check(doc.MainDocumentPart!.Document!.Descendants<DocumentFormat.OpenXml.Wordprocessing.TableRow>().Count()==4,"editable Word table");
        }
        var clips=Materials.PreviewMany([word,book]);
        Check(clips.Any(c=>c.Place.Contains("表 1 第 2 行第 1 列")&&c.Text=="联调")&&
            clips.Any(c=>c.Place.Contains("日期核对")&&c.Text.Contains("以6月15日为准")),"roundtrip Office pair");
        var additions=Planning.Rework(g,g.Jobs[0],"补充证据");
        Check(additions.Length==4 && additions.Select(x=>x.Replaces).SequenceEqual([1,2,4,5]),"reuse independent work");
        Check(additions[2].Depends.SequenceEqual([7,3]) && additions[3].Depends.SequenceEqual([7,3,8]),"rewire graph");
        Check(Planning.Input(g,additions[0],team.Get("苏禾")).Contains("初版 1"),"send previous version");
        g.Jobs.AddRange(additions);
        foreach(var j in additions)j.State=Phase.Done;
        Reject(()=>Planning.Rework(g,g.Jobs[0],"stale"));
        var next=Planning.Rework(g,g.Jobs[2],"更新方案");
        Check(next.Select(j=>j.Replaces).SequenceEqual([3,8,9]),"rework an independent branch later");
        Check(next[^1].Depends.SequenceEqual([7,10,11]),"retain first branch changes");
        Check(g.Jobs[4].Output==raw,"history retained");
        Console.WriteLine("PASS 多资料日期核对、计划导入与持久化、改期传播、单项返工、三表 Excel 和来源");
    }
}
