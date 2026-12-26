using System.IO.Compression;
using System.Text;
using DocumentFormat.OpenXml.Packaging;
using UglyToad.PdfPig;
using UglyToad.PdfPig.DocumentLayoutAnalysis.TextExtractor;
using S = DocumentFormat.OpenXml.Spreadsheet;
using W = DocumentFormat.OpenXml.Wordprocessing;

namespace Workbench.Core;

public record Clip(string Place, string Text);

public static class Materials
{
    private static readonly OpenSettings Options = new() { MaxCharactersInPart = 24_000_000 };

    // All previews are local. Only the lines checked by the user become part of a goal.
    public static List<Clip> Preview(string path)
    {
        var file = new FileInfo(path);
        Wire.Check(file.Length <= 20_000_000, "单个文件请控制在 20 MB 内。");
        using var input = File.OpenRead(path);
        var ext = file.Extension.ToLowerInvariant();
        if (ext is ".docx" or ".xlsx")
        {
            using (var zip = new ZipArchive(input, ZipArchiveMode.Read, leaveOpen:true))
                Wire.Check(zip.Entries.Count <= 5000 && zip.Entries.Sum(e => e.Length) < 80_000_000,
                    "解压后的文档过大，请另存所需内容后再导入。");
            input.Position = 0;
        }
        IEnumerable<Clip> items = ext switch
        {
            ".docx" => Word(input), ".xlsx" => Excel(input), ".pdf" => Pdf(input),
            ".txt" or ".md" or ".csv" => Lines(input),
            _ => throw new InvalidDataException("不支持这种文件格式。")
        };
        List<Clip> result = [];
        int chars = 0;
        foreach (var item in items)
        {
            for (int offset = 0; offset < item.Text.Length; offset += 1600)
            {
                string text = item.Text.Substring(offset, Math.Min(1600, item.Text.Length - offset)).Trim();
                if (text.Length == 0) continue;
                chars += text.Length;
                Wire.Check(chars <= 500_000 && result.Count < 2500, "内容过长，请按章节或工作表拆分。");
                var place = item.Text.Length <= 1600 ? item.Place : $"{item.Place} ({offset / 1600 + 1})";
                result.Add(new Clip($"{file.Name} · {place}", text));
            }
        }
        Wire.Check(result.Count > 0, "没有提取到文字。扫描件请先进行 OCR，表格请保留单元格值。");
        return result;
    }

    private static IEnumerable<Clip> Word(Stream input)
    {
        using var doc = WordprocessingDocument.Open(input, false, Options);
        var paragraphs = doc.MainDocumentPart?.Document?.Body?.Descendants<W.Paragraph>() ?? [];
        int index = 0;
        foreach (var p in paragraphs)
            yield return new Clip($"第 {++index} 段", string.Concat(p.Descendants<W.Text>().Select(t => t.Text)));
    }

    private static IEnumerable<Clip> Excel(Stream input)
    {
        using var book = SpreadsheetDocument.Open(input, false, Options);
        var wb = book.WorkbookPart ?? throw new InvalidDataException("无法打开工作簿。");
        var strings = wb.SharedStringTablePart?.SharedStringTable?.Elements<S.SharedStringItem>()
            .Select(s => s.InnerText).ToArray() ?? [];
        foreach (var sheet in wb.Workbook?.Descendants<S.Sheet>() ?? [])
        {
            if (sheet.State?.Value == S.SheetStateValues.Hidden || sheet.State?.Value == S.SheetStateValues.VeryHidden) continue;
            if (sheet.Id?.Value is not string id || wb.GetPartById(id) is not WorksheetPart part) continue;
            foreach (var row in part.Worksheet?.Descendants<S.Row>() ?? [])
            {
                if (row.Hidden?.Value == true) continue;
                var values = new List<string>();
                foreach (var cell in row.Elements<S.Cell>())
                {
                    string? text = cell.CellValue?.Text ?? cell.InlineString?.InnerText;
                    if (cell.DataType?.Value == S.CellValues.SharedString && int.TryParse(text, out var n))
                        text = strings.ElementAtOrDefault(n);
                    if (cell.CellFormula != null) text = text == null ? "公式无缓存值" : text + "（公式缓存）";
                    if (!string.IsNullOrWhiteSpace(text)) values.Add($"{cell.CellReference?.Value}={text}");
                }
                yield return new Clip($"{sheet.Name?.Value} 第 {row.RowIndex?.Value} 行", string.Join("　", values));
            }
        }
    }

    private static IEnumerable<Clip> Pdf(Stream input)
    {
        using var pdf = PdfDocument.Open(input);
        Wire.Check(pdf.NumberOfPages <= 300, "PDF 超过 300 页，请先拆分。");
        foreach (var page in pdf.GetPages())
            yield return new Clip($"第 {page.Number} 页", ContentOrderTextExtractor.GetText(page));
    }

    private static IEnumerable<Clip> Lines(Stream input)
    {
        using var reader = new StreamReader(input, new UTF8Encoding(false, true), true);
        int index = 0;
        while (reader.ReadLine() is { } line)
            yield return new Clip($"第 {++index} 行", line);
    }
}
