using System;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;

// Keep the timeout independent of PowerShell's runspace and pipeline threads.
public static class Worker
{
    // Drift detection only. The offline reader checks the same bytes.
    public static string Fingerprint(string path)
    {
        ulong hash = 14695981039346656037UL;
        foreach (byte b in File.ReadAllBytes(path))
            hash = unchecked((hash ^ b) * 1099511628211UL);
        return hash.ToString("x16");
    }

    public static bool PrivateGroup => OperatingSystem.IsLinux() &&
        File.Exists("/usr/bin/setsid") && File.Exists("/bin/sh") && Directory.Exists("/proc/self/fd");

    // A worker can exit before its descendants. Keep a group member alive
    // until cleanup, so no PID lookup or signal to a reused ID is needed.
    // stdin controls the group lifetime. A separate pipe carries the worker
    // status, independently of stdout and stderr held by descendants.
    private static void Supervise(ProcessStartInfo info, AnonymousPipeServerStream status)
    {
        var executable = info.FileName;
        var arguments = info.ArgumentList.ToArray();
        info.FileName = "/usr/bin/setsid";
        info.RedirectStandardInput = true;
        info.ArgumentList.Clear();
        info.ArgumentList.Add("/bin/sh");
        info.ArgumentList.Add("-c");
        info.ArgumentList.Add(@"
            fd=$1
            shift
            ( ""$@"" </dev/null; echo $? >""/proc/self/fd/$fd"" ) &
            exec >/dev/null 2>&1
            read -r done
            kill -KILL 0
        ");
        info.ArgumentList.Add("execution-group");
        info.ArgumentList.Add(status.GetClientHandleAsString());
        info.ArgumentList.Add(executable);
        foreach (var argument in arguments) info.ArgumentList.Add(argument);
    }

    public static string Run(ProcessStartInfo info, string name, int timeoutMs)
    {
        using var status = PrivateGroup
            ? new AnonymousPipeServerStream(PipeDirection.In, HandleInheritability.Inheritable) : null;
        if (status != null) Supervise(info, status);
        Task<string> workerExit = null;
        var directory = Directory.CreateTempSubdirectory("pwsh-execution-");
        info.WorkingDirectory = directory.FullName;
        info.Environment["HOME"] = directory.FullName;
        info.Environment["USERPROFILE"] = directory.FullName;
        var process = new Process { StartInfo = info };
        bool started = false;
        Exception primary = null;
        using var deadline = new CancellationTokenSource(timeoutMs);
        try {
            started = process.Start();
            if (!started) throw new InvalidOperationException(name + " failed to start");
            if (status != null) {
                status.DisposeLocalCopyOfClientHandle();
                workerExit = new StreamReader(status).ReadLineAsync();
            }
            var stdout = process.StandardOutput.ReadToEndAsync(deadline.Token);
            var stderr = process.StandardError.ReadToEndAsync(deadline.Token);
            Task exited = workerExit ?? process.WaitForExitAsync(deadline.Token);
            // Descendants may still own either pipe after the worker exits.
            Task.WhenAll(exited, stdout, stderr).WaitAsync(deadline.Token).GetAwaiter().GetResult();
            int code;
            if (workerExit == null) code = process.ExitCode;
            else if (!int.TryParse(workerExit.Result, out code))
                throw new InvalidOperationException($"{name} missing worker exit status {stderr.Result}");
            if (code != 0 || stderr.Result.Length != 0)
                throw new InvalidOperationException($"{name} failed with exit {code} {stderr.Result}");
            return stdout.Result;
        } catch (OperationCanceledException ex) when (deadline.IsCancellationRequested) {
            primary = new TimeoutException($"{name} exceeded {timeoutMs} ms", ex);
            primary.Data["exited"] = workerExit?.IsCompletedSuccessfully ?? (started && process.HasExited);
            throw primary;
        } catch (Exception ex) {
            primary = ex;
            throw;
        } finally {
            // Bound even synchronous kill, disposal and filesystem operations.
            try {
                Task.Run(() => {
                    try {
                        if (started && !process.HasExited) {
                            if (status != null) process.StandardInput.Close();
                            else process.Kill(true);
                            if (!process.WaitForExit(1500))
                                throw new TimeoutException(name + " did not terminate");
                        }
                    } finally {
                        try { process.Dispose(); }
                        finally { directory.Delete(true); }
                    }
                }).WaitAsync(TimeSpan.FromSeconds(2)).GetAwaiter().GetResult();
            } catch (Exception cleanup) when (primary != null) {
                primary.Data["cleanup"] = cleanup;
            }
        }
    }
}
