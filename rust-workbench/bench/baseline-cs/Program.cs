using System.Diagnostics;
using System.Text.Json;
using Workbench.Core;

if (args.Length != 1) throw new InvalidDataException("usage: StoreBench <generated-fixture.json>");
var project = Wire.Read<Project>(File.ReadAllText(args[0]));
var expected = project.Team.Members.Length;
if (expected is not (8 or 64) || project.Goals.Count!=1 || project.Goals[0].Jobs.Count!=expected+1)
    throw new InvalidDataException("invalid study fixture");
var tmp = Directory.CreateTempSubdirectory("awb-cs-store-bench-");
var db = Path.Combine(tmp.FullName, "bench.sqlite");
try
{
    const int warmup=5, samples=30;
    var writes = new List<double>(); var loads = new List<double>();
    using(var store = new Store(db))
    {
        for(int i=0;i<warmup+samples;i++)
        {
            project.Goals[0].Jobs[0].Attempt = i+1;
            var t=Stopwatch.StartNew(); store.Save(project); t.Stop();
            if(i>=warmup) writes.Add(t.Elapsed.TotalMilliseconds);
        }
    }
    for(int i=0;i<warmup+samples;i++)
    {
        var t=Stopwatch.StartNew();
        using var reader = new Store(db);
        var restored = reader.Load().Single(); t.Stop();
        if(Wire.Write(restored)!=Wire.Write(project) || restored.Team.Members.Length!=expected ||
           restored.Goals[0].Jobs.Count!=expected+1 || restored.Goals[0].Jobs[0].Attempt!=warmup+samples) throw new InvalidDataException("lost snapshot");
        if(i>=warmup) loads.Add(t.Elapsed.TotalMilliseconds);
    }
    Console.WriteLine(JsonSerializer.Serialize(new {
        implementation="C# legacy Store", members=expected, samples, warmup,
        save_ms=writes, open_load_ms=loads, payload_bytes=System.Text.Encoding.UTF8.GetByteCount(Wire.Write(project)),
        runtime=Environment.Version.ToString()}));
}
finally { tmp.Delete(true); }
