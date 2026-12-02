using Zed.SolutionService.JsonRpc;
using Zed.SolutionService.Protocol;
using Zed.SolutionService.Solutions;

namespace Zed.SolutionService;

public static class Program
{
    public static async Task<int> Main(string[] args)
    {
        // The backend is started as `dotnet exec <dll>` and must never require a
        // shell. It speaks NDJSON JSON-RPC on stdin/stdout and logs only to stderr.
        try
        {
            // Do not leave MSBuild worker nodes behind when the editor goes
            // away; the backend itself is short-lived.
            Environment.SetEnvironmentVariable("MSBUILDDISABLENODEREUSE", "1");
            Environment.SetEnvironmentVariable("DOTNET_CLI_USE_MSBUILD_SERVER", "0");

            BuildEnvironment.Initialize();

            var server = new JsonRpcServer(Console.OpenStandardInput(), Console.OpenStandardOutput());
            var service = new SolutionBackend();
            service.RegisterHandlers(server);

            using var cancellation = new CancellationTokenSource();
            Console.CancelKeyPress += (_, eventArgs) =>
            {
                eventArgs.Cancel = true;
                cancellation.Cancel();
            };

            if (ReadParentPid(args) is int parentPid)
            {
                _ = WatchParentAsync(parentPid, cancellation);
            }

            await server.RunAsync(cancellation.Token).ConfigureAwait(false);
            await service.DisposeAsync().ConfigureAwait(false);
            return 0;
        }
        catch (Exception exception)
        {
            Console.Error.WriteLine($"Zed.SolutionService failed to start: {exception.GetType().Name}");
            return 1;
        }
    }

    /// <summary>
    /// The editor passes its own pid so the backend can exit even when the
    /// editor is killed with SIGKILL and never gets a chance to close stdin.
    /// </summary>
    private static int? ReadParentPid(string[] args)
    {
        for (var index = 0; index < args.Length; index++)
        {
            if (args[index] == "--parent-pid"
                && index + 1 < args.Length
                && int.TryParse(args[index + 1], out var pid))
            {
                return pid;
            }

            if (args[index].StartsWith("--parent-pid=", StringComparison.Ordinal)
                && int.TryParse(args[index]["--parent-pid=".Length..], out var inlinePid))
            {
                return inlinePid;
            }
        }

        return null;
    }

    private static async Task WatchParentAsync(int parentPid, CancellationTokenSource cancellation)
    {
        while (!cancellation.IsCancellationRequested)
        {
            try
            {
                await Task.Delay(TimeSpan.FromSeconds(1), cancellation.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return;
            }

            try
            {
                using var parent = System.Diagnostics.Process.GetProcessById(parentPid);
                if (parent.HasExited)
                {
                    break;
                }
            }
            catch (ArgumentException)
            {
                break;
            }
            catch (InvalidOperationException)
            {
                break;
            }
        }

        cancellation.Cancel();
        // A dead editor must not leave an orphaned backend (or its MSBuild
        // children) behind, even if the JSON-RPC loop is stuck in a handler.
        Environment.Exit(0);
    }
}
