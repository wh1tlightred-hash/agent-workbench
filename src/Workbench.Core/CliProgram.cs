using System.Diagnostics;
using System.Text;
using System.Text.Json;
using static Workbench.Core.Wire;

namespace Workbench.Core;

// Resolve the same entry point for detection and invocation. Never shell out through a .cmd shim.
internal sealed record CliProgram(string FileName, string? Script)
{
    private static readonly Dictionary<Provider, (string Name, string Entry)> Tools = new()
    {
        [Provider.Codex] = ("codex", "@openai/codex/bin/codex.js"),
        [Provider.Claude] = ("claude", "@anthropic-ai/claude-code/cli.js"),
        [Provider.DeepSeekHarness] = ("dsh", "@deepseek-ai/dsh/lib/bin.js"),
        [Provider.WorkBuddy] = ("workbuddy", "workbuddy-cli/bin/workbuddy.mjs")
    };

    internal static Dictionary<Provider, bool> Detect() =>
        Tools.Keys.ToDictionary(provider => provider, provider => Resolve(provider) != null);

    private static string ToolDirectory(Provider provider) => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "AgentWorkbench", "tools",
        provider.ToString());

    private static List<string> Paths()
    {
        var paths = (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator)
            .Select(x => x.Trim('"', ' ')).Where(Path.IsPathFullyQualified).Distinct().ToList();
        if (OperatingSystem.IsWindows())
        {
            var appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
            if (Path.IsPathFullyQualified(appData)) paths.Add(Path.Combine(appData, "npm"));
            var programs = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
            if (Path.IsPathFullyQualified(programs)) paths.Add(Path.Combine(programs, "nodejs"));
        }
        return paths;
    }

    private static CliProgram? Resolve(Provider? provider)
    {
        var paths = Paths();
        var (name, entry) = provider == null ? ("npm", "npm/bin/npm-cli.js") : Tools[provider.Value];
        string? Find(string tool) => paths.Select(d => Path.Combine(d, tool + (OperatingSystem.IsWindows() ? ".exe" : "")))
            .FirstOrDefault(File.Exists);
        // Avoid collisions with WorkBuddy.exe (GUI) and the unrelated distributed shell dsh.
        if (provider is Provider.Codex or Provider.Claude && Find(name) is string native) return new(native, null);
        if (Find("node") is not string node) return null;
        if (provider is Provider.WorkBuddy or Provider.DeepSeekHarness)
            paths.Insert(0, ToolDirectory(provider.Value));
        var js = paths.Select(d => Path.Combine(d, "node_modules", entry)).FirstOrDefault(File.Exists);
        return js == null ? null : new(node, js);
    }

    internal static bool CanInstall => Resolve(null) != null;

    internal static async Task Setup(Provider provider, bool login, CancellationToken ct)
    {
        bool buddy = provider == Provider.WorkBuddy;
        Check(buddy || provider == Provider.DeepSeekHarness && !login, "此服务不支持快捷配置。");
        var runner = Resolve(login ? provider : null) ?? throw new InvalidDataException(
            login ? "请先安装 workbuddy-cli。" : "需要带 npm 的 Node.js，请完成安装后重新检测。");
        var directory = ToolDirectory(provider);
        Directory.CreateDirectory(directory);
        var pi = new ProcessStartInfo(runner.FileName)
        {
            UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = directory,
            RedirectStandardInput = true, RedirectStandardError = true, RedirectStandardOutput = true
        };
        pi.ArgumentList.Add(runner.Script!);
        if (login) pi.ArgumentList.Add("login");
        else
        {
            // No global installs, arbitrary package names, lifecycle scripts or shell commands.
            string package = buddy ? "workbuddy-cli@1.5.0" : "@deepseek-ai/dsh@0.3.0-rc.5";
            foreach (var arg in new[] { "install", "--prefix", directory, "--ignore-scripts", "--no-audit",
                "--no-fund", "--engine-strict", "--registry=https://registry.npmjs.org/", "--save-exact", package })
                pi.ArgumentList.Add(arg);
        }
        using var child = Process.Start(pi) ?? throw new InvalidDataException("无法启动 Node.js。");
        using var cancel = ct.Register(() => { try { child.Kill(true); } catch (Exception) { } });
        child.StandardInput.Close();
        var stdout = child.StandardOutput.BaseStream.CopyToAsync(Stream.Null, ct);
        var stderr = child.StandardError.BaseStream.CopyToAsync(Stream.Null, ct);
        await Task.WhenAll(stdout, stderr, child.WaitForExitAsync(ct));
        Check(child.ExitCode == 0 && Resolve(provider) != null, login
            ? "登录未完成。请在默认浏览器中完成 WorkBuddy 授权后重试。"
            : "安装失败，请检查网络、Node.js 版本和 npm 权限，也可自行安装命令行工具后重新检测。");
    }

    internal static ProcessStartInfo StartInfo(Member member, string directory)
    {
        var tool = Tools[member.Provider].Name;
        var command = Resolve(member.Provider) ?? throw new InvalidDataException(
            $"未检测到 {(member.Provider == Provider.WorkBuddy ? "workbuddy-cli" : tool)}，请检查「连接与权限」中的说明。");
        var pi = new ProcessStartInfo(command.FileName)
        {
            UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = directory,
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
            StandardInputEncoding = new UTF8Encoding(false), StandardOutputEncoding = Encoding.UTF8
        };
        if (command.Script != null) pi.ArgumentList.Add(command.Script);
        string[] args = member.Provider switch
        {
            Provider.Codex => ["exec", "--ephemeral", "--ignore-user-config", "--skip-git-repo-check", "--sandbox",
                "read-only", "-c", "features.shell_tool=false", "-c", "web_search=\"disabled\"",
                "--output-last-message", Path.Combine(directory, "reply.txt")],
            Provider.Claude => ["--print", "--output-format", "text", "--tools", "", "--strict-mcp-config",
                "--mcp-config", "{\"mcpServers\":{}}", "--no-session-persistence", "--setting-sources", ""],
            Provider.DeepSeekHarness => ["headless", "--permission-mode", "read-only", "--approval-policy", "never"],
            Provider.WorkBuddy => ["--print", "--json", "--session-id", "wb_" + Id()],
            _ => throw new InvalidDataException("不支持此命令行工具。")
        };
        foreach (var arg in args) pi.ArgumentList.Add(arg);
        if (member.Provider == Provider.DeepSeekHarness) pi.Environment["DSH_PERMISSION_MODE"] = "read-only";
        else if (member.Model != "")
        {
            pi.ArgumentList.Add("--model");
            pi.ArgumentList.Add(member.Model);
        }
        if (member.Provider is Provider.Codex or Provider.DeepSeekHarness) pi.ArgumentList.Add("-");
        return pi;
    }

    internal static string ReadWorkBuddy(string text)
    {
        try
        {
            using var doc = JsonDocument.Parse(text);
            var root = doc.RootElement;
            if (root.ValueKind == JsonValueKind.Object && root.TryGetProperty("ok", out var ok) &&
                ok.ValueKind == JsonValueKind.True && root.TryGetProperty("data", out var data) &&
                data.ValueKind == JsonValueKind.Object && data.TryGetProperty("text", out var answer) &&
                answer.ValueKind == JsonValueKind.String) return answer.GetString()!;
        }
        catch (JsonException) { }
        throw new InvalidDataException("WorkBuddy 返回格式无效，请检查 workbuddy-cli 版本和登录状态。");
    }
}
