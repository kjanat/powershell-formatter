using System;
using System.Diagnostics;
using System.IO;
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

    public static string Run(ProcessStartInfo info, string name, int timeoutMs)
    {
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
            var stdout = process.StandardOutput.ReadToEndAsync(deadline.Token);
            var stderr = process.StandardError.ReadToEndAsync(deadline.Token);
            var exited = process.WaitForExitAsync(deadline.Token);
            // Descendants may still own either pipe after the worker exits.
            Task.WhenAll(exited, stdout, stderr).WaitAsync(deadline.Token).GetAwaiter().GetResult();
            if (process.ExitCode != 0 || stderr.Result.Length != 0)
                throw new InvalidOperationException($"{name} failed with exit {process.ExitCode} {stderr.Result}");
            return stdout.Result;
        } catch (OperationCanceledException ex) when (deadline.IsCancellationRequested) {
            primary = new TimeoutException($"{name} exceeded {timeoutMs} ms", ex);
            primary.Data["exited"] = started && process.HasExited;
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
                            process.Kill(true);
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
