using System.Text.Json;
using System.Text.Json.Nodes;

using Microsoft.VisualStudio.SolutionPersistence;
using Microsoft.VisualStudio.SolutionPersistence.Model;
using Microsoft.VisualStudio.SolutionPersistence.Serializer;

using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Applies solution-file edits through the official SolutionPersistence model.
/// Every write goes to a temporary file in the solution directory and replaces
/// the original only after it was written successfully.
/// </summary>
public sealed class SolutionEditor
{
    public async Task<JsonObject> ApplyAsync(
        string solutionPath,
        JsonElement parameters,
        CancellationToken cancellationToken)
    {
        var operation = RequireString(parameters, "operation");
        var serializer = SolutionSerializers.GetSerializerByMoniker(solutionPath)
            ?? throw RpcException.InvalidParams("Only .sln and .slnx solutions are supported.");

        SolutionModel model;
        try
        {
            model = await serializer.OpenAsync(solutionPath, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception)
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                "The solution file could not be parsed.");
        }

        var includeOnly = operation is "addInclude" or "removeInclude" or "renameInclude" or "moveInclude";
        var projectBackups = includeOnly ? BackupProjectFiles(parameters) : [];
        try
        {
            var result = operation switch
            {
            "createSolutionFolder" => CreateSolutionFolder(model, parameters),
            "renameSolutionFolder" => RenameSolutionFolder(model, parameters),
            "deleteSolutionFolder" => DeleteSolutionFolder(model, parameters),
            "addSolutionItem" => AddSolutionItem(model, parameters),
            "removeSolutionItem" => RemoveSolutionItem(model, parameters),
            "moveProjectToFolder" => MoveProjectToFolder(model, parameters),
            "addProject" => AddProject(model, solutionPath, parameters),
            "removeProject" => RemoveProject(model, parameters),
            "renameProject" => RenameProject(model, solutionPath, parameters),
            "createProject" => await CreateProjectAsync(
                model,
                solutionPath,
                parameters,
                cancellationToken).ConfigureAwait(false),
            "addInclude" => AddInclude(model, parameters),
            "removeInclude" => RemoveInclude(model, parameters),
            "renameInclude" => RenameInclude(model, parameters),
            "moveInclude" => MoveInclude(model, parameters),
            "createFile" => CreateFile(model, solutionPath, parameters),
            "rename" => RenameFile(model, solutionPath, parameters),
            "delete" => DeleteFile(model, solutionPath, parameters),
            "restoreFile" => RestoreFile(model, solutionPath, parameters),
            "move" => MoveFile(model, solutionPath, parameters),
            "addProjectReference" => AddProjectReference(model, solutionPath, parameters),
            "removeProjectReference" => RemoveProjectReference(model, solutionPath, parameters),
            "addPackage" => AddPackage(model, solutionPath, parameters),
            "removePackage" => RemovePackage(model, solutionPath, parameters),
            "createConfiguration" => CreateBuildDimension(model, parameters, isPlatform: false),
            "renameConfiguration" => RenameBuildDimension(model, parameters, isPlatform: false),
            "deleteConfiguration" => DeleteBuildDimension(model, parameters, isPlatform: false),
            "createPlatform" => CreateBuildDimension(model, parameters, isPlatform: true),
            "renamePlatform" => RenameBuildDimension(model, parameters, isPlatform: true),
            "deletePlatform" => DeleteBuildDimension(model, parameters, isPlatform: true),
                _ => throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Operation '{operation}' is not supported."),
            };

            if (!includeOnly)
            {
                await SaveAtomicallyAsync(serializer, solutionPath, model, cancellationToken)
                    .ConfigureAwait(false);
            }

            return new JsonObject
            {
                ["applied"] = true,
                ["operation"] = operation,
                ["reloadRequired"] = true,
                ["details"] = result,
            };
        }
        catch
        {
            RestoreProjectFiles(projectBackups);
            throw;
        }
    }

    private static List<(string Path, string Contents)> BackupProjectFiles(JsonElement parameters)
    {
        var paths = new[] { "projectPath", "sourceProjectPath", "targetProjectPath" }
            .Select(name => OptionalString(parameters, name))
            .Where(path => path is not null)
            .Select(path => Path.GetFullPath(path!))
            .Distinct(StringComparer.Ordinal);
        var backups = new List<(string Path, string Contents)>();
        foreach (var path in paths)
        {
            backups.Add((path, File.ReadAllText(path)));
        }
        return backups;
    }

    private static void RestoreProjectFiles(List<(string Path, string Contents)> backups)
    {
        foreach (var (path, contents) in backups)
        {
            var temporary = path + ".zed-rollback";
            File.WriteAllText(temporary, contents);
            File.Move(temporary, path, overwrite: true);
        }
    }

    private static JsonObject CreateSolutionFolder(SolutionModel model, JsonElement parameters)
    {
        var name = RequireString(parameters, "name");
        var parent = OptionalString(parameters, "parent");
        var fullName = string.IsNullOrEmpty(parent) ? name : $"{parent.Trim('/')}/{name}";
        var folderPath = NormalizeFolderPath(fullName);
        if (model.FindFolder(folderPath) is not null)
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Solution folder '{name}' already exists.");
        }

        var folder = model.AddFolder(folderPath);
        return new JsonObject { ["logicalPath"] = folder.Path };
    }

    private static JsonObject RenameSolutionFolder(SolutionModel model, JsonElement parameters)
    {
        var path = NormalizeFolderPath(RequireString(parameters, "logicalPath"));
        var newName = RequireString(parameters, "name");
        var folder = model.FindFolder(path)
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Solution folder '{path}' does not exist.");

        var parentPath = ParentPath(path);
        var renamedPath = NormalizeFolderPath(
            string.IsNullOrEmpty(parentPath) ? newName : $"{parentPath}/{newName}");
        if (model.FindFolder(renamedPath) is not null)
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Solution folder '{renamedPath}' already exists.");
        }

        var renamed = model.AddFolder(renamedPath);
        foreach (var child in model.SolutionFolders.ToArray())
        {
            if (child.Parent == folder && child != renamed)
            {
                child.MoveToFolder(renamed);
            }
        }
        foreach (var project in model.SolutionProjects.ToArray())
        {
            if (project.Parent == folder)
            {
                project.MoveToFolder(renamed);
            }
        }
        foreach (var file in folder.Files?.ToArray() ?? [])
        {
            renamed.AddFile(file);
        }

        model.RemoveFolder(folder);
        return new JsonObject
        {
            ["logicalPath"] = renamed.Path,
            ["previousPath"] = path,
        };
    }

    private static JsonObject DeleteSolutionFolder(SolutionModel model, JsonElement parameters)
    {
        var path = NormalizeFolderPath(RequireString(parameters, "logicalPath"));
        var folder = model.FindFolder(path)
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Solution folder '{path}' does not exist.");

        var projectCount = model.SolutionProjects.Count(project => project.Parent == folder);
        var nestedCount = model.SolutionFolders.Count(child => child.Parent == folder);
        var fileCount = folder.Files?.Count ?? 0;
        var force = parameters.TryGetProperty("force", out var forceElement)
            && forceElement.ValueKind == JsonValueKind.True;

        if ((projectCount + nestedCount + fileCount) > 0 && !force)
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Solution folder '{path}' is not empty ({projectCount} projects, {nestedCount} folders, {fileCount} items). Confirm the deletion to remove them from the solution.");
        }

        foreach (var child in model.SolutionFolders.ToArray())
        {
            if (child.Parent == folder)
            {
                model.RemoveFolder(child);
            }
        }
        foreach (var project in model.SolutionProjects.ToArray())
        {
            if (project.Parent == folder)
            {
                model.RemoveProject(project);
            }
        }

        model.RemoveFolder(folder);
        return new JsonObject
        {
            ["logicalPath"] = path,
            ["removedProjects"] = projectCount,
            ["removedFolders"] = nestedCount,
            ["removedItems"] = fileCount,
        };
    }

    private static JsonObject AddSolutionItem(SolutionModel model, JsonElement parameters)
    {
        var folderPath = NormalizeFolderPath(RequireString(parameters, "logicalPath"));
        var itemPath = RequireString(parameters, "itemPath");
        var folder = model.FindFolder(folderPath)
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Solution folder '{folderPath}' does not exist.");

        folder.AddFile(itemPath);
        return new JsonObject { ["itemPath"] = itemPath };
    }

    private static JsonObject RemoveSolutionItem(SolutionModel model, JsonElement parameters)
    {
        var folderPath = NormalizeFolderPath(RequireString(parameters, "logicalPath"));
        var itemPath = RequireString(parameters, "itemPath");
        var folder = model.FindFolder(folderPath)
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Solution folder '{folderPath}' does not exist.");

        folder.RemoveFile(itemPath);
        return new JsonObject { ["itemPath"] = itemPath };
    }

    private static JsonObject MoveProjectToFolder(SolutionModel model, JsonElement parameters)
    {
        var projectPath = RequireString(parameters, "projectPath");
        var logicalPath = OptionalString(parameters, "logicalPath");
        var folderPath = string.IsNullOrEmpty(logicalPath)
            ? string.Empty
            : NormalizeFolderPath(logicalPath);
        var project = model.FindProject(projectPath)
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Project '{projectPath}' is not part of the solution.");
        var folder = string.IsNullOrEmpty(folderPath)
            ? null
            : model.FindFolder(folderPath)
                ?? throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Solution folder '{folderPath}' does not exist.");

        project.MoveToFolder(folder);
        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["logicalPath"] = folderPath,
        };
    }

    private static JsonObject AddProject(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var projectPath = RequireString(parameters, "projectPath");
        var directory = Path.GetDirectoryName(solutionPath) ?? string.Empty;
        var fullPath = Path.GetFullPath(Path.IsPathRooted(projectPath)
            ? projectPath
            : Path.Combine(directory, projectPath));
        if (!OperationValidator.IsWithin(directory, fullPath))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Project '{fullPath}' is outside the solution directory.");
        }
        if (!File.Exists(fullPath))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Project file '{fullPath}' does not exist.");
        }

        var relative = Path.GetRelativePath(directory, fullPath).Replace('\\', '/');
        if (model.FindProject(relative) is not null)
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Project '{relative}' is already part of the solution.");
        }

        var folderPath = OptionalString(parameters, "logicalPath");
        var folder = string.IsNullOrEmpty(folderPath)
            ? null
            : model.FindFolder(NormalizeFolderPath(folderPath))
                ?? throw new RpcException(
                    ErrorCodes.OperationRejected,
                    $"Solution folder '{folderPath}' does not exist.");

        model.AddProject(relative, null, folder);
        return new JsonObject { ["projectPath"] = relative };
    }

    private static JsonObject RemoveProject(SolutionModel model, JsonElement parameters)
    {
        var projectPath = RequireString(parameters, "projectPath");
        var project = FindProject(model, projectPath)
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Project '{projectPath}' is not part of the solution.");

        model.RemoveProject(project);
        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["filesKeptOnDisk"] = true,
        };
    }

    private static JsonObject RenameProject(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var projectPath = RequireString(parameters, "projectPath");
        var newName = RequireString(parameters, "name");
        var project = FindProject(model, projectPath)
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Project '{projectPath}' is not part of the solution.");

        var directory = Path.GetDirectoryName(solutionPath) ?? string.Empty;
        var oldFullPath = Path.GetFullPath(Path.Combine(directory, project.FilePath));
        var projectDirectory = Path.GetDirectoryName(oldFullPath)!;
        var newFullPath = Path.Combine(projectDirectory, $"{newName}{Path.GetExtension(oldFullPath)}");
        if (File.Exists(newFullPath))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"A project file '{newFullPath}' already exists.");
        }

        var referencesUpdated = new List<(string Path, string Original, string Replacement)>();
        try
        {
            UpdateProjectReferences(directory, oldFullPath, newFullPath, referencesUpdated);
            File.Move(oldFullPath, newFullPath);
        }
        catch (Exception)
        {
            RestoreProjectReferences(referencesUpdated);
            throw;
        }

        var parent = project.Parent;
        model.RemoveProject(project);
        var relative = Path.GetRelativePath(directory, newFullPath).Replace('\\', '/');
        model.AddProject(relative, null, parent);

        return new JsonObject
        {
            ["projectPath"] = relative,
            ["previousPath"] = projectPath,
            ["references"] = referencesUpdated.Count,
        };
    }

    private static async Task<JsonObject> CreateProjectAsync(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters,
        CancellationToken cancellationToken)
    {
        var template = RequireString(parameters, "template");
        var name = RequireString(parameters, "name");
        var location = RequireString(parameters, "location");
        var directory = Path.GetDirectoryName(solutionPath) ?? string.Empty;
        var fullLocation = Path.GetFullPath(Path.IsPathRooted(location)
            ? location
            : Path.Combine(directory, location));
        if (!OperationValidator.IsWithin(directory, fullLocation))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"Project location '{fullLocation}' is outside the solution directory.");
        }

        var result = await Operations.ProcessRunner.RunAsync(
            "dotnet",
            ["new", template, "-n", name, "-o", fullLocation, "--no-restore"],
            directory,
            TimeSpan.FromMinutes(5),
            cancellationToken).ConfigureAwait(false);
        if (!result.Succeeded)
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"dotnet new failed: {SanitizeOutput(result.CombinedOutput)}");
        }

        var projectFile = Directory
            .EnumerateFiles(fullLocation, "*.csproj", SearchOption.TopDirectoryOnly)
            .FirstOrDefault()
            ?? throw new RpcException(
                ErrorCodes.OperationRejected,
                "The template did not create a C# project.");

        return AddProject(
            model,
            solutionPath,
            JsonSerializer.SerializeToElement(new
            {
                projectPath = projectFile,
                logicalPath = OptionalString(parameters, "logicalPath"),
            }));
    }

    private static SolutionProjectModel? FindProject(SolutionModel model, string projectPath)
    {
        var normalized = projectPath.Replace('\\', '/');
        return model.FindProject(normalized)
            ?? model.SolutionProjects.FirstOrDefault(project =>
                string.Equals(
                    project.FilePath.Replace('\\', '/'),
                    normalized,
                    StringComparison.OrdinalIgnoreCase));
    }

    private static void UpdateProjectReferences(
        string root,
        string oldProject,
        string newProject,
        List<(string Path, string Original, string Replacement)> updated)
    {
        foreach (var projectFile in Directory.EnumerateFiles(root, "*.csproj", SearchOption.AllDirectories))
        {
            if (projectFile.Contains($"{Path.DirectorySeparatorChar}obj{Path.DirectorySeparatorChar}", StringComparison.Ordinal)
                || projectFile.Contains($"{Path.DirectorySeparatorChar}bin{Path.DirectorySeparatorChar}", StringComparison.Ordinal))
            {
                continue;
            }

            var projectDirectory = Path.GetDirectoryName(projectFile)!;
            var referencePath = Path.GetRelativePath(projectDirectory, newProject).Replace('\\', '/');
            var original = File.ReadAllText(projectFile);
            var replaced = RemoveReference(original, oldProject, projectDirectory, referencePath);
            if (original != replaced)
            {
                File.WriteAllText(projectFile, replaced);
                updated.Add((projectFile, original, replaced));
            }
        }
    }

    private static string RemoveReference(
        string contents,
        string oldProject,
        string projectDirectory,
        string newReference)
    {
        var systemXml = System.Xml.Linq.XDocument.Parse(contents, System.Xml.Linq.LoadOptions.PreserveWhitespace);
        var matches = systemXml
            .Descendants()
            .Where(element => element.Name.LocalName == "ProjectReference")
            .Select(element => element.Attribute("Include")?.Value)
            .Where(value => value is not null)
            .ToList();

        var result = contents;
        foreach (var include in matches)
        {
            var resolved = Path.GetFullPath(Path.Combine(projectDirectory, include!.Replace('\\', '/')));
            if (string.Equals(resolved, oldProject, StringComparison.Ordinal))
            {
                result = result.Replace(include, newReference, StringComparison.Ordinal);
            }
        }

        return result;
    }

    private static void RestoreProjectReferences(
        List<(string Path, string Original, string Replacement)> updated)
    {
        foreach (var (path, original, _) in updated)
        {
            File.WriteAllText(path, original);
        }
    }

    private static string SanitizeOutput(string output)
    {
        var lines = output.Split('\n', StringSplitOptions.RemoveEmptyEntries);
        return string.Join("\n", lines.Take(10));
    }

    private static JsonObject AddInclude(SolutionModel model, JsonElement parameters)
    {
        var projectPath = RequirePath(parameters, "projectPath");
        var path = RequirePath(parameters, "path");
        ProjectFileEditor.EnsureIncluded(
            projectPath,
            path,
            OptionalString(parameters, "logicalPath"));
        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["path"] = path,
            ["steps"] = Steps($"included {path} in {Path.GetFileName(projectPath)}"),
        };
    }

    private static JsonObject RemoveInclude(SolutionModel model, JsonElement parameters)
    {
        var projectPath = RequirePath(parameters, "projectPath");
        var path = RequirePath(parameters, "path");
        ProjectFileEditor.RemoveIncluded(projectPath, path);
        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["path"] = path,
            ["steps"] = Steps($"removed {path} from {Path.GetFileName(projectPath)}"),
        };
    }

    private static JsonObject RenameInclude(SolutionModel model, JsonElement parameters)
    {
        var projectPath = RequirePath(parameters, "projectPath");
        var from = RequirePath(parameters, "from");
        var to = RequirePath(parameters, "to");
        var isDirectory = OptionalBool(parameters, "isDirectory");
        ProjectFileEditor.RenameIncluded(projectPath, from, to, isDirectory);
        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["path"] = to,
            ["previousPath"] = from,
            ["steps"] = Steps($"renamed {from} to {to} in {Path.GetFileName(projectPath)}"),
        };
    }

    private static JsonObject MoveInclude(SolutionModel model, JsonElement parameters)
    {
        var sourceProject = RequirePath(parameters, "sourceProjectPath");
        var targetProject = RequirePath(parameters, "targetProjectPath");
        var from = RequirePath(parameters, "from");
        var to = RequirePath(parameters, "to");
        ProjectFileEditor.RemoveIncluded(sourceProject, from);
        ProjectFileEditor.EnsureIncluded(
            targetProject,
            to,
            OptionalString(parameters, "logicalPath"));
        return new JsonObject
        {
            ["path"] = to,
            ["previousPath"] = from,
            ["steps"] = Steps($"moved {from} to {to} between projects"),
        };
    }

    private static JsonObject CreateFile(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var path = RequirePath(parameters, "path");
        var root = Path.GetDirectoryName(solutionPath)!;
        if (!OperationValidator.IsWithin(root, path))
        {
            throw OutOfSolution(path);
        }
        if (File.Exists(path) || Directory.Exists(path))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"'{path}' already exists; refusing to overwrite it.");
        }

        var isDirectory = OptionalBool(parameters, "isDirectory");
        if (isDirectory)
        {
            Directory.CreateDirectory(path);
        }
        else
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            File.WriteAllText(path, string.Empty);
        }

        foreach (var projectPath in ProjectPaths(parameters, root))
        {
            if (!isDirectory)
            {
                ProjectFileEditor.EnsureIncluded(
                    projectPath,
                    path,
                    OptionalString(parameters, "logicalPath"));
            }
        }

        return new JsonObject
        {
            ["path"] = path,
            ["isDirectory"] = isDirectory,
            ["steps"] = Steps($"created {(isDirectory ? "folder" : "file")} {path}"),
        };
    }

    private static JsonObject RenameFile(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var root = Path.GetDirectoryName(solutionPath)!;
        var from = RequirePath(parameters, "from");
        var to = RequirePath(parameters, "to");
        if (!OperationValidator.IsWithin(root, from) || !OperationValidator.IsWithin(root, to))
        {
            throw OutOfSolution(from);
        }
        if (!File.Exists(from) && !Directory.Exists(from))
        {
            throw new RpcException(ErrorCodes.OperationRejected, $"'{from}' does not exist.");
        }
        if (File.Exists(to) || Directory.Exists(to))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"'{to}' already exists; refusing to overwrite it.");
        }

        Directory.CreateDirectory(Path.GetDirectoryName(to)!);
        var isDirectory = Directory.Exists(from);
        if (isDirectory)
        {
            Directory.Move(from, to);
        }
        else
        {
            File.Move(from, to);
        }

        foreach (var projectPath in ProjectPaths(parameters, root))
        {
            ProjectFileEditor.RenameIncluded(projectPath, from, to, isDirectory);
        }

        return new JsonObject
        {
            ["path"] = to,
            ["previousPath"] = from,
            ["steps"] = Steps($"moved {from} to {to}"),
        };
    }

    private static JsonObject DeleteFile(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var root = Path.GetDirectoryName(solutionPath)!;
        var path = RequirePath(parameters, "path");
        if (!OperationValidator.IsWithin(root, path))
        {
            throw OutOfSolution(path);
        }
        if (!File.Exists(path) && !Directory.Exists(path))
        {
            // A file may already have been moved to the editor trash; only the
            // project entries have to be cleaned up.
            foreach (var projectPath in ProjectPaths(parameters, root))
            {
                ProjectFileEditor.RemoveIncluded(projectPath, path);
            }
            return new JsonObject { ["path"] = path, ["alreadyMissing"] = true };
        }

        var trashRoot = Path.Combine(root, ".zed", "solution-trash");
        var trash = Path.Combine(trashRoot, Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(trash);
        var trashedPath = Path.Combine(trash, Path.GetFileName(path));
        var isDirectory = Directory.Exists(path);
        if (isDirectory)
        {
            Directory.Move(path, trashedPath);
        }
        else
        {
            File.Move(path, trashedPath);
        }

        foreach (var projectPath in ProjectPaths(parameters, root))
        {
            ProjectFileEditor.RemoveIncluded(projectPath, path);
        }

        return new JsonObject
        {
            ["path"] = path,
            ["trashPath"] = trashedPath,
            ["isDirectory"] = isDirectory,
            ["projectPaths"] = new JsonArray(
                ProjectPaths(parameters, root).Select(value => (JsonNode?)value).ToArray()),
            ["steps"] = Steps($"moved {path} to the Solution Explorer trash"),
        };
    }

    private static JsonObject RestoreFile(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var root = Path.GetDirectoryName(solutionPath)!;
        var trashPath = RequirePath(parameters, "trashPath");
        var path = RequirePath(parameters, "path");
        if (!OperationValidator.IsWithin(Path.Combine(root, ".zed", "solution-trash"), trashPath))
        {
            throw new RpcException(ErrorCodes.OperationRejected, "The trash path is not valid.");
        }
        if (!OperationValidator.IsWithin(root, path))
        {
            throw OutOfSolution(path);
        }
        if (!File.Exists(trashPath) && !Directory.Exists(trashPath))
        {
            throw new RpcException(ErrorCodes.OperationRejected, "The trashed item no longer exists.");
        }
        if (File.Exists(path) || Directory.Exists(path))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"'{path}' already exists; refusing to overwrite it.");
        }

        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        if (Directory.Exists(trashPath))
        {
            Directory.Move(trashPath, path);
        }
        else
        {
            File.Move(trashPath, path);
        }

        foreach (var projectPath in ProjectPaths(parameters, root))
        {
            ProjectFileEditor.EnsureIncluded(projectPath, path);
        }

        return new JsonObject
        {
            ["path"] = path,
            ["steps"] = Steps($"restored {path}"),
        };
    }

    private static JsonObject MoveFile(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var root = Path.GetDirectoryName(solutionPath)!;
        var from = RequirePath(parameters, "from");
        var to = RequirePath(parameters, "to");
        if (!OperationValidator.IsWithin(root, from) || !OperationValidator.IsWithin(root, to))
        {
            throw OutOfSolution(from);
        }
        if (!File.Exists(from) && !Directory.Exists(from))
        {
            throw new RpcException(ErrorCodes.OperationRejected, $"'{from}' does not exist.");
        }
        if (File.Exists(to) || Directory.Exists(to))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"'{to}' already exists; refusing to overwrite it.");
        }

        var logicalPath = OptionalString(parameters, "logicalPath");
        var sourceProject = OptionalString(parameters, "sourceProjectPath");
        var targetProject = OptionalString(parameters, "targetProjectPath");
        Directory.CreateDirectory(Path.GetDirectoryName(to)!);
        var isDirectory = Directory.Exists(from);
        if (isDirectory)
        {
            Directory.Move(from, to);
        }
        else
        {
            File.Move(from, to);
        }

        if (!string.IsNullOrEmpty(sourceProject) && File.Exists(sourceProject))
        {
            ProjectFileEditor.RemoveIncluded(sourceProject, from);
        }
        if (!string.IsNullOrEmpty(targetProject) && File.Exists(targetProject))
        {
            if (string.Equals(sourceProject, targetProject, StringComparison.Ordinal))
            {
                ProjectFileEditor.RenameIncluded(targetProject, from, to, isDirectory);
            }
            else
            {
                ProjectFileEditor.EnsureIncluded(targetProject, to, logicalPath);
            }
        }

        return new JsonObject
        {
            ["path"] = to,
            ["previousPath"] = from,
            ["steps"] = Steps($"moved {from} to {to}"),
        };
    }

    private static JsonObject AddProjectReference(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var root = Path.GetDirectoryName(solutionPath)!;
        var projectPath = RequirePath(parameters, "projectPath");
        var targetPath = RequirePath(parameters, "targetPath");
        if (!File.Exists(projectPath) || !File.Exists(targetPath))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                "Both projects must exist before a reference can be added.");
        }

        var graph = ReadProjectGraph(root);
        if (ReachesTarget(graph, targetPath, projectPath))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                "The reference would create a circular project dependency.");
        }

        var document = System.Xml.Linq.XDocument.Parse(
            File.ReadAllText(projectPath),
            System.Xml.Linq.LoadOptions.PreserveWhitespace);
        var projectDirectory = Path.GetDirectoryName(projectPath)!;
        var relative = Path.GetRelativePath(projectDirectory, targetPath).Replace('\\', '/');
        var exists = document.Descendants()
            .Where(element => element.Name.LocalName == "ProjectReference")
            .Any(element =>
                string.Equals(
                    (string?)element.Attribute("Include"),
                    relative,
                    StringComparison.OrdinalIgnoreCase));
        if (!exists)
        {
            var ns = document.Root!.Name.Namespace;
            var itemGroup = document.Root!
                .Elements()
                .LastOrDefault(element => element.Name.LocalName == "ItemGroup")
                ?? new System.Xml.Linq.XElement(ns + "ItemGroup");
            if (itemGroup.Parent is null)
            {
                document.Root.Add(itemGroup);
            }
            itemGroup.Add(new System.Xml.Linq.XElement(
                ns + "ProjectReference",
                new System.Xml.Linq.XAttribute("Include", relative)));
            document.Save(projectPath);
        }

        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["targetPath"] = targetPath,
            ["steps"] = Steps($"added reference {relative}"),
        };
    }

    private static JsonObject RemoveProjectReference(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var projectPath = RequirePath(parameters, "projectPath");
        var targetPath = RequirePath(parameters, "targetPath");
        if (!File.Exists(projectPath))
        {
            throw new RpcException(ErrorCodes.OperationRejected, "The project does not exist.");
        }

        var document = System.Xml.Linq.XDocument.Parse(
            File.ReadAllText(projectPath),
            System.Xml.Linq.LoadOptions.PreserveWhitespace);
        var projectDirectory = Path.GetDirectoryName(projectPath)!;
        var removed = 0;
        foreach (var element in document.Descendants()
            .Where(element => element.Name.LocalName == "ProjectReference")
            .ToList())
        {
            var include = (string?)element.Attribute("Include");
            if (string.IsNullOrEmpty(include))
            {
                continue;
            }

            var resolved = Path.GetFullPath(
                Path.Combine(projectDirectory, include.Replace('/', Path.DirectorySeparatorChar)));
            if (string.Equals(resolved, targetPath, StringComparison.Ordinal))
            {
                element.Remove();
                removed++;
            }
        }

        if (removed > 0)
        {
            document.Save(projectPath);
        }

        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["removed"] = removed,
            ["steps"] = Steps($"removed {removed} reference(s)"),
        };
    }

    private static JsonObject AddPackage(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var projectPath = RequirePath(parameters, "projectPath");
        var package = RequireString(parameters, "package");
        var version = OptionalString(parameters, "version");
        if (!File.Exists(projectPath))
        {
            throw new RpcException(ErrorCodes.OperationRejected, "The project does not exist.");
        }

        var document = System.Xml.Linq.XDocument.Parse(
            File.ReadAllText(projectPath),
            System.Xml.Linq.LoadOptions.PreserveWhitespace);
        var existing = document.Descendants()
            .FirstOrDefault(element =>
                element.Name.LocalName == "PackageReference"
                && string.Equals((string?)element.Attribute("Include"), package, StringComparison.OrdinalIgnoreCase));
        if (existing is not null)
        {
            if (!string.IsNullOrEmpty(version))
            {
                existing.SetAttributeValue("Version", version);
            }
        }
        else
        {
            var ns = document.Root!.Name.Namespace;
            var itemGroup = document.Root!
                .Elements()
                .LastOrDefault(element => element.Name.LocalName == "ItemGroup")
                ?? new System.Xml.Linq.XElement(ns + "ItemGroup");
            if (itemGroup.Parent is null)
            {
                document.Root.Add(itemGroup);
            }
            var item = new System.Xml.Linq.XElement(
                ns + "PackageReference",
                new System.Xml.Linq.XAttribute("Include", package));
            if (!string.IsNullOrEmpty(version))
            {
                item.SetAttributeValue("Version", version);
            }
            itemGroup.Add(item);
        }

        document.Save(projectPath);
        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["package"] = package,
            ["version"] = version,
            ["steps"] = Steps($"set {package} to {version ?? "the latest version"}"),
        };
    }

    private static JsonObject RemovePackage(
        SolutionModel model,
        string solutionPath,
        JsonElement parameters)
    {
        var projectPath = RequirePath(parameters, "projectPath");
        var package = RequireString(parameters, "package");
        if (!File.Exists(projectPath))
        {
            throw new RpcException(ErrorCodes.OperationRejected, "The project does not exist.");
        }

        var document = System.Xml.Linq.XDocument.Parse(
            File.ReadAllText(projectPath),
            System.Xml.Linq.LoadOptions.PreserveWhitespace);
        var removed = 0;
        foreach (var element in document.Descendants()
            .Where(element => element.Name.LocalName == "PackageReference")
            .ToList())
        {
            if (string.Equals((string?)element.Attribute("Include"), package, StringComparison.OrdinalIgnoreCase))
            {
                element.Remove();
                removed++;
            }
        }

        if (removed > 0)
        {
            document.Save(projectPath);
        }

        return new JsonObject
        {
            ["projectPath"] = projectPath,
            ["package"] = package,
            ["removed"] = removed,
            ["steps"] = Steps($"removed package {package}"),
        };
    }

    private static JsonObject CreateBuildDimension(
        SolutionModel model,
        JsonElement parameters,
        bool isPlatform)
    {
        var name = RequireString(parameters, "name");
        if (BuildDimensions(model, isPlatform).Any(value => string.Equals(value, name, StringComparison.OrdinalIgnoreCase)))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"'{name}' already exists.");
        }

        var copyFrom = OptionalString(parameters, "copyFrom");
        AddBuildDimension(model, name, isPlatform);
        if (!string.IsNullOrEmpty(copyFrom))
        {
            CopyMappings(model, copyFrom, name, isPlatform);
        }

        return new JsonObject
        {
            ["name"] = name,
            ["steps"] = Steps($"created {(isPlatform ? "platform" : "configuration")} {name}"),
        };
    }

    private static JsonObject RenameBuildDimension(
        SolutionModel model,
        JsonElement parameters,
        bool isPlatform)
    {
        var from = RequireString(parameters, "from");
        var to = RequireString(parameters, "name");
        if (!BuildDimensions(model, isPlatform).Any(value => string.Equals(value, from, StringComparison.Ordinal)))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"'{from}' does not exist.");
        }

        AddBuildDimension(model, to, isPlatform);
        CopyMappings(model, from, to, isPlatform);
        RemoveBuildDimension(model, from, isPlatform);

        return new JsonObject
        {
            ["name"] = to,
            ["previousName"] = from,
            ["steps"] = Steps($"renamed {from} to {to}"),
        };
    }

    private static JsonObject DeleteBuildDimension(
        SolutionModel model,
        JsonElement parameters,
        bool isPlatform)
    {
        var name = RequireString(parameters, "name");
        if (!BuildDimensions(model, isPlatform).Any(value => string.Equals(value, name, StringComparison.Ordinal)))
        {
            throw new RpcException(
                ErrorCodes.OperationRejected,
                $"'{name}' does not exist.");
        }

        RemoveBuildDimension(model, name, isPlatform);
        return new JsonObject
        {
            ["name"] = name,
            ["steps"] = Steps($"deleted {name}"),
        };
    }

    private static IEnumerable<string> BuildDimensions(SolutionModel model, bool isPlatform) =>
        isPlatform ? model.Platforms : model.BuildTypes;

    private static void AddBuildDimension(SolutionModel model, string name, bool isPlatform)
    {
        if (isPlatform)
        {
            model.AddPlatform(name);
        }
        else
        {
            model.AddBuildType(name);
        }
    }

    private static void RemoveBuildDimension(SolutionModel model, string name, bool isPlatform)
    {
        if (isPlatform)
        {
            model.RemovePlatform(name);
        }
        else
        {
            model.RemoveBuildType(name);
        }
    }

    private static void CopyMappings(
        SolutionModel model,
        string source,
        string target,
        bool isPlatform)
    {
        var platforms = model.Platforms.ToList();
        var configurations = model.BuildTypes.ToList();
        foreach (var project in model.SolutionProjects)
        {
            if (isPlatform)
            {
                foreach (var configuration in configurations)
                {
                    var value = TryGetProjectConfiguration(project, configuration, source);
                    if (value is not null)
                    {
                        project.AddProjectConfigurationRule(new ConfigurationRule(
                            BuildDimension.Platform,
                            configuration,
                            target,
                            value));
                    }
                }
            }
            else
            {
                foreach (var platform in platforms)
                {
                    var value = TryGetProjectConfiguration(project, source, platform);
                    if (value is not null)
                    {
                        project.AddProjectConfigurationRule(new ConfigurationRule(
                            BuildDimension.BuildType,
                            target,
                            platform,
                            value));
                    }
                }
            }
        }
    }

    private static string? TryGetProjectConfiguration(
        SolutionProjectModel project,
        string configuration,
        string platform)
    {
        try
        {
            var mapping = project.GetProjectConfiguration(configuration, platform);
            return string.IsNullOrEmpty(mapping.BuildType)
                ? null
                : $"{mapping.BuildType}|{mapping.Platform}";
        }
        catch (Exception)
        {
            return null;
        }
    }

    private static JsonArray Steps(params string[] steps)
    {
        var array = new JsonArray();
        foreach (var step in steps)
        {
            array.Add(step);
        }
        return array;
    }

    private static HashSet<string> ReadProjectGraph(string root)
    {
        return new HashSet<string>(
            Directory
                .EnumerateFiles(root, "*.csproj", SearchOption.AllDirectories)
                .Where(path => !path.Contains($"{Path.DirectorySeparatorChar}obj{Path.DirectorySeparatorChar}", StringComparison.Ordinal)
                    && !path.Contains($"{Path.DirectorySeparatorChar}bin{Path.DirectorySeparatorChar}", StringComparison.Ordinal)),
            StringComparer.Ordinal);
    }

    private static bool ReachesTarget(
        HashSet<string> projects,
        string current,
        string target,
        HashSet<string>? visited = null)
    {
        visited ??= new HashSet<string>(StringComparer.Ordinal);
        if (!projects.Contains(current) || !visited.Add(current))
        {
            return false;
        }
        if (string.Equals(current, target, StringComparison.Ordinal))
        {
            return true;
        }

        var directory = Path.GetDirectoryName(current)!;
        try
        {
            var document = System.Xml.Linq.XDocument.Parse(File.ReadAllText(current));
            foreach (var include in document.Descendants()
                .Where(element => element.Name.LocalName == "ProjectReference")
                .Select(element => (string?)element.Attribute("Include"))
                .Where(include => !string.IsNullOrEmpty(include)))
            {
                var resolved = Path.GetFullPath(
                    Path.Combine(directory, include!.Replace('/', Path.DirectorySeparatorChar)));
                if (ReachesTarget(projects, resolved, target, visited))
                {
                    return true;
                }
            }
        }
        catch (Exception)
        {
            // A project that cannot be parsed cannot contribute to a cycle.
        }

        return false;
    }

    private static IReadOnlyList<string> ProjectPaths(JsonElement parameters, string root)
    {
        if (parameters.ValueKind != JsonValueKind.Object
            || !parameters.TryGetProperty("projectPaths", out var paths)
            || paths.ValueKind != JsonValueKind.Array)
        {
            return [];
        }

        return paths.EnumerateArray()
            .Where(entry => entry.ValueKind == JsonValueKind.String)
            .Select(entry => Path.GetFullPath(entry.GetString()!))
            .Where(path => OperationValidator.IsWithin(root, path) && File.Exists(path))
            .ToList();
    }

    private static string RequirePath(JsonElement parameters, string name) =>
        Path.GetFullPath(RequireString(parameters, name));

    private static RpcException OutOfSolution(string path) =>
        new(
            ErrorCodes.OperationRejected,
            $"Path '{path}' is outside the solution.");

    private static bool OptionalBool(JsonElement parameters, string name) =>
        parameters.ValueKind == JsonValueKind.Object
            && parameters.TryGetProperty(name, out var value)
            && value.ValueKind == JsonValueKind.True;

    private static async Task SaveAtomicallyAsync(
        ISolutionSerializer serializer,
        string solutionPath,
        SolutionModel model,
        CancellationToken cancellationToken)
    {
        var directory = Path.GetDirectoryName(solutionPath) ?? string.Empty;
        var extension = Path.GetExtension(solutionPath);
        var temporaryPath = Path.Combine(
            directory,
            $".{Path.GetFileNameWithoutExtension(solutionPath)}.zed-tmp{extension}");

        try
        {
            await serializer
                .SaveAsync(temporaryPath, model, cancellationToken)
                .ConfigureAwait(false);
            File.Move(temporaryPath, solutionPath, overwrite: true);
        }
        finally
        {
            if (File.Exists(temporaryPath))
            {
                File.Delete(temporaryPath);
            }
        }
    }

    private static string NormalizeFolderPath(string path)
    {
        var trimmed = path.Replace('\\', '/').Trim('/');
        return $"/{trimmed}/";
    }

    private static string ParentPath(string path)
    {
        var trimmed = path.Trim('/');
        var index = trimmed.LastIndexOf('/');
        return index < 0 ? string.Empty : trimmed[..index];
    }

    private static string? OptionalString(JsonElement parameters, string name) =>
        parameters.ValueKind == JsonValueKind.Object
            && parameters.TryGetProperty(name, out var value)
            && value.ValueKind == JsonValueKind.String
            ? value.GetString()
            : null;

    private static string RequireString(JsonElement parameters, string name) =>
        parameters.ValueKind == JsonValueKind.Object
            && parameters.TryGetProperty(name, out var value)
            && value.ValueKind == JsonValueKind.String
            && !string.IsNullOrEmpty(value.GetString())
            ? value.GetString()!
            : throw RpcException.InvalidParams($"'{name}' is required.");
}
