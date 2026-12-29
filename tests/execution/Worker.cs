using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

// A profile-free supervisor owns the containment boundary. It stays alive
// after the fixture process exits, even when grandchildren keep its pipes.
public static class Worker
{
    public static string Fingerprint(string path)
    {
        ulong hash = 14695981039346656037UL;
        foreach (byte b in File.ReadAllBytes(path))
            hash = unchecked((hash ^ b) * 1099511628211UL);
        return hash.ToString("x16");
    }

    [DllImport("libc", SetLastError = true)]
    private static extern int setsid();
    [DllImport("libc", SetLastError = true)]
    private static extern int kill(int pid, int signal);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateJobObjectW(IntPtr attributes, IntPtr name);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetInformationJobObject(IntPtr job, int kind, ref JobLimits limits, int size);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);

    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION. Only LimitFlags is set.
    [StructLayout(LayoutKind.Sequential)]
    private struct JobLimits
    {
        public long ProcessTime, JobTime;
        public uint LimitFlags;
        public UIntPtr MinWorkingSet, MaxWorkingSet;
        public uint ActiveProcesses;
        public UIntPtr Affinity;
        public uint PriorityClass, SchedulingClass;
        public ulong Reads, Writes, Other, ReadBytes, WriteBytes, OtherBytes;
        public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
    }

    private static void Isolate()
    {
        if (!OperatingSystem.IsWindows()) {
            if (setsid() < 0) throw new Win32Exception(Marshal.GetLastPInvokeError());
            return;
        }

        // The supervisor owns the sole non-inheritable handle until process
        // exit. Joining before spawning the worker closes the assignment race.
        IntPtr job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero);
        const int ExtendedLimitInformation = 9;
        var limits = new JobLimits { LimitFlags = 0x2000 }; // KILL_ON_JOB_CLOSE
        using var self = Process.GetCurrentProcess();
        if (job == IntPtr.Zero ||
            !SetInformationJobObject(job, ExtendedLimitInformation, ref limits, Marshal.SizeOf<JobLimits>()) ||
            !AssignProcessToJobObject(job, self.Handle))
            throw new Win32Exception(Marshal.GetLastPInvokeError());
    }

    private static void Shutdown()
    {
        // Signal only our own isolated process group. Windows closes the
        // job handle when this supervisor exits, including abnormal exit.
        if (!OperatingSystem.IsWindows()) kill(0, 9);
        Environment.Exit(0);
    }

    private static string Encode(string value) =>
        Convert.ToBase64String(Encoding.UTF8.GetBytes(value));
    private static string Decode(string value) =>
        Encoding.UTF8.GetString(Convert.FromBase64String(value));

    // Called only inside the supervisor. No user source is interpolated
    // into the bootstrap command or parsed by a command shell.
    public static void Supervise()
    {
        var info = new ProcessStartInfo(Environment.ProcessPath) {
            UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            RedirectStandardInput = true, StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8
        };
        foreach (var arg in info.Environment["ORACLE_ARGV"].Split(':'))
            info.ArgumentList.Add(Decode(arg));
        info.Environment.Remove("ORACLE_ARGV");
        info.Environment.Remove("ORACLE_SUPERVISOR");
        // Release the supervisor's working-directory lock on Windows.
        info.WorkingDirectory = Environment.CurrentDirectory;
        Environment.CurrentDirectory = Path.GetTempPath();
        var limit = TimeSpan.FromMilliseconds(int.Parse(info.Environment["ORACLE_LIMIT"]) + 2000);
        info.Environment.Remove("ORACLE_LIMIT");
        Isolate();
        try {
            // EOF signals cancellation or loss of the parent. Keep this
            // independent of the worker and any blocked stream readers.
            var monitor = new Thread(() => {
                try { Console.OpenStandardInput().ReadByte(); }
                finally { Shutdown(); }
            }) { IsBackground = true };
            monitor.Start();
            using var child = Process.Start(info);
            child.StandardInput.Close();
            var output = child.StandardOutput.ReadToEndAsync();
            var errors = child.StandardError.ReadToEndAsync();
            // The outer deadline also covers startup. This local backstop
            // keeps cleanup bounded if the supervisor loses its control pipe.
            child.WaitForExitAsync().WaitAsync(limit).GetAwaiter().GetResult();
            Console.WriteLine(child.ExitCode);
            Console.Out.Flush();
            Task.WhenAll(output, errors).WaitAsync(limit).GetAwaiter().GetResult();
            // The parent enforces the shared exit/drain deadline. A separate
            // payload line distinguishes completed reads from supervisor death.
            Console.WriteLine(Encode(output.GetAwaiter().GetResult()) + ":" +
                              Encode(errors.GetAwaiter().GetResult()));
            Console.Out.Flush();
        } finally {
            Shutdown();
        }
    }

    public static string Run(ProcessStartInfo info, string name, int timeoutMs, string supervisor)
    {
        info.Environment["ORACLE_SUPERVISOR"] = supervisor;
        info.Environment["ORACLE_LIMIT"] = timeoutMs.ToString();
        info.Environment["ORACLE_ARGV"] = string.Join(":", info.ArgumentList.Select(Encode));
        info.RedirectStandardInput = true;
        info.StandardOutputEncoding = Encoding.UTF8;
        info.StandardErrorEncoding = Encoding.UTF8;
        info.ArgumentList.Clear();
        foreach (var arg in new[] { "-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; Add-Type -Path $env:ORACLE_SUPERVISOR; [Worker]::Supervise()" })
            info.ArgumentList.Add(arg);

        var directory = Directory.CreateTempSubdirectory("pwsh-execution-");
        info.WorkingDirectory = directory.FullName;
        info.Environment["HOME"] = directory.FullName;
        info.Environment["USERPROFILE"] = directory.FullName;
        var process = new Process { StartInfo = info };
        bool started = false;
        Exception primary = null;
        Task<string> workerExit = null;
        using var deadline = new CancellationTokenSource(timeoutMs);
        try {
            started = process.Start();
            if (!started) throw new InvalidOperationException(name + " failed to start");
            var stderr = process.StandardError.ReadToEndAsync(deadline.Token);
            workerExit = process.StandardOutput.ReadLineAsync(deadline.Token).AsTask();
            string status = workerExit.WaitAsync(deadline.Token).GetAwaiter().GetResult();
            var payload = process.StandardOutput.ReadLineAsync(deadline.Token).AsTask();
            Task.WhenAll(process.WaitForExitAsync(deadline.Token), payload, stderr)
                .WaitAsync(deadline.Token).GetAwaiter().GetResult();
            if (stderr.Result.Length != 0 || !int.TryParse(status, out int code) || payload.Result == null)
                throw new InvalidOperationException($"{name} supervisor failed: {stderr.Result}");
            var fields = payload.Result.Split(':');
            if (fields.Length != 2) throw new InvalidOperationException(name + " invalid payload");
            var error = Decode(fields[1]);
            if (code != 0 || error.Length != 0)
                throw new InvalidOperationException($"{name} failed with exit {code} {error}");
            return Decode(fields[0]);
        } catch (OperationCanceledException ex) when (deadline.IsCancellationRequested) {
            primary = new TimeoutException($"{name} exceeded {timeoutMs} ms", ex);
            primary.Data["exited"] = workerExit?.IsCompletedSuccessfully == true && workerExit.Result != null;
            throw primary;
        } catch (Exception ex) {
            primary = ex;
            throw;
        } finally {
            try {
                Task.Run(() => {
                    try {
                        if (started && !process.HasExited) {
                            process.StandardInput.Close();
                            if (!process.WaitForExit(1500)) {
                                process.Kill(true);
                                if (!process.WaitForExit(250))
                                    throw new TimeoutException(name + " did not terminate");
                            }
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
