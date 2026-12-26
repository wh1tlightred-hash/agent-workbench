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
        "表头严格使用 |事项|负责人|截止日期|状态|依据| 。每行 5 列，不确定写待确认，禁止虚构责任人或日期。";

    public static readonly string[] Header = ["事项","负责人","截止日期","状态","依据"];

    public static List<string[]> Actions(string text)
    {
        var rows = new List<string[]>();
        bool found = false;
        foreach (var raw in text.Split('\n'))
        {
            var line = raw.Trim();
            var parts = line.Trim('|').Split('|', StringSplitOptions.TrimEntries);
            if (parts.SequenceEqual(Header)) { found = true; continue; }
            if (!found) continue;
            if (parts.Length != Header.Length) { found = false; continue; }
            if (parts.All(s => s.Trim(':','-',' ') == "")) continue;
            rows.Add(parts);
        }
        return rows;
    }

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
        foreach (var line in text.Split('\n'))
        {
            var trimmed = line.TrimEnd();
            Paragraph(trimmed.TrimStart('#',' '),bold:trimmed.StartsWith('#'));
        }
        main.Document.Save();
    }

    public static void Excel(Stream output, List<string[]> rows)
    {
        Wire.Check(rows.Count is > 0 and <= 500 && rows.All(r=>r.Length==Header.Length &&
            r.All(c=>c.Length <= 2000)), "请检查清单列数与内容，最多 500 项。");
        using var doc = SpreadsheetDocument.Create(output, SpreadsheetDocumentType.Workbook);
        var book = doc.AddWorkbookPart();
        book.Workbook = new S.Workbook();
        var page = book.AddNewPart<WorksheetPart>();
        var data = new S.SheetData();
        var cols = new S.Columns();
        int[] widths = [52,19,19,18,48];
        for (uint i = 1; i <= widths.Length; i++)
            cols.Append(new S.Column { Min=i,Max=i,Width=widths[i-1],CustomWidth=true });
        var sheetView = new S.SheetView(new S.Pane { VerticalSplit=1, TopLeftCell="A2",
            ActivePane=S.PaneValues.BottomLeft, State=S.PaneStateValues.Frozen }) { WorkbookViewId=0 };
        page.Worksheet = new S.Worksheet(new S.SheetViews(sheetView), cols, data);
        uint n = 0;
        foreach (var values in rows.Prepend(Header))
        {
            var row = new S.Row { RowIndex=++n };
            for (var i=0;i<values.Length;i++)
            {
                // Never treat model/user text as spreadsheet formulas.
                row.Append(new S.Cell(new S.InlineString(new S.Text(Clean(values[i]))))
                    { DataType=S.CellValues.InlineString, CellReference=$"{(char)('A'+i)}{n}" });
            }
            data.Append(row);
        }
        page.Worksheet.Append(new S.AutoFilter { Reference=$"A1:E{n}" });
        book.Workbook.Append(new S.Sheets(new S.Sheet { Name="行动清单", Id=book.GetIdOfPart(page), SheetId=1 }));
        page.Worksheet.Save();
        book.Workbook.Save();
    }
}
