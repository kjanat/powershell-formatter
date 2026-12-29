// Development reference only. Snapshot records as they arrive, before
// formatting, stream merging or subsequent mutation of a container.
using System;
using System.Collections.Generic;
using System.Collections;
using System.Globalization;
using System.Management.Automation;
using System.Management.Automation.Host;
using System.Management.Automation.Runspaces;

public sealed class Capture : PSHost
{
    private int used;
    private int? exitCode;
    public override void SetShouldExit(int code) => exitCode = code;
    public override CultureInfo CurrentCulture => CultureInfo.CurrentCulture;
    public override CultureInfo CurrentUICulture => CultureInfo.CurrentUICulture;
    public override Guid InstanceId { get; } = Guid.NewGuid();
    public override string Name => "ExecutionOracle";
    public override Version Version => new Version(1, 0);
    public override PSHostUserInterface UI => null;
    public override void EnterNestedPrompt() => throw new NotSupportedException();
    public override void ExitNestedPrompt() => throw new NotSupportedException();
    public override void NotifyBeginApplication() {}
    public override void NotifyEndApplication() {}

    private static object Typed(object value, int depth = 0)
    {
        if (depth > 32) throw new NotSupportedException("Cyclic or deep fixture");
        if (value is PSObject ps) value = ps.BaseObject;
        if (value == null) return new { type = "Null" };
        string type = value.GetType().Name;
        if (value is Array array) {
            var items = new List<object>();
            foreach (object item in array) items.Add(Typed(item, depth + 1));
            var lengths = new int[array.Rank];
            var lowerBounds = new int[array.Rank];
            for (int i = 0; i < array.Rank; i++) {
                lengths[i] = array.GetLength(i);
                lowerBounds[i] = array.GetLowerBound(i);
            }
            return new { type = "Array", element = array.GetType().GetElementType().Name,
                         lengths, lowerBounds, items };
        }
        if (value is IDictionary map) {
            if (map.GetType() != typeof(Hashtable) &&
                map.GetType() != typeof(System.Collections.Specialized.OrderedDictionary))
                throw new NotSupportedException("Unsupported dictionary: " + type);
            var keys = new List<string>();
            foreach (string key in map.Keys) keys.Add(key);
            if (value is Hashtable) keys.Sort(StringComparer.Ordinal);
            var entries = new List<object>();
            foreach (string key in keys) entries.Add(new { key, value = Typed(map[key], depth + 1) });
            return new { type, entries };
        }
        if (value is string || value is bool) return new { type, value };
        if (value is byte or sbyte or short or ushort or int or uint or long or ulong or float or double or decimal)
            return new { type, value = ((IFormattable)value).ToString(null, CultureInfo.InvariantCulture) };
        throw new NotSupportedException("Unsupported fixture value: " + type);
    }

    private readonly List<object> records = new List<object>();
    private Exception captureError;

    private void Observe<T>(PSDataCollection<T> channel, Func<T, object> project)
    {
        channel.DataAdded += (_, e) => {
            lock (records) {
                try { records.Add(project(channel[e.Index])); }
                catch (Exception ex) { captureError = ex; }
            }
        };
    }

    public object Run(string source, string[] input)
    {
        if (System.Threading.Interlocked.Exchange(ref used, 1) != 0)
            throw new InvalidOperationException("Capture is single-use");
        using var session = RunspaceFactory.CreateRunspace(this);
        session.Open();
        using var shell = PowerShell.Create();
        shell.Runspace = session;
        shell.AddScript(source);
        using var output = new PSDataCollection<PSObject>();
        Observe(output, x => new { stream = "success", value = Typed(x) });
        Observe(shell.Streams.Warning, x => new { stream = "warning", message = x.Message });
        Observe(shell.Streams.Debug, x => new { stream = "debug", message = x.Message });
        Observe(shell.Streams.Verbose, x => new { stream = "verbose", message = x.Message });
        Observe(shell.Streams.Information, x => new { stream = "information", value = Typed(x.MessageData) });
        Observe(shell.Streams.Error, x => new { stream = "error", id = x.FullyQualifiedErrorId, message = x.Exception.Message });
        Observe(shell.Streams.Progress, x => new { stream = "progress", activity = x.Activity,
            activityId = x.ActivityId, parentId = x.ParentActivityId, kind = x.RecordType.ToString(),
            currentOperation = x.CurrentOperation, secondsRemaining = x.SecondsRemaining,
            status = x.StatusDescription, percent = x.PercentComplete });

        object termination;
        try {
            shell.Invoke<PSObject>(input, output);
            termination = new { kind = exitCode.HasValue ? "exit" : "completed", status = exitCode ?? 0 };
        } catch (RuntimeException error) {
            termination = new { kind = "throw", status = 1, id = error.ErrorRecord.FullyQualifiedErrorId };
        }
        if (captureError != null) throw captureError;
        return new { records = records.ToArray(), termination };
    }
}
