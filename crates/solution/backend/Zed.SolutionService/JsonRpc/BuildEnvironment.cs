using Microsoft.Build.Locator;

namespace Zed.SolutionService.JsonRpc;

/// <summary>
/// One-time process setup for MSBuild evaluation. Must run before any
/// Microsoft.Build types are used, otherwise the default SDK lookup is used and
/// project evaluation may disagree with the user's `dotnet` installation.
/// </summary>
public static class BuildEnvironment
{
    private static readonly object Gate = new();
    private static bool _initialized;
    private static string? _dotnetRoot;

    public static void Initialize()
    {
        lock (Gate)
        {
            if (_initialized)
            {
                return;
            }

            if (!MSBuildLocator.IsRegistered)
            {
                var instances = MSBuildLocator.QueryVisualStudioInstances().ToArray();
                var instance = instances.FirstOrDefault();
                if (instance is null)
                {
                    throw new InvalidOperationException(
                        "No .NET SDK found. Install the .NET SDK and ensure `dotnet` is on PATH.");
                }

                MSBuildLocator.RegisterInstance(instance);
                _dotnetRoot = instance.MSBuildPath;
            }

            _initialized = true;
        }
    }

    /// <summary>True when MSBuild reports that the environment is usable.</summary>
    public static bool IsAvailable => _initialized;

    public static string? DotnetRoot => _dotnetRoot ?? Environment.GetEnvironmentVariable("DOTNET_ROOT");
}
