using System.Text;

namespace Workbench.Core;

public static class Worker
{
    public static async Task Serve(Stream input, Stream output, string database, ISecrets keys)
    {
        var utf8 = new UTF8Encoding(false);
        using var reader = new StreamReader(input, utf8, leaveOpen: true);
        using var writer = new StreamWriter(output, utf8, leaveOpen: true) { AutoFlush = true };
        using var store = new Store(database);
        using var controller = new Coordinator(store, keys, new ModelAgent());
        var push = Task.Run(async () =>
        {
            await foreach (string state in controller.Updates.ReadAllAsync())
                await writer.WriteLineAsync(state);
        });
        try
        {
            while (await reader.ReadLineAsync() is { } message)
                controller.Execute(message);
        }
        finally
        {
            controller.Dispose();
            await push;
        }
    }
}
