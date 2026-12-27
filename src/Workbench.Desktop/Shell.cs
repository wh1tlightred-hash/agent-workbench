using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.Wpf;
using System.ComponentModel;
using System.IO;
using System.Reflection;
using System.Text.Json;
using System.Windows;
using System.Windows.Media;
using Workbench.Core;
using Forms = System.Windows.Forms;

namespace Workbench.Desktop;

internal sealed class Shell : Window
{
    private readonly WebView2 web = new();
    private readonly LocalWorker worker = new();
    private readonly Forms.NotifyIcon tray = new();
    private readonly Island island;
    private Reply? latest;
    private bool quitting, ready, reminded;
    private static string Asset(string file)
    {
        using var stream = Assembly.GetExecutingAssembly()
            .GetManifestResourceStream("Workbench.Desktop.UI." + file) ?? throw new IOException(file);
        using var read = new StreamReader(stream);
        return read.ReadToEnd();
    }

    public Shell()
    {
        Title = "Agent Workbench   •   团队工作台";
        Width = Math.Min(1320, SystemParameters.WorkArea.Width);
        Height = Math.Min(860, SystemParameters.WorkArea.Height);
        MinWidth = 820;
        MinHeight = 580;
        WindowStartupLocation = WindowStartupLocation.CenterScreen;
        Content = web;
        island = new Island(Restore);
        var menu = new Forms.ContextMenuStrip();
        menu.Items.Add("打开工作台", null, (_, _) => Restore());
        menu.Items.Add("显示 / 隐藏悬浮窗", null, (_, _) => island.Toggle());
        menu.Items.Add(new Forms.ToolStripSeparator());
        menu.Items.Add("退出工作台", null, (_, _) => Quit());
        tray.Text = "Agent Workbench";
        tray.Icon = System.Drawing.Icon.ExtractAssociatedIcon(Environment.ProcessPath!);
        tray.ContextMenuStrip = menu;
        tray.DoubleClick += (_, _) => Restore();
        tray.Visible = true;
        Loaded += Initialize;
        Closing += CloseRequested;
        Application.Current.SessionEnding += (_, _) => quitting = true;
        Closed += (_, _) =>
        {
            quitting = true;
            island.Close();
            tray.Visible = false;
            tray.Dispose();
            web.Dispose();
            worker.Dispose();
        };
    }

    private async void Initialize(object sender, RoutedEventArgs e)
    {
        Loaded -= Initialize;
        try
        {
            await worker.Connect();
            var env = await CoreWebView2Environment.CreateAsync(userDataFolder: Path.Combine(Program.Root, "WebView"));
            await web.EnsureCoreWebView2Async(env);
            var core = web.CoreWebView2;
            core.Settings.AreDefaultContextMenusEnabled = false;
            core.Settings.AreDevToolsEnabled = false;
            core.Settings.IsStatusBarEnabled = false;
            core.Settings.AreHostObjectsAllowed = false;
            core.Settings.AreBrowserAcceleratorKeysEnabled = false;
            core.NavigationStarting += (_, ev) =>
            {
                if (ev.Uri != "about:blank" && !ev.Uri.StartsWith("data:text/html", StringComparison.OrdinalIgnoreCase))
                    ev.Cancel = true;
            };
            core.NewWindowRequested += (_, ev) => ev.Handled = true;
            core.PermissionRequested += (_, ev) => ev.State = CoreWebView2PermissionState.Deny;
            core.WebMessageReceived += FromPage;
            core.NavigateToString(Asset("index.html").Replace("/*STYLE*/", Asset("app.css") + "\n" + Asset("schedule.css"))
                .Replace("/*SCHEDULE*/", Asset("schedule.js"))
                .Replace("/*APPEARANCE*/", Asset("appearance.js"))
                .Replace("/*APP*/", Asset("app.js").Replace("<!--LOGO-->", Asset("mark.svg"))));
            ready = true;
            await worker.Read(Update);
        }
        catch (Exception ex)
        {
            if (quitting) return;
            var help = ex is WebView2RuntimeNotFoundException
                ? "缺少 Microsoft Edge WebView2 Runtime，请安装后重试。"
                : $"请重新启动工作台。若仍失败，请检查数据目录和 WebView2。\n{ex.GetType().Name}";
            MessageBox.Show(help, "工作台连接失败", MessageBoxButton.OK, MessageBoxImage.Warning);
            Quit();
        }
    }

    private async void FromPage(object? sender, CoreWebView2WebMessageReceivedEventArgs e)
    {
        if (quitting) return;
        try
        {
            using var message = JsonDocument.Parse(e.WebMessageAsJson);
            switch (message.RootElement.GetProperty("action").GetString())
            {
                case "island": island.Toggle(); break;
                case "openNode":
                    System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(
                        "https://nodejs.org/zh-cn/download") { UseShellExecute = true });
                    break;
                case "windowTheme":
                    int dark = message.RootElement.GetProperty("dark").GetBoolean() ? 1 : 0;
                    var accent = message.RootElement.GetProperty("accent").GetString()!;
                    island.SetTheme(message.RootElement.GetProperty("islandDark").GetBoolean(),
                        (Color)ColorConverter.ConvertFromString(accent));
                    DwmSetWindowAttribute(new System.Windows.Interop.WindowInteropHelper(this).Handle,
                        20, ref dark, sizeof(int));
                    break;
                case "quit": Quit(); break;
                case "import": await Import(message.RootElement.GetProperty("projectId").GetString()); break;
                case "actions":
                    var result = FindGoal(message.RootElement)?.Result;
                    if (result?.State == Phase.Done)
                        web.CoreWebView2.PostWebMessageAsJson(Wire.Write(new { actions = Deliverables.Actions(result.Output) }));
                    break;
                case "word": Export(message.RootElement, false); break;
                case "excel": Export(message.RootElement, true); break;
                case "projectExcel": Export(message.RootElement, true, true); break;
                case "copy": Clipboard.SetText(message.RootElement.GetProperty("text").GetString() ?? ""); break;
                default: await worker.Send(Wire.Write(message.RootElement)); break;
            }
        }
        catch (InvalidDataException ex) { if (!quitting) MessageBox.Show(ex.Message, Title); }
        catch (Exception) { if (!quitting) MessageBox.Show("操作未完成，请检查文件格式、占用和访问权限。", Title); }
    }

    [System.Runtime.InteropServices.DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr window, int attribute, ref int value, int size);

    private async Task Import(string? project)
    {
        var dialog = new Microsoft.Win32.OpenFileDialog
        {
            Filter = "本地资料|*.txt;*.md;*.csv;*.docx;*.xlsx;*.pdf",
            Multiselect=true, Title = "在本机预览资料（可多选）"
        };
        if (dialog.ShowDialog(this) != true) return;
        var selected = dialog.FileNames;
        var clips = await Task.Run(() => Materials.PreviewMany(selected));
        if (!quitting) web.CoreWebView2.PostWebMessageAsJson(Wire.Write(new { clips, project }));
    }

    private Goal? FindGoal(JsonElement command) => latest?.Projects
        .FirstOrDefault(p => p.Id == command.GetProperty("projectId").GetString())?.Goals
        .FirstOrDefault(g => g.Id == command.GetProperty("goalId").GetString());

    private void Export(JsonElement command, bool excel, bool plan=false)
    {
        var project=latest?.Projects.FirstOrDefault(p=>p.Id==command.GetProperty("projectId").GetString());
        if(project==null)return;
        var g = plan?null:FindGoal(command);
        if (!plan && g?.Result?.State!=Phase.Done) return;
        var pick = new Microsoft.Win32.SaveFileDialog
        {
            Filter = excel ? "Excel 工作簿|*.xlsx" : "Word 文档|*.docx",
            FileName = plan ? "项目计划.xlsx" : excel ? "行动清单.xlsx" : "交付总结.docx",
            AddExtension = true, OverwritePrompt = true
        };
        if (pick.ShowDialog(this) != true) return;
        using var buffer = new MemoryStream();
        if (plan)
            Deliverables.ProjectExcel(buffer,project);
        else if (excel)
            Deliverables.Excel(buffer, Wire.Read<List<string[]>>(command.GetProperty("rows").GetRawText()),g);
        else
            Deliverables.Word(buffer, g!.Title, g.Criteria, Deliverables.GoalText(g));
        var staging = pick.FileName + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            File.WriteAllBytes(staging, buffer.ToArray());
            File.Move(staging, pick.FileName, overwrite:true);
        }
        finally { File.Delete(staging); }
        web.CoreWebView2.PostWebMessageAsJson(Wire.Write(new { saved = true }));
    }

    private void Update(string state)
    {
        if (quitting) return;
        var response = latest = Wire.Read<Reply>(state);
        island.Update(response.Projects);
        web.CoreWebView2.PostWebMessageAsJson(state);
    }

    private void Restore(string? project = null, string? goal = null)
    {
        Show();
        if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal;
        Activate();
        if (project != null && ready)
            web.CoreWebView2.PostWebMessageAsJson(Wire.Write(new { openProject = project, openGoal = goal }));
    }

    private void CloseRequested(object? sender, CancelEventArgs args)
    {
        if (quitting || !ready) return;
        args.Cancel = true;
        Hide();
        if (reminded) return;
        reminded = true;
        tray.ShowBalloonTip(3000, "工作台在后台运行", "双击托盘图标返回，右键可退出。", Forms.ToolTipIcon.Info);
    }

    private void Quit() { quitting = true; Close(); }
}
