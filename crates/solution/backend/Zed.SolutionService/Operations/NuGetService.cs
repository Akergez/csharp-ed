using NuGet.Common;
using NuGet.Configuration;
using NuGet.Protocol;
using NuGet.Protocol.Core.Types;
using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Operations;

public sealed record PackageSearchResult(
    string Id,
    string? LatestVersion,
    string? Description,
    IReadOnlyList<string> Authors,
    string? ProjectUrl);

public sealed record PackageVersionsResult(string Id, IReadOnlyList<string> Versions);

/// <summary>
/// NuGet package search through the sources configured for the user, without
/// depending on the public nuget.org feed when a local feed is configured.
/// </summary>
public sealed class NuGetService
{
    private static readonly TimeSpan SourceTimeout = TimeSpan.FromSeconds(30);

    private readonly IReadOnlyList<SourceRepository> _sources;

    public NuGetService(IReadOnlyList<string>? sourceUrls = null)
    {
        if (sourceUrls is { Count: > 0 })
        {
            _sources = sourceUrls
                .Select(url => Repository.Factory.GetCoreV3(url))
                .ToList();
            return;
        }

        try
        {
            var settings = Settings.LoadDefaultSettings(root: null);
            var sourceProvider = new PackageSourceProvider(settings);
            _sources = sourceProvider
                .LoadPackageSources()
                .Where(source => source.IsEnabled)
                .Select(source => Repository.Factory.GetCoreV3(source))
                .ToList();
        }
        catch (Exception)
        {
            _sources = [];
        }

        if (_sources.Count == 0)
        {
            _sources =
            [
                Repository.Factory.GetCoreV3("https://api.nuget.org/v3/index.json"),
            ];
        }
    }

    public async Task<IReadOnlyList<PackageSearchResult>> SearchAsync(
        string query,
        bool includePrerelease,
        int skip,
        int take,
        CancellationToken cancellationToken)
    {
        if (string.IsNullOrWhiteSpace(query))
        {
            return [];
        }

        skip = Math.Max(0, skip);
        take = Math.Clamp(take, 1, 50);
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        timeout.CancelAfter(SourceTimeout);

        try
        {
            var resource = await GetResourceAsync<PackageSearchResource>(timeout.Token).ConfigureAwait(false);
            var filter = new SearchFilter(includePrerelease);
            var results = await resource
                .SearchAsync(query, filter, skip, take, NullLogger.Instance, timeout.Token)
                .ConfigureAwait(false);

            return results.Select(result => new PackageSearchResult(
                result.Identity.Id,
                result.Identity.Version?.ToString(),
                result.Description,
                result.Authors?.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
                    .ToList() ?? [],
                result.ProjectUrl?.ToString())).ToList();
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            throw new RpcException(ErrorCodes.OperationRejected, "A NuGet source timed out.");
        }
        catch (Exception exception) when (exception is not RpcException)
        {
            throw new RpcException(ErrorCodes.OperationRejected, "A NuGet source could not be queried.");
        }
    }

    public async Task<PackageVersionsResult> GetVersionsAsync(
        string packageId,
        bool includePrerelease,
        CancellationToken cancellationToken)
    {
        if (string.IsNullOrWhiteSpace(packageId))
        {
            throw RpcException.InvalidParams("A package id is required.");
        }

        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        timeout.CancelAfter(SourceTimeout);

        try
        {
            var resource = await GetResourceAsync<FindPackageByIdResource>(timeout.Token).ConfigureAwait(false);
            var versions = await resource
                .GetAllVersionsAsync(packageId, new SourceCacheContext(), NullLogger.Instance, timeout.Token)
                .ConfigureAwait(false);

            return new PackageVersionsResult(
                packageId,
                versions
                    .Where(version => includePrerelease || !version.IsPrerelease)
                    .OrderByDescending(version => version)
                    .Select(version => version.ToNormalizedString())
                    .ToList());
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            throw new RpcException(ErrorCodes.OperationRejected, "A NuGet source timed out.");
        }
        catch (Exception exception) when (exception is not RpcException)
        {
            throw new RpcException(ErrorCodes.OperationRejected, "A NuGet source could not be queried.");
        }
    }

    private async Task<T> GetResourceAsync<T>(CancellationToken cancellationToken)
        where T : class, INuGetResource
    {
        Exception? lastError = null;
        foreach (var source in _sources)
        {
            try
            {
                var resource = await source.GetResourceAsync<T>(cancellationToken).ConfigureAwait(false);
                if (resource is not null)
                {
                    return resource;
                }
            }
            catch (OperationCanceledException)
            {
                throw;
            }
            catch (Exception exception)
            {
                lastError = exception;
            }
        }

        throw new RpcException(
            ErrorCodes.OperationRejected,
            lastError is null
                ? "No NuGet source supports this operation."
                : "A NuGet source could not be queried.");
    }
}
