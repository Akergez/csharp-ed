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
            ["addInclude"] = "addFile",
            ["removeInclude"] = "delete",
            ["renameInclude"] = "rename",
            ["moveInclude"] = "move",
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
        var targetIds = OptionalStrings(parameters, "targetIds");
        foreach (var target in targetIds)
        {
            if (!nodes.TryGetValue(target, out var node))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Target '{target}' is not part of the loaded solution.");
            }

            var targetCapability = operation is "move" or "moveInclude"
                && targetIds.Count > 1
                && target == targetIds[1]
                ? "addFile"
                : requiredCapability;
            if (targetCapability is not null
                && !node.Capabilities.Contains(targetCapability, StringComparer.Ordinal))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Target '{target}' does not support '{targetCapability}'.");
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
        ValidateFileOperationPaths(snapshot, parameters, operation, nodes, targetIds);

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

    private static void ValidateFileOperationPaths(
        SolutionSnapshot snapshot,
        JsonElement parameters,
        string operation,
        IReadOnlyDictionary<string, SolutionNode> nodes,
        IReadOnlyList<string> targetIds)
    {
        if (operation is not ("createFile" or "createFolder" or "rename" or "delete" or "move"
            or "addInclude" or "removeInclude" or "renameInclude" or "moveInclude"))
        {
            return;
        }

        foreach (var name in new[] { "path", "from", "to" })
        {
            if (OptionalString(parameters, name) is not { } path)
            {
                continue;
            }

            var fullPath = Path.GetFullPath(path);
            if (!IsWithin(snapshot.RootDirectory, fullPath))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Path '{fullPath}' is outside the solution.");
            }
        }

        var projects = nodes.Values
            .Where(node => node.Kind == SolutionNodeKind.Project && node.PhysicalPath is not null)
            .Select(node => Path.GetFullPath(node.PhysicalPath!))
            .ToHashSet(StringComparer.Ordinal);
        foreach (var name in new[] { "projectPath", "sourceProjectPath", "targetProjectPath" })
        {
            if (OptionalString(parameters, name) is not { } projectPath)
            {
                continue;
            }

            var fullPath = Path.GetFullPath(projectPath);
            if (!IsWithin(snapshot.RootDirectory, fullPath) || !projects.Contains(fullPath))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Project '{fullPath}' is not part of the loaded solution.");
            }
        }

        if (targetIds.Count == 0 || !nodes.TryGetValue(targetIds[0], out var target))
        {
            return;
        }

        if (operation is "createFile" or "createFolder" or "addInclude")
        {
            var name = OptionalStrings(parameters, "names").FirstOrDefault();
            var basePath = target.Kind == SolutionNodeKind.Project
                ? Path.GetDirectoryName(target.PhysicalPath)
                : target.PhysicalPath;
            var path = OptionalString(parameters, "path");
            if (name is not null && basePath is not null && path is not null
                && Path.GetFullPath(path) != Path.GetFullPath(Path.Combine(basePath, name)))
            {
                throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Path '{path}' does not belong to target '{target.Id}'.");
            }
            return;
        }

        var source = OptionalString(parameters, operation is "delete" or "removeInclude" ? "path" : "from");
        if (source is not null
            && (target.PhysicalPath is null
                || Path.GetFullPath(source) != Path.GetFullPath(target.PhysicalPath)))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Path '{source}' does not belong to target '{target.Id}'.");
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
