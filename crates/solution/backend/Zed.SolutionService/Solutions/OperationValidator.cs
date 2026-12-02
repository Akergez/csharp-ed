using System.Text.Json;
using System.Text.Json.Nodes;

using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Validates a typed operation plan against the loaded snapshot before anything
/// is written. The Rust side runs the same checks; the backend repeats them so a
/// stale or malformed plan cannot modify files.
/// </summary>
public static class OperationValidator
{
    private static readonly string[] InvalidNameCharacters =
        ["/", "\\", "\0", ";", "&", "|", "`", "$", "<", ">", "\"", "'"];

    private static readonly Dictionary<string, string?> RequiredCapabilities =
        new(StringComparer.Ordinal)
        {
            ["createFile"] = "addFile",
            ["createFolder"] = "addFile",
            ["rename"] = "rename",
            ["delete"] = "delete",
            ["move"] = "move",
            ["addProjectReference"] = "update",
            ["removeProjectReference"] = "update",
            ["addPackage"] = "update",
            ["removePackage"] = "update",
            ["createProject"] = "addProject",
            ["removeProject"] = "remove",
            ["createSolutionFolder"] = "addFolder",
            ["renameSolutionFolder"] = "rename",
            ["deleteSolutionFolder"] = "delete",
            ["addSolutionItem"] = "addFile",
            ["removeSolutionItem"] = "remove",
            ["moveProjectToFolder"] = "move",
            ["addProjectReference"] = "update",
            ["removeProjectReference"] = "update",
            ["addPackage"] = "update",
            ["removePackage"] = "update",
            ["restoreFile"] = "addFile",
            ["addInclude"] = null,
            ["removeInclude"] = null,
            ["renameInclude"] = null,
            ["moveInclude"] = null,
        };

    public static void Validate(
        SolutionSnapshot snapshot,
        JsonElement parameters)
    {
        if (parameters.ValueKind != JsonValueKind.Object)
        {
            throw RpcException.InvalidParams("Operation parameters must be an object.");
        }

        if (!parameters.TryGetProperty("generation", out var generationElement)
            || generationElement.ValueKind != JsonValueKind.Number
            || !generationElement.TryGetInt64(out var generation))
        {
            throw RpcException.InvalidParams("'generation' is required.");
        }

        if (generation != snapshot.Generation)
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"The solution changed since generation {generation} was loaded.");
        }

        var operation = OptionalString(parameters, "operation")
            ?? throw RpcException.InvalidParams("'operation' is required.");

        if (!RequiredCapabilities.TryGetValue(operation, out var requiredCapability))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Operation '{operation}' is not supported.");
        }

        var nodes = Flatten(snapshot)
            .GroupBy(node => node.Id)
            .ToDictionary(group => group.Key, group => group.First(), StringComparer.Ordinal);
        foreach (var target in OptionalStrings(parameters, "targetIds"))
        {
            if (!nodes.TryGetValue(target, out var node))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Target '{target}' is not part of the loaded solution.");
            }

            if (requiredCapability is not null
                && !node.Capabilities.Contains(requiredCapability, StringComparer.Ordinal))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Target '{target}' does not support '{requiredCapability}'.");
            }
        }

        foreach (var name in OptionalStrings(parameters, "names"))
        {
            if (!IsValidName(name))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Name '{name}' is not valid.");
            }
        }

        ValidateProjectPaths(snapshot, parameters);

        if (parameters.TryGetProperty("paths", out var paths)
            && paths.ValueKind == JsonValueKind.Array)
        {
            foreach (var entry in paths.EnumerateArray())
            {
                if (entry.ValueKind != JsonValueKind.Object)
                {
                    throw RpcException.InvalidParams("Each path entry must be an object.");
                }

                var path = OptionalString(entry, "path")
                    ?? throw RpcException.InvalidParams("'path' is required.");
                var fingerprint = OptionalString(entry, "fingerprint")
                    ?? throw RpcException.InvalidParams("'fingerprint' is required.");

                var fullPath = Path.GetFullPath(path);
                if (!IsWithin(snapshot.RootDirectory, fullPath))
                {
                    throw new RpcException(
                        ErrorCodes.OperationRejected,
                        $"Path '{fullPath}' is outside the solution.");
                }

                if (!string.Equals(
                        SolutionIds.Fingerprint([fullPath]),
                        fingerprint,
                        StringComparison.Ordinal))
                {
                    throw new RpcException(
                        ErrorCodes.OperationRejected,
                        $"'{fullPath}' changed outside Zed; reload before retrying.");
                }
            }
        }
    }

    private static void ValidateProjectPaths(SolutionSnapshot snapshot, JsonElement parameters)
    {
        if (parameters.ValueKind != JsonValueKind.Object
            || !parameters.TryGetProperty("projectPaths", out var projectPaths)
            || projectPaths.ValueKind != JsonValueKind.Array)
        {
            return;
        }

        foreach (var entry in projectPaths.EnumerateArray())
        {
            if (entry.ValueKind != JsonValueKind.String)
            {
                throw RpcException.InvalidParams("Each project path must be a string.");
            }

            var fullPath = Path.GetFullPath(entry.GetString()!);
            if (!IsWithin(snapshot.RootDirectory, fullPath))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Project path '{fullPath}' is outside the solution.");
            }

            if (!fullPath.EndsWith(".csproj", StringComparison.OrdinalIgnoreCase))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Project path '{fullPath}' is not a C# project.");
            }
        }
    }

    public static bool IsWithin(string rootDirectory, string path)
    {
        var root = Path.GetFullPath(rootDirectory)
            .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        var fullPath = Path.GetFullPath(path);
        return fullPath.Equals(root, StringComparison.Ordinal)
            || fullPath.StartsWith(root + Path.DirectorySeparatorChar, StringComparison.Ordinal);
    }

    private static bool IsValidName(string name)
    {
        if (name.Length == 0 || name == "..")
        {
            return false;
        }

        if (name.Any(character => InvalidNameCharacters.Contains(character.ToString(), StringComparer.Ordinal)))
        {
            return false;
        }

        return Path.GetFileName(name) == name;
    }

    private static IEnumerable<SolutionNode> Flatten(SolutionSnapshot snapshot)
    {
        foreach (var root in snapshot.SolutionFolders.Concat(snapshot.Projects))
        {
            foreach (var node in Flatten(root))
            {
                yield return node;
            }
        }
    }

    private static IEnumerable<SolutionNode> Flatten(SolutionNode node)
    {
        yield return node;
        foreach (var child in node.Children)
        {
            foreach (var descendant in Flatten(child))
            {
                yield return descendant;
            }
        }
    }

    private static string? OptionalString(JsonElement element, string name) =>
        element.ValueKind == JsonValueKind.Object
            && element.TryGetProperty(name, out var value)
            && value.ValueKind == JsonValueKind.String
            ? value.GetString()
            : null;

    private static IReadOnlyList<string> OptionalStrings(JsonElement element, string name) =>
        element.ValueKind == JsonValueKind.Object
            && element.TryGetProperty(name, out var value)
            && value.ValueKind == JsonValueKind.Array
            ? value.EnumerateArray()
                .Where(item => item.ValueKind == JsonValueKind.String)
                .Select(item => item.GetString()!)
                .ToList()
            : [];
}
