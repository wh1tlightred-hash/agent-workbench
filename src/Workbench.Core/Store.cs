using Microsoft.Data.Sqlite;

namespace Workbench.Core;

public interface ISecrets
{
    string Load(string project, string endpoint);
    void Save(string project, string endpoint, string value);
}

public sealed class Store : IDisposable
{
    private readonly SqliteConnection db;

    public Store(string path)
    {
        db = new(new SqliteConnectionStringBuilder { DataSource = path, Pooling = false }.ToString());
        db.Open();
        using var init = db.CreateCommand();
        init.CommandText = """
            PRAGMA journal_mode=WAL;
            PRAGMA synchronous=FULL;
            PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, snapshot TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS preferences (name TEXT PRIMARY KEY, value TEXT NOT NULL);
            """;
        init.ExecuteNonQuery();
    }

    public Appearance LoadAppearance()
    {
        using var cmd = db.CreateCommand();
        cmd.CommandText = "SELECT value FROM preferences WHERE name='appearance'";
        return cmd.ExecuteScalar() is string saved ? Wire.Read<Appearance>(saved) : new Appearance();
    }

    public void SaveAppearance(Appearance value)
    {
        value.Validate();
        using var cmd = db.CreateCommand();
        cmd.CommandText = "INSERT OR REPLACE INTO preferences(name,value) VALUES('appearance',$value)";
        cmd.Parameters.AddWithValue("$value", Wire.Write(value));
        cmd.ExecuteNonQuery();
    }

    public List<Project> Load()
    {
        using var cmd = db.CreateCommand();
        cmd.CommandText = "SELECT snapshot FROM projects ORDER BY rowid DESC";
        using var rows = cmd.ExecuteReader();
        var result = new List<Project>();
        while (rows.Read()) result.Add(Wire.Read<Project>(rows.GetString(0)));
        return result;
    }

    // One committed transition at a time. An interrupted write cannot leave a partial team/plan.
    public void Save(Project project)
    {
        using var cmd = db.CreateCommand();
        cmd.CommandText = """
            INSERT INTO projects(id, snapshot) VALUES($id, $snapshot)
            ON CONFLICT(id) DO UPDATE SET snapshot=excluded.snapshot
            """;
        cmd.Parameters.AddWithValue("$id", project.Id);
        cmd.Parameters.AddWithValue("$snapshot", Wire.Write(project));
        cmd.ExecuteNonQuery();
    }

    public void Delete(string id)
    {
        using var cmd = db.CreateCommand();
        cmd.CommandText = "DELETE FROM projects WHERE id=$id";
        cmd.Parameters.AddWithValue("$id", id);
        cmd.ExecuteNonQuery();
    }

    public void Dispose() => db.Dispose();
}
