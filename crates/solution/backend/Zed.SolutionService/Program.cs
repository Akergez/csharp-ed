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
}
