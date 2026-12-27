using System.Text;
using System.Xml;
using DocumentFormat.OpenXml;
using DocumentFormat.OpenXml.Packaging;
using W = DocumentFormat.OpenXml.Wordprocessing;
using S = DocumentFormat.OpenXml.Spreadsheet;

namespace Workbench.Core;

public static class Deliverables
{
    public const string Format = "引用资料请标明原始编号，例如 [S1]。有行动项时，在最后生成 Markdown 表格，" +
        "表头严格使用 |事项|负责人|截止日期|状态|依赖|依据| 。每行 6 列，日期使用 YYYY-MM-DD，依赖填无或前置数据行编号如 #1,#2（从 1 开始），" +
        "依据须附来源编号。不确定写待确认，禁止虚构责任人、年份或日期。资料有冲突时，列出不同说法和各自的出处。";

    public static readonly string[] Header = ["事项","负责人","截止日期","状态","依赖","依据"];
    private static readonly string[] LegacyHeader = ["事项","负责人","截止日期","状态","依据"];

    private static string[] Cells(string raw)
    {
        var line=raw.Trim();
        if(line.StartsWith('|'))line=line[1..];
        if(line.EndsWith('|'))line=line[..^1];
        return line.Split('|',StringSplitOptions.TrimEntries);
    }

    private static bool IsDivider(string[] columns) => columns.All(s=>s.Trim(':','-',' ')=="");

    public static List<string[]> PlanRows(string text)
    {
        var rows = new List<string[]>();
        int columns = 0;
        foreach (var raw in text.Split('\n'))
        {
            var parts=Cells(raw);
            if (parts.SequenceEqual(Header) || parts.SequenceEqual(LegacyHeader)) { columns=parts.Length; continue; }
            if (columns==0)continue;
            if (parts.Length!=columns) { columns=0; continue; }
            if (IsDivider(parts)) continue;
            rows.Add(columns==5?[..parts[..4],"",parts[4]]:parts);
        }
        return rows;
    }

    public static List<string[]> Actions(string text) => PlanRows(text);

    private static string Clean(string s) => string.Concat(s.EnumerateRunes()
        .Where(r => r.Value > 65535 || XmlConvert.IsXmlChar((char)r.Value)).Select(r => r.ToString()));

    public static void Word(Stream output, string title, string criteria, string text)
    {
        using var doc = WordprocessingDocument.Create(output, WordprocessingDocumentType.Document);
        var main = doc.AddMainDocumentPart();
        var body = new W.Body();
        main.Document = new W.Document(body);
        void Paragraph(string value, bool heading = false, bool bold = false)
        {
            var props = new W.RunProperties(new W.RunFonts { Ascii="Calibri", EastAsia="微软雅黑" },
                new W.Bold { Val=bold || heading }, new W.Color { Val=heading?"323984":"212634" },
                new W.FontSize { Val=heading?"34":"23" });
            body.Append(new W.Paragraph(new W.ParagraphProperties(new W.SpacingBetweenLines { After="130",Line="340" }),
                new W.Run(props, new W.Text(Clean(value)) { Space=SpaceProcessingModeValues.Preserve })));
        }
        Paragraph(title,true);
        if (!string.IsNullOrWhiteSpace(criteria))
        {
            Paragraph("验收标准", bold:true);
            foreach (var line in criteria.Split('\n')) Paragraph(line.Trim());
        }
        Paragraph("交付成果", bold:true);
        var lines=text.Split('\n');
        bool appendix=false;
        for(int index=0;index<lines.Length;index++)
        {
            var trimmed=lines[index].TrimEnd();
            if(trimmed=="# 引用位置与原文快照")
            {
                appendix=true;
                Paragraph("引用位置与原文快照",bold:true);
                continue;
            }
            if(appendix){Paragraph(trimmed);continue;}
            var header=Cells(trimmed);
            if(header.SequenceEqual(Header)||header.SequenceEqual(LegacyHeader))
            {
                var rows=new List<string[]>{header};
                while(index+1<lines.Length)
                {
                    var cells=Cells(lines[index+1]);
                    if(cells.Length!=header.Length)break;
                    index++;
                    if(!IsDivider(cells))rows.Add(cells);
                }
                body.Append(WordTable(rows));
                continue;
            }
            bool heading=trimmed.StartsWith('#') && trimmed.TrimStart('#').StartsWith(' ');
            Paragraph(heading?trimmed.TrimStart('#',' '):trimmed,bold:heading);
        }
        main.Document.Save();
    }

    private static W.Table WordTable(List<string[]> rows)
    {
        int[] widths=rows[0].Length==6?[2240,1000,1320,990,940,2150]:[2520,1020,1340,1150,2610];
        var table=new W.Table(new W.TableProperties(
            new W.TableWidth{Width="5000",Type=W.TableWidthUnitValues.Pct},
            new W.TableLayout{Type=W.TableLayoutValues.Fixed}),
            new W.TableGrid(widths.Select(w=>new W.GridColumn{Width=w.ToString()})));
        for(int i=0;i<rows.Count;i++)
        {
            var row=new W.TableRow();
            if(i==0)row.Append(new W.TableRowProperties(new W.TableHeader()));
            for(int j=0;j<widths.Length;j++)
            {
                var shading=new W.Shading{Val=W.ShadingPatternValues.Clear,Fill=i==0?"2166AC":i%2==1?"EEF4FA":"F9FBFD"};
                var props=new W.TableCellProperties(
                    new W.TableCellWidth{Width=widths[j].ToString(),Type=W.TableWidthUnitValues.Dxa},shading);
                var run=new W.RunProperties(new W.RunFonts{Ascii="Calibri",EastAsia="微软雅黑"},
                    new W.Bold{Val=i==0},new W.Color{Val=i==0?"FFFFFF":"212634"},new W.FontSize{Val="19"});
                var spacing=new W.ParagraphProperties(new W.SpacingBetweenLines{Before="85",After="85"});
                row.Append(new W.TableCell(props,new W.Paragraph(spacing,
                    new W.Run(run,new W.Text(Clean(rows[i][j])){Space=SpaceProcessingModeValues.Preserve}))));
            }
            table.Append(row);
        }
        return table;
    }

    public static string GoalText(Goal g)
    {
        var text=new StringBuilder(g.Result?.Output);
        if(g.Questions.Count>0)
        {
            text.AppendLine().AppendLine().AppendLine("# 日期核对与用户决定");
            foreach(var row in DateReview.Summary(g))text.AppendLine(row);
        }
        var sources=DateReview.Sources(g.Brief);
        var summary=text.ToString();
        var cited=sources.Where(s=>summary.Contains($"[{s.Key}]")).ToArray();
        if(cited.Length>0)
        {
            text.AppendLine().AppendLine("# 引用位置与原文快照");
            foreach(var s in cited)text.AppendLine($"[{s.Key}] {s.Value}");
        }
        return text.ToString();
    }

    private static List<string[]> Issues(IEnumerable<Goal> goals) => goals.SelectMany(g=>g.Questions.Select(q=>
        new[]{g.Title,q.Topic,string.Join("\n",q.Claims.Select(c=>$"{c.Date} [{c.Source}]")),
            q.Decisions.LastOrDefault()?.Answer??"待确认",
            string.Join("\n",q.Claims.Select(c=>c.Source).Distinct().Select(id=>$"[{id}] "+DateReview.Sources(g.Brief).GetValueOrDefault(id)))}
    )).ToList();

    public static void Excel(Stream output,List<string[]> rows,Goal? goal=null)
    {
        Wire.Check(rows.Count is >0 and <=500 && rows.All(r=>r.Length==Header.Length && r.All(c=>c.Length<=2000)),
            "请检查清单列数与内容，最多 500 项。");
        Workbook(output,"行动清单", Header, rows, goal==null?[]:Issues([goal]),goal==null?[]:[goal]);
    }

    public static void ProjectExcel(Stream output,Project p)
    {
        var map=p.Schedule.Items.ToDictionary(x=>x.Id);
        var rows=p.Schedule.Items.Select(m=>{
            var source=p.Goals.FirstOrDefault(g=>g.Id==m.GoalId);
            var risk=new List<string>();
            if(m.Recheck)risk.Add("需复核排期");
            if(m.Depends.Any(d=>map[d].State!=MilestoneState.Done||map[d].Recheck))risk.Add("等待前置事项");
            if(m.Due!="" && m.Depends.Any(d=>string.CompareOrdinal(map[d].Due,m.Due)>0))risk.Add("前置日期更晚");
            if(m.Blocker!="")risk.Add(m.Blocker);
            if(m.SourceJob>0 && source?.Result?.Id!=m.SourceJob)risk.Add("来源已有新版本");
            return new[]{"#"+m.Id,m.Name, Schedule.Display(m.Owner),Schedule.Display(m.Due),Schedule.StateLabel(m.State),
                string.Join("、",m.Depends.Select(d=>"#"+d)),m.Evidence,string.Join("、",risk),
                source?.Title??"", m.SourceJob==0?"":$"成果 #{m.SourceJob} · 第 {m.SourceRow} 行"};
        }).ToList();
        Workbook(output,"项目计划",["编号","事项","负责人","截止日期","状态","依赖","依据","风险与阻塞","关联目标","来源版本"],
            rows,Issues(p.Goals),p.Goals);
    }

    private static void Workbook(Stream output,string title,string[] header,List<string[]> rows,
        List<string[]> issues,IEnumerable<Goal> goals)
    {
        using var doc=SpreadsheetDocument.Create(output, SpreadsheetDocumentType.Workbook);
        var book=doc.AddWorkbookPart();
        var sheets=new S.Sheets();
        book.Workbook=new S.Workbook(sheets);
        var styles=book.AddNewPart<WorkbookStylesPart>();
        styles.Stylesheet=new S.Stylesheet(
            new S.Fonts(new S.Font(),new S.Font(new S.Bold(),new S.Color{Rgb="FFFFFFFF"})),
            new S.Fills(new S.Fill(new S.PatternFill{PatternType=S.PatternValues.None}),
                new S.Fill(new S.PatternFill{PatternType=S.PatternValues.Gray125}),
                new S.Fill(new S.PatternFill(new S.ForegroundColor{Rgb="FF2166AC"}){PatternType=S.PatternValues.Solid})),
            new S.Borders(new S.Border()),
            new S.CellStyleFormats(new S.CellFormat()),
            new S.CellFormats(new S.CellFormat(),new S.CellFormat(new S.Alignment{WrapText=true,Vertical=S.VerticalAlignmentValues.Top}){ApplyAlignment=true},
                new S.CellFormat{FontId=1,FillId=2,ApplyFont=true,ApplyFill=true}));
        void Sheet(string name, string[] keys,List<string[]> values)
        {
            var page=book.AddNewPart<WorksheetPart>();
            var data=new S.SheetData();
            var cols=new S.Columns();
            for(uint i=1;i<=keys.Length;i++)
            {
                var width=keys[i-1] switch
                {
                    "编号"=>10, "负责人" or "截止日期" or "状态" or "核对项"=>17,
                    "原文快照" or "依据"=>52, "事项" or "关联目标"=>38, _=>25
                };
                cols.Append(new S.Column{Min=i,Max=i,Width=width,CustomWidth=true});
            }
            var view=new S.SheetView(new S.Pane{VerticalSplit=1,TopLeftCell="A2",
                ActivePane=S.PaneValues.BottomLeft,State=S.PaneStateValues.Frozen}){WorkbookViewId=0};
            page.Worksheet=new S.Worksheet(new S.SheetViews(view),cols,data);
            uint n=0;
            foreach(var cells in values.Prepend(keys))
            {
                var row=new S.Row{RowIndex=++n};
                if(n==1){row.Height=23;row.CustomHeight=true;}
                for(int i=0;i<cells.Length;i++)
                {
                    // Inline strings prevent cells such as "=2+2" from becoming executable formulas.
                    row.Append(new S.Cell(new S.InlineString(new S.Text(Clean(cells[i])){Space=SpaceProcessingModeValues.Preserve}))
                        {DataType=S.CellValues.InlineString,CellReference=$"{(char)('A'+i)}{n}",StyleIndex=n==1?2U:1U});
                }
                data.Append(row);
            }
            page.Worksheet.Append(new S.AutoFilter{Reference=$"A1:{(char)('A'+keys.Length-1)}{n}"});
            sheets.Append(new S.Sheet{Name=name,Id=book.GetIdOfPart(page),SheetId=(uint)sheets.ChildElements.Count+1});
            page.Worksheet.Save();
        }
        Sheet(title,header,rows);
        if(issues.Count>0)Sheet("日期核对",["关联目标","核对项","不同说法","用户决定","原文快照"],issues);
        var sources=goals.SelectMany(g=>DateReview.Sources(g.Brief).Select(x=>new[]{g.Title,$"[{x.Key}]",x.Value})).ToList();
        if(sources.Count>0)Sheet("资料出处",["关联目标","编号","原文快照"],sources);
        book.Workbook.Save();
    }
}
