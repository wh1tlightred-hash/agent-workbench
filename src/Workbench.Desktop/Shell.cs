using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.Wpf;
using System.ComponentModel;
using System.IO;
using System.Reflection;
using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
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
            core.NavigateToString(Asset("index.html").Replace("/*STYLE*/", Asset("app.css"))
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
                case "quit": Quit(); break;
                case "import": await Import(message.RootElement.GetProperty("projectId").GetString()); break;
                case "actions":
                    var result = FindGoal(message.RootElement)?.Result;
                    if (result?.State == Phase.Done)
                        web.CoreWebView2.PostWebMessageAsJson(Wire.Write(new { actions = Deliverables.Actions(result.Output) }));
                    break;
                case "word": Export(message.RootElement, false); break;
                case "excel": Export(message.RootElement, true); break;
                case "copy": Clipboard.SetText(message.RootElement.GetProperty("text").GetString() ?? ""); break;
                default: await worker.Send(Wire.Write(message.RootElement)); break;
            }
        }
        catch (InvalidDataException ex) { if (!quitting) MessageBox.Show(ex.Message, Title); }
        catch (Exception) { if (!quitting) MessageBox.Show("操作未完成，请检查文件格式、占用和访问权限。", Title); }
    }

    private async Task Import(string? project)
    {
        var dialog = new Microsoft.Win32.OpenFileDialog
        {
            Filter = "本地资料|*.txt;*.md;*.csv;*.docx;*.xlsx;*.pdf",
            Title = "选择资料以在本机预览"
        };
        if (dialog.ShowDialog(this) != true) return;
        var selected = dialog.FileName;
        var clips = await Task.Run(() => Materials.Preview(selected));
        if (!quitting) web.CoreWebView2.PostWebMessageAsJson(Wire.Write(new { clips, project }));
    }

    private Goal? FindGoal(JsonElement command) => latest?.Projects
        .FirstOrDefault(p => p.Id == command.GetProperty("projectId").GetString())?.Goals
        .FirstOrDefault(g => g.Id == command.GetProperty("goalId").GetString());

    private void Export(JsonElement command, bool excel)
    {
        var g = FindGoal(command);
        if (g?.Result is not { State: Phase.Done } job) return;
        var pick = new Microsoft.Win32.SaveFileDialog
        {
            Filter = excel ? "Excel 工作簿|*.xlsx" : "Word 文档|*.docx",
            FileName = excel ? "行动清单.xlsx" : "交付总结.docx",
            AddExtension = true, OverwritePrompt = true
        };
        if (pick.ShowDialog(this) != true) return;
        using var buffer = new MemoryStream();
        if (excel)
            Deliverables.Excel(buffer, Wire.Read<List<string[]>>(command.GetProperty("rows").GetRawText()));
        else
            Deliverables.Word(buffer, g.Title, g.Criteria, job.Output);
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

internal sealed class Island : Window
{
    private readonly TextBlock info = new() { FontSize = 13, FontWeight = FontWeights.SemiBold,
        Foreground = Brushes.White, VerticalAlignment = VerticalAlignment.Center };
    private readonly Action<string?, string?> open;
    private string? project, goal;
    private Point? origin;
    public Island(Action<string?, string?> onOpen)
    {
        open = onOpen;
        WindowStyle = WindowStyle.None;
        Background = Brushes.Transparent;
        AllowsTransparency = true;
        Topmost = true;
        ResizeMode = ResizeMode.NoResize;
        ShowInTaskbar = false;
        ShowActivated = false;
        SizeToContent = SizeToContent.WidthAndHeight;
        Left = Math.Max(0, SystemParameters.WorkArea.Width / 2 - 110);
        Top = 12;
        var row = new StackPanel { Orientation = Orientation.Horizontal };
        row.Children.Add(info);
        var close = new TextBlock { Text = "×", Cursor = Cursors.Hand,
            Foreground = Brushes.LightGray, Margin = new Thickness(18,0,0,0), FontSize = 16 };
        close.MouseLeftButtonDown += (_, e) => { e.Handled = true; Hide(); };
        row.Children.Add(close);
        Content = new Border { Background = new SolidColorBrush(Color.FromRgb(31,34,46)),
            Padding = new Thickness(18,10,15,10), CornerRadius = new CornerRadius(24), Child = row };
        MouseLeftButtonDown += (_, e) => { origin = e.GetPosition(this); CaptureMouse(); };
        MouseMove += (_, e) =>
        {
            if (origin is not { } start || e.LeftButton != MouseButtonState.Pressed ||
                (start - e.GetPosition(this)).Length < 4) return;
            origin = null;
            ReleaseMouseCapture();
            DragMove();
        };
        MouseLeftButtonUp += (_, _) =>
        {
            if (origin == null) return;
            origin = null;
            ReleaseMouseCapture();
            open(project, goal);
        };
    }

    public void Toggle() { if (IsVisible) Hide(); else Show(); }

    public void Update(List<Project> projects)
    {
        var goals = projects.SelectMany(p => p.Goals.Select(g => new { p, g })).ToList();
        var jobs = goals.SelectMany(x => x.g.Jobs).ToList();
        int running = jobs.Count(j => j.State == Phase.Running);
        int review = goals.Count(x => !x.g.Accepted && x.g.Result?.State == Phase.Done);
        int failed = jobs.Count(j => j.State is Phase.Failed or Phase.Stopped);
        var top = goals.OrderByDescending(x => x.g.Jobs.Any(j => j.State == Phase.Failed))
            .ThenByDescending(x => !x.g.Accepted && x.g.Result?.State == Phase.Done)
            .ThenByDescending(x => x.g.Jobs.Any(j => j.State == Phase.Running))
            .FirstOrDefault();
        project = top?.p.Id;
        goal = top?.g.Id;
        info.Text = $"◈   {running} 执行中     {review} 待验收" + (failed > 0 ? $"     {failed} 需处理" : "");
        info.Foreground = failed > 0 || review > 0 ? Brushes.PeachPuff : Brushes.White;
        ToolTip = top?.g.Title ?? "打开工作台";
    }
}
