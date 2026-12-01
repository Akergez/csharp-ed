using System.Diagnostics;
using System.Text;

namespace Zed.SolutionService.Operations;

public sealed record ProcessResult(
    int ExitCode,
    string StandardOutput,
    string StandardError,
    bool TimedOut,
    bool Cancelled)
{
    public bool Succeeded => !TimedOut && !Cancelled && ExitCode == 0;

    public string CombinedOutput
    {
        get
        {
            var builder = new StringBuilder();
            if (StandardOutput.Length > 0)
            {
                builder.Append(StandardOutput);
            }

            if (StandardError.Length > 0)
            {
                if (builder.Length > 0 && builder[^1] != '\n')
                {
                    builder.Append('\n');
                }

                builder.Append(StandardError);
            }

            return builder.ToString();
        }
    }
}

/// <summary>
/// Runs the dotnet CLI with an argument list (never a shell string). Output is
/// capped so that a chatty build cannot exhaust memory.
/// </summary>
public static class ProcessRunner
{
    public const int DefaultMaxOutputChars = 4 * 1024 * 1024;

    public static async Task<ProcessResult> RunAsync(
        string fileName,
        IReadOnlyList<string> arguments,
        string? workingDirectory,
        TimeSpan timeout,
        CancellationToken cancellationToken,
        int maxOutputChars = DefaultMaxOutputChars)
    {
        using var timeoutSource = new CancellationTokenSource(timeout);
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(
            cancellationToken,
            timeoutSource.Token);

        var startInfo = new ProcessStartInfo(fileName)
        {
            WorkingDirectory = workingDirectory ?? Environment.CurrentDirectory,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            RedirectStandardInput = true,
            UseShellExecute = false,
            CreateNoWindow = true,
        };

        foreach (var argument in arguments)
        {
            startInfo.ArgumentList.Add(argument);
        }

        using var process = new Process { StartInfo = startInfo, EnableRaisingEvents = true };
        if (!process.Start())
        {
            throw new InvalidOperationException("Failed to start the dotnet process.");
        }

        process.StandardInput.Close();

        var stdoutTask = ReadCappedAsync(process.StandardOutput, maxOutputChars, linked.Token);
        var stderrTask = ReadCappedAsync(process.StandardError, maxOutputChars, linked.Token);

        var timedOut = false;
        var cancelled = false;
        try
        {
            await process.WaitForExitAsync(linked.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            timedOut = timeoutSource.IsCancellationRequested && !cancellationToken.IsCancellationRequested;
            cancelled = cancellationToken.IsCancellationRequested;
            TryKill(process);
        }

        var standardOutput = await AwaitOutputAsync(stdoutTask).ConfigureAwait(false);
        var standardError = await AwaitOutputAsync(stderrTask).ConfigureAwait(false);

        return new ProcessResult(
            process.HasExited ? process.ExitCode : -1,
            standardOutput,
            standardError,
            timedOut,
            cancelled);
    }

    private static async Task<string> ReadCappedAsync(
        StreamReader reader,
        int maxChars,
        CancellationToken cancellationToken)
    {
        var builder = new StringBuilder();
        var buffer = new char[8192];
        try
        {
            while (true)
            {
                var read = await reader.ReadAsync(buffer.AsMemory(), cancellationToken).ConfigureAwait(false);
                if (read == 0)
                {
                    break;
                }

                if (builder.Length < maxChars)
                {
                    var remaining = maxChars - builder.Length;
                    builder.Append(buffer, 0, Math.Min(read, remaining));
                }
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (IOException)
        {
        }

        return builder.ToString();
    }

    private static async Task<string> AwaitOutputAsync(Task<string> task)
    {
        try
        {
            return await task.ConfigureAwait(false);
        }
        catch (Exception)
        {
            return string.Empty;
        }
    }

    private static void TryKill(Process process)
    {
        try
        {
            if (!process.HasExited)
            {
                process.Kill(entireProcessTree: true);
            }
        }
        catch (InvalidOperationException)
        {
        }
        catch (System.ComponentModel.Win32Exception)
        {
        }
    }
}
