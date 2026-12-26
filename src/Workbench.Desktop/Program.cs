using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Security.Cryptography;
using System.Text;
using System.Windows;
using Workbench.Core;

namespace Workbench.Desktop;

internal static class Program
{
    internal static readonly string Root = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "AgentWorkbench");

    [STAThread]
    public static int Main(string[] args)
    {
        Directory.CreateDirectory(Root);
        if (args is ["--worker", var name] && Guid.TryParseExact(name, "N", out _))
        {
            try { RunAgent(name).GetAwaiter().GetResult(); return 0; }
            catch (Exception) { return 1; }
        }
        using var singleton = new Mutex(true, @"Local\AgentWorkbench.058A3F38", out var first);
        if (!first)
        {
            MessageBox.Show("工作台已运行，请双击系统托盘图标。", "Agent Workbench");
            return 0;
        }
        var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
        return app.Run(new Shell());
    }

    private static async Task RunAgent(string name)
    {
        using var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut,
            PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        await pipe.ConnectAsync(12000);
        await Worker.Serve(pipe, pipe, Path.Combine(Root, "workspace.sqlite"), new SecretStore());
    }
}

internal sealed class SecretStore : ISecrets
{
    private static string Location(string id, string url)
    {
        var hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(url)));
        return Path.Combine(Program.Root, $"{id}-{hash}.bin");
    }

    public string Load(string project, string endpoint)
    {
        var path = Location(project, endpoint);
        if (!File.Exists(path)) return "";
        try
        {
            return Encoding.UTF8.GetString(ProtectedData.Unprotect(File.ReadAllBytes(path), null,
                DataProtectionScope.CurrentUser));
        }
        catch (CryptographicException) { throw new InvalidDataException("密钥无法解锁，请在项目设置中重新保存。"); }
    }

    public void Save(string project, string endpoint, string value)
    {
        var path = Location(project, endpoint);
        if (value == "") { File.Delete(path); return; }
        File.WriteAllBytes(path, ProtectedData.Protect(Encoding.UTF8.GetBytes(value), null,
            DataProtectionScope.CurrentUser));
    }
}

internal sealed class LocalWorker : IDisposable
{
    private readonly string name = Guid.NewGuid().ToString("N");
    private NamedPipeServerStream? pipe;
    private Process? child;
    private StreamWriter? writer;
    private readonly SemaphoreSlim sendLock = new(1);

    public async Task Connect()
    {
        pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
            PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        var start = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false, CreateNoWindow = true };
        if (Path.GetFileNameWithoutExtension(start.FileName).Equals("dotnet", StringComparison.OrdinalIgnoreCase))
            start.ArgumentList.Add(typeof(Program).Assembly.Location);
        start.ArgumentList.Add("--worker");
        start.ArgumentList.Add(name);
        child = Process.Start(start) ?? throw new IOException("无法启动调度器。");
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        await pipe.WaitForConnectionAsync(timeout.Token);
        writer = new StreamWriter(pipe, new UTF8Encoding(false), leaveOpen:true) { AutoFlush = true };
    }

    public async Task Read(Action<string> receive)
    {
        using var reader = new StreamReader(pipe!, Encoding.UTF8, leaveOpen:true);
        while (await reader.ReadLineAsync() is { } state) receive(state);
        throw new IOException("调度器已断开。");
    }

    public async Task Send(string line)
    {
        await sendLock.WaitAsync();
        try { await writer!.WriteLineAsync(line); }
        finally { sendLock.Release(); }
    }

    public void Dispose()
    {
        pipe?.Dispose();
        if (child != null && !child.WaitForExit(1800)) child.Kill(entireProcessTree: true);
        child?.Dispose();
    }
}
