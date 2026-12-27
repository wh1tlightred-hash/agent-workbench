using System.Text.RegularExpressions;

namespace Workbench.Core;

public record DateClaim(string Source, string Date);
public record Decision(string Answer, DateTimeOffset At);
public record DateQuestion(string Topic, DateClaim[] Claims)
{
    public List<Decision> Decisions { get; init; } = [];
}

public static class DateReview
{
    private static readonly Regex Marker = new(@"^\[S(?<id>\d{1,5})\][ \t]*",RegexOptions.Multiline);
    private static readonly Regex Event = new("验收|上线|交付|联调|开工|完工|发布|投产|签约|发货|交接|试运行|截止");
    private static readonly Regex Date = new(
        @"(?<!\d)(?:(?<year>[0-9]{4})\s*[年./-]\s*)?(?<month>[0-9]{1,2})\s*[月./-]\s*(?<day>[0-9]{1,2})\s*日?(?!\d)");

    public static Dictionary<string,string> Sources(string brief)
    {
        var hits=Marker.Matches(brief);
        var result=new Dictionary<string,string>();
        for (int i=0;i<hits.Count;i++)
        {
            var hit=hits[i];
            string id="S"+hit.Groups["id"].Value;
            int end=i+1<hits.Count?hits[i+1].Index:brief.Length;
            var content=brief[(hit.Index+hit.Length)..end].Trim();
            result.TryAdd(id,content);
        }
        return result;
    }

    // Conservative, local candidates only. Never pass a guessed date to the scheduler.
    public static List<DateQuestion> Find(string brief)
    {
        var topics=new Dictionary<string,List<DateClaim>>();
        foreach(var (id,text) in Sources(brief))
        {
            var lines=text.Split('\n',2);
            string body=lines.Length==2?lines[1]:text;
            bool csv=lines.Length==2 && lines[0].Contains(".csv",StringComparison.OrdinalIgnoreCase);
            foreach(var sentence in Regex.Split(body,csv?@"[\r\n]":@"[。！？；;\r\n，,]"))
            {
                var events=Event.Matches(sentence);
                if(events.Count==0)continue;
                foreach(Match date in Date.Matches(sentence))
                {
                    var year=date.Groups["year"].Value;
                    if(year=="" && !date.Value.Contains('月')) continue;
                    int y=year==""?2000:int.Parse(year), month=int.Parse(date.Groups["month"].Value);
                    int day=int.Parse(date.Groups["day"].Value);
                    if(y==0 || month is <1 or >12 || day<1 || day>DateTime.DaysInMonth(y,month))continue;
                    var topic=events.MinBy(e=>Math.Abs(e.Index-date.Index)+(e.Value=="截止"?12:0))!;
                    if(Math.Abs(topic.Index-date.Index)>38)continue;
                    if(!topics.TryGetValue(topic.Value,out var claims))topics[topic.Value]=claims=[];
                    var value=year==""?$"{month}月{day}日":$"{y:D4}-{month:D2}-{day:D2}";
                    var entry=new DateClaim(id,value);
                    if(!claims.Contains(entry))claims.Add(entry);
                }
            }
        }
        return topics.Where(t=>t.Value.Select(c=>c.Source).Distinct().Count()>1 &&
            t.Value.Select(c=>c.Date).Distinct().Count()>1)
            .Select(t=>new DateQuestion(t.Key+"日期",t.Value.ToArray())).ToList();
    }

    public static string[] Summary(Goal goal) => goal.Questions.Select(q=>
        q.Topic+" · "+string.Join("、",q.Claims.Select(c=>$"{c.Date} [{c.Source}]"))+" · "+
        (q.Decisions.LastOrDefault() is { } d ? "用户决定："+d.Answer : "待确认")).ToArray();
}
