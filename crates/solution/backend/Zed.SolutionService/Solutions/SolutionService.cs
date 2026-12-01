using System.Text.Json;
using System.Text.Json.Nodes;
using Zed.SolutionService.JsonRpc;
using Zed.SolutionService.Operations;
using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Owns backend state and exposes the closed JSON-RPC method set. Every handler
/// validates its parameters and returns only sanitized errors.
/// </summary>
public sealed class SolutionBackend : IAsyncDisposable
{
    private readonly object _gate = new();
    private readonly NuGetService _nuget = new();
    private readonly SolutionLoader _loader = new();
    private long _generation;
    private SolutionSnapshot? _snapshot;
    private CancellationTokenSource? _loadCancellation;

    public void RegisterHandlers(JsonRpcServer server)
    {
        server.Register("loadSolution", (parameters, cancellationToken) =>
            LoadSolutionAsync(parameters, reload: false, cancellationToken));
        server.Register("reloadSolution", (parameters, cancellationToken) =>
            LoadSolutionAsync(parameters, reload: true, cancellationToken));
        server.Register("getLaunchTargets", GetLaunchTargetsAsync);
        server.Register("restore", RestoreAsync);
        server.Register("listTemplates", ListTemplatesAsync);
        server.Register("searchPackages", SearchPackagesAsync);
        server.Register("getPackageVersions", GetPackageVersionsAsync);
        server.Register("validateOperation", ValidateOperationAsync);
        server.Register("applyOperation", ApplyOperationAsync);
    }

    private async Task<JsonNode?> LoadSolutionAsync(
        JsonElement parameters,
        bool reload,
        CancellationToken cancellationToken)
    {
        string solutionPath;
        if (reload)
        {
            lock (_gate)
            {
                solutionPath = _snapshot?.SolutionPath
                    ?? throw RpcException.InvalidParams("There is no solution to reload.");
            }
        }
        else
        {
            solutionPath = RequireString(parameters, "solutionPath");
        }

        CancellationTokenSource loadCancellation;
        long generation;
        lock (_gate)
        {
            _loadCancellation?.Cancel();
            _loadCancellation?.Dispose();
            loadCancellation = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            _loadCancellation = loadCancellation;
            generation = ++_generation;
        }

        using (loadCancellation)
        {
            var snapshot = await _loader
                .LoadAsync(solutionPath, generation, loadCancellation.Token)
                .ConfigureAwait(false);

            lock (_gate)
            {
                if (generation != _generation)
                {
                    throw new RpcException(ErrorCodes.RequestCancelled, "A newer solution load superseded this one.");
                }

                _snapshot = snapshot;
            }

            return JsonSerializer.SerializeToNode(snapshot, SolutionJson.Options);
        }
    }

    private Task<JsonNode?> GetLaunchTargetsAsync(JsonElement parameters, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        SolutionSnapshot? snapshot;
        lock (_gate)
        {
            snapshot = _snapshot;
        }

        if (snapshot is null)
        {
            throw RpcException.NotFound("No solution is loaded.");
        }

        var projectId = OptionalString(parameters, "projectId");
        var targets = snapshot.LaunchTargets
            .Where(target => projectId is null || target.ProjectId == projectId)
            .ToList();

        return Task.FromResult<JsonNode?>(JsonSerializer.SerializeToNode(targets, SolutionJson.Options));
    }

    private async Task<JsonNode?> RestoreAsync(JsonElement parameters, CancellationToken cancellationToken)
    {
        var target = OptionalString(parameters, "path");
        if (string.IsNullOrEmpty(target))
        {
            lock (_gate)
            {
                target = _snapshot?.SolutionPath;
            }
        }

        if (string.IsNullOrEmpty(target))
        {
            throw RpcException.InvalidParams("A solution or project path is required for restore.");
        }

        target = Path.GetFullPath(target);
        if (!File.Exists(target))
        {
            throw RpcException.NotFound("The restore target does not exist.");
        }

        var result = await ProcessRunner.RunAsync(
            "dotnet",
            ["restore", target],
            Path.GetDirectoryName(target),
            TimeSpan.FromMinutes(10),
            cancellationToken).ConfigureAwait(false);

        return new JsonObject
        {
            ["success"] = result.Succeeded,
            ["exitCode"] = result.ExitCode,
            ["timedOut"] = result.TimedOut,
            ["output"] = result.CombinedOutput,
        };
    }

    private async Task<JsonNode?> ListTemplatesAsync(JsonElement parameters, CancellationToken cancellationToken)
    {
        _ = parameters;
        var templates = await TemplateService.ListAsync(cancellationToken).ConfigureAwait(false);
        return JsonSerializer.SerializeToNode(templates, SolutionJson.Options);
    }

    private async Task<JsonNode?> SearchPackagesAsync(JsonElement parameters, CancellationToken cancellationToken)
    {
        var query = RequireString(parameters, "query");
        var includePrerelease = OptionalBool(parameters, "includePrerelease");
        var skip = OptionalInt(parameters, "skip") ?? 0;
        var take = OptionalInt(parameters, "take") ?? 20;

        var results = await _nuget
            .SearchAsync(query, includePrerelease, skip, take, cancellationToken)
            .ConfigureAwait(false);
        return JsonSerializer.SerializeToNode(results, SolutionJson.Options);
    }

    private async Task<JsonNode?> GetPackageVersionsAsync(
        JsonElement parameters,
        CancellationToken cancellationToken)
    {
        var packageId = RequireString(parameters, "id");
        var includePrerelease = OptionalBool(parameters, "includePrerelease");
        var result = await _nuget
            .GetVersionsAsync(packageId, includePrerelease, cancellationToken)
            .ConfigureAwait(false);
        return JsonSerializer.SerializeToNode(result, SolutionJson.Options);
    }

    private Task<JsonNode?> ValidateOperationAsync(JsonElement parameters, CancellationToken cancellationToken)
    {
        _ = parameters;
        _ = cancellationToken;
        throw new RpcException(
            ErrorCodes.OperationRejected,
            "Operation validation is not supported by this backend version.");
    }

    private Task<JsonNode?> ApplyOperationAsync(JsonElement parameters, CancellationToken cancellationToken)
    {
        _ = parameters;
        _ = cancellationToken;
        throw new RpcException(
            ErrorCodes.OperationRejected,
            "Applying operations is not supported by this backend version.");
    }

    private static string RequireString(JsonElement parameters, string name)
    {
        var value = OptionalString(parameters, name);
        if (string.IsNullOrEmpty(value))
        {
            throw RpcException.InvalidParams($"'{name}' is required.");
        }

        return value;
    }

    private static string? OptionalString(JsonElement parameters, string name)
    {
        if (parameters.ValueKind != JsonValueKind.Object
            || !parameters.TryGetProperty(name, out var property)
            || property.ValueKind != JsonValueKind.String)
        {
            return null;
        }

        return property.GetString();
    }

    private static bool OptionalBool(JsonElement parameters, string name)
    {
        return parameters.ValueKind == JsonValueKind.Object
            && parameters.TryGetProperty(name, out var property)
            && property.ValueKind is JsonValueKind.True;
    }

    private static int? OptionalInt(JsonElement parameters, string name)
    {
        if (parameters.ValueKind != JsonValueKind.Object
            || !parameters.TryGetProperty(name, out var property)
            || property.ValueKind != JsonValueKind.Number
            || !property.TryGetInt32(out var value))
        {
            return null;
        }

        return value;
    }

    public ValueTask DisposeAsync()
    {
        lock (_gate)
        {
            _loadCancellation?.Cancel();
            _loadCancellation?.Dispose();
            _loadCancellation = null;
        }

        return ValueTask.CompletedTask;
    }
}
