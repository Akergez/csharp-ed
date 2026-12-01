using System.Text.Json;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Reads resolved NuGet versions from <c>obj/project.assets.json</c>, which
/// MSBuild writes during restore. Declared versions come from the project file;
/// this only supplies the version NuGet actually resolved.
/// </summary>
public static class AssetsFileReader
{
    public static Dictionary<string, string> ReadResolvedVersions(string objDirectory)
    {
        var resolved = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var assetsPath = Path.Combine(objDirectory, "project.assets.json");
        if (!File.Exists(assetsPath))
        {
            return resolved;
        }

        try
        {
            using var stream = File.OpenRead(assetsPath);
            using var document = JsonDocument.Parse(stream);
            if (!document.RootElement.TryGetProperty("libraries", out var libraries)
                || libraries.ValueKind != JsonValueKind.Object)
            {
                return resolved;
            }

            foreach (var library in libraries.EnumerateObject())
            {
                if (library.Value.ValueKind == JsonValueKind.Object
                    && library.Value.TryGetProperty("type", out var type)
                    && type.ValueKind == JsonValueKind.String
                    && !string.Equals(type.GetString(), "package", StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }

                var separator = library.Name.LastIndexOf('/');
                if (separator <= 0 || separator == library.Name.Length - 1)
                {
                    continue;
                }

                var name = library.Name[..separator];
                var version = library.Name[(separator + 1)..];
                // Prefer the highest resolved version when multiple targets exist.
                if (!resolved.TryGetValue(name, out var existing)
                    || string.CompareOrdinal(version, existing) > 0)
                {
                    resolved[name] = version;
                }
            }
        }
        catch (JsonException)
        {
            // A partially written or corrupt assets file simply means versions are unknown.
        }
        catch (IOException)
        {
        }

        return resolved;
    }
}
