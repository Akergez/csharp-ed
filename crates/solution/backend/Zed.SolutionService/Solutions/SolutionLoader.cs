using System.Collections.Concurrent;

using Microsoft.Build.Evaluation;
using Microsoft.VisualStudio.SolutionPersistence;
using Microsoft.VisualStudio.SolutionPersistence.Model;
using Microsoft.VisualStudio.SolutionPersistence.Serializer;
using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Loads a solution through SolutionPersistence and then evaluates each C#
/// project independently. A failure in one project is recorded as a diagnostic
/// and must not prevent the rest of the hierarchy from being returned.
/// </summary>
public sealed class SolutionLoader
{
    private const string CSharpProjectExtension = ".csproj";

    private readonly ConcurrentDictionary<string, NodeBuilder> projectCache = new(StringComparer.Ordinal);

    private static readonly string[] FileKinds = ["Compile", "Content", "None", "EmbeddedResource"];

    public Task<SolutionSnapshot> LoadAsync(
        string solutionPath,
        long generation,
        CancellationToken cancellationToken) =>
        LoadAsync(solutionPath, generation, configuration: null, platform: null, cancellationToken);

    public async Task<SolutionSnapshot> LoadAsync(
        string solutionPath,
        long generation,
        string? configuration,
        string? platform,
        CancellationToken cancellationToken)
    {
        JsonRpc.BuildEnvironment.Initialize();
        using var workspace = new SolutionWorkspace();

        solutionPath = Path.GetFullPath(solutionPath);
        if (!File.Exists(solutionPath))
        {
            throw RpcException.NotFound("The solution file does not exist.");
        }

        var serializer = SolutionSerializers.GetSerializerByMoniker(solutionPath)
            ?? throw RpcException.InvalidParams("Only .sln and .slnx solutions are supported.");
        var format = Path.GetExtension(solutionPath).TrimStart('.').ToLowerInvariant();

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
            throw new RpcException(ErrorCodes.OperationRejected, "The solution file could not be parsed.");
        }

        var rootDirectory = Path.GetDirectoryName(solutionPath) ?? string.Empty;
        var configurations = model.BuildTypes.Count > 0 ? model.BuildTypes.ToArray() : ["Debug", "Release"];
        var platforms = model.Platforms.Count > 0 ? model.Platforms.ToArray() : ["Any CPU"];
        var activeConfiguration = configuration is not null
            && configurations.Contains(configuration, StringComparer.Ordinal)
            ? configuration
            : configurations.FirstOrDefault() ?? "Debug";
        var activePlatform = platform is not null
            && platforms.Contains(platform, StringComparer.Ordinal)
            ? platform
            : platforms.FirstOrDefault() ?? "Any CPU";

        var diagnostics = new List<SolutionDiagnostic>();
        var projectEntries = new List<ProjectEntry>();
        var canonicalToProject = new Dictionary<string, ProjectEntry>(StringComparer.Ordinal);

        foreach (var solutionProject in model.SolutionProjects)
        {
            cancellationToken.ThrowIfCancellationRequested();

            var absolutePath = Path.GetFullPath(
                Path.Combine(rootDirectory, solutionProject.FilePath));
            var projectId = solutionProject.IsDefaultId || solutionProject.Id == Guid.Empty
                ? SolutionIds.ProjectFromPath(absolutePath)
                : SolutionIds.Project(solutionProject.Id.ToString("D"));
            var entry = new ProjectEntry(
                solutionProject,
                projectId,
                absolutePath,
                SolutionFolderPath(solutionProject.Parent));
            projectEntries.Add(entry);
            canonicalToProject[SolutionIds.NormalizePath(absolutePath)] = entry;
        }

        var solutionFolderBuilders = BuildSolutionFolders(model, diagnostics);

        var projectNodes = new Dictionary<string, NodeBuilder>(StringComparer.Ordinal);
        var fingerprintInputs = new List<string> { solutionPath };
        var activeCacheKeys = new HashSet<string>(StringComparer.Ordinal);
        foreach (var entry in projectEntries)
        {
            cancellationToken.ThrowIfCancellationRequested();
            fingerprintInputs.Add(entry.AbsolutePath);

            var projectFingerprint = SolutionIds.Fingerprint([entry.AbsolutePath]);
            var projectConfiguration = activeConfiguration;
            var projectPlatform = activePlatform;
            try
            {
                var mapping = entry.Project.GetProjectConfiguration(activeConfiguration, activePlatform);
                if (!string.IsNullOrEmpty(mapping.BuildType))
                {
                    projectConfiguration = mapping.BuildType;
                }
                if (!string.IsNullOrEmpty(mapping.Platform))
                {
                    projectPlatform = mapping.Platform;
                }
            }
            catch (ArgumentException)
            {
                // Projects without an explicit rule use the active solution values.
            }

            var cacheKey = string.Join(
                '|',
                entry.ProjectId,
                projectConfiguration,
                projectPlatform,
                projectFingerprint);
            activeCacheKeys.Add(cacheKey);

            if (!projectCache.TryGetValue(cacheKey, out var projectNode))
            {
                projectNode = LoadProjectNode(entry, canonicalToProject, workspace, projectConfiguration, projectPlatform, cancellationToken);
                projectNode.Fingerprint = projectFingerprint;
                projectCache[cacheKey] = projectNode;
            }

            projectNodes[entry.ProjectId] = projectNode;

            if (entry.SolutionFolderPath is { Length: > 0 } folderPath
                && solutionFolderBuilders.TryGetValue(folderPath, out var folder))
            {
                folder.Children.Add(projectNode);
            }
        }

        foreach (var cacheKey in projectCache.Keys)
        {
            if (!activeCacheKeys.Contains(cacheKey))
            {
                projectCache.TryRemove(cacheKey, out _);
            }
        }

        var topLevelProjects = projectEntries
            .Where(entry => string.IsNullOrEmpty(entry.SolutionFolderPath))
            .Select(entry => projectNodes[entry.ProjectId])
            .ToList();

        var solutionFolderNodes = solutionFolderBuilders.Values
            .Where(builder => builder.ParentPath is null)
            .OrderBy(builder => builder.LogicalPath, StringComparer.Ordinal)
            .Select(builder => builder.Build())
            .ToList();

        var launchTargets = projectEntries
            .Select(entry => projectNodes[entry.ProjectId])
            .SelectMany(node => node.LaunchTargets)
            .ToList();

        return new SolutionSnapshot
        {
            Generation = generation,
            SolutionPath = SolutionIds.NormalizePath(solutionPath),
            Name = Path.GetFileNameWithoutExtension(solutionPath),
            Format = format,
            RootDirectory = SolutionIds.NormalizePath(rootDirectory),
            Fingerprint = SolutionIds.Fingerprint(fingerprintInputs),
            Configurations = configurations,
            Platforms = platforms,
            SolutionFolders = solutionFolderNodes,
            Projects = topLevelProjects.Select(node => node.Build()).ToList(),
            LaunchTargets = launchTargets,
            Diagnostics = diagnostics,
        };
    }

    private Dictionary<string, NodeBuilder> BuildSolutionFolders(
        SolutionModel model,
        List<SolutionDiagnostic> diagnostics)
    {
        var builders = new Dictionary<string, NodeBuilder>(StringComparer.Ordinal);
        foreach (var folder in model.SolutionFolders)
        {
            var path = SolutionFolderPath(folder);
            if (string.IsNullOrEmpty(path) || builders.ContainsKey(path))
            {
                continue;
            }

            var parentPath = SolutionFolderPath(folder.Parent);
            var builder = new NodeBuilder
            {
                Id = SolutionIds.SolutionFolder(path),
                Kind = SolutionNodeKind.SolutionFolder,
                Name = folder.ActualDisplayName,
                LogicalPath = path,
                ParentPath = parentPath.Length == 0 ? null : parentPath,
                Capabilities = ["addProject", "addFolder", "rename", "delete"],
            };
            builders[path] = builder;
            if (parentPath.Length > 0 && builders.TryGetValue(parentPath, out var parent))
            {
                parent.Children.Add(builder);
            }
            else if (parentPath.Length > 0)
            {
                diagnostics.Add(SolutionDiagnostic.Warning(
                    "A solution folder references a missing parent folder.",
                    path: path));
            }
        }

        return builders;
    }

    private static string SolutionFolderPath(SolutionFolderModel? folder)
    {
        if (folder is null)
        {
            return string.Empty;
        }

        var segments = new List<string>();
        var current = folder;
        while (current is not null)
        {
            segments.Add(current.ActualDisplayName);
            current = current.Parent;
        }

        segments.Reverse();
        return SolutionIds.NormalizeLogicalPath(string.Join('/', segments));
    }

    private static NodeBuilder LoadProjectNode(
        ProjectEntry entry,
        IReadOnlyDictionary<string, ProjectEntry> projectsByPath,
        SolutionWorkspace workspace,
        string configuration,
        string platform,
        CancellationToken cancellationToken)
    {
        var name = Path.GetFileNameWithoutExtension(entry.AbsolutePath);
        var node = new NodeBuilder
        {
            Id = entry.ProjectId,
            Kind = SolutionNodeKind.Project,
            Name = name,
            LogicalPath = Path.GetFileName(entry.AbsolutePath),
            PhysicalPath = SolutionIds.NormalizePath(entry.AbsolutePath),
            ProjectId = entry.ProjectId,
            Capabilities =
            [
                "openProject",
                "rename",
                "remove",
                "addFile",
                "addFolder",
                "addProjectReference",
                "addPackage",
                "update",
                "setStartup",
            ],
        };

        if (!entry.AbsolutePath.EndsWith(CSharpProjectExtension, StringComparison.OrdinalIgnoreCase))
        {
            node.Diagnostics.Add(SolutionDiagnostic.Warning(
                "This project type is not supported by the Solution Explorer; its files are not loaded.",
                entry.ProjectId,
                SolutionIds.NormalizePath(entry.AbsolutePath)));
            return node;
        }

        if (!File.Exists(entry.AbsolutePath))
        {
            node.Diagnostics.Add(SolutionDiagnostic.Error(
                "The project file does not exist.",
                entry.ProjectId,
                SolutionIds.NormalizePath(entry.AbsolutePath)));
            return node;
        }

        try
        {
            var loaded = workspace.LoadProject(
                entry.AbsolutePath,
                configuration,
                platform,
                cancellationToken);
            PopulateProject(node, entry, loaded, projectsByPath);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception exception)
        {
            // Surface the actual MSBuild reason instead of a generic message;
            // without it the panel cannot tell the user what is wrong with the
            // project file.
            var reason = exception.GetBaseException().Message;
            reason = string.Join(
                ' ',
                reason.Split(
                    ['\r', '\n'],
                    StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries));
            if (reason.Length > 500)
            {
                reason = reason[..500];
            }

            var message = string.IsNullOrEmpty(reason)
                ? "The project could not be evaluated by MSBuild."
                : $"The project could not be evaluated by MSBuild: {reason}";
            Console.Error.WriteLine($"{entry.AbsolutePath}: {message}");
            node.Diagnostics.Add(SolutionDiagnostic.Error(
                message,
                entry.ProjectId,
                SolutionIds.NormalizePath(entry.AbsolutePath)));
        }

        return node;
    }

    private static void PopulateProject(
        NodeBuilder node,
        ProjectEntry entry,
        LoadedProject loaded,
        IReadOnlyDictionary<string, ProjectEntry> projectsByPath)
    {
        var projectDirectory = Path.GetDirectoryName(entry.AbsolutePath) ?? string.Empty;
        var documents = new Dictionary<string, DocumentEntry>(StringComparer.Ordinal);
        var explicitFolders = new HashSet<string>(StringComparer.Ordinal);
        var references = new List<NodeBuilder>();
        var packages = new Dictionary<string, NodeBuilder>(StringComparer.Ordinal);

        foreach (var evaluation in loaded.Evaluations)
        {
            if (!node.TargetFrameworks.Contains(evaluation.TargetFramework))
            {
                node.TargetFrameworks.Add(evaluation.TargetFramework);
            }

            var outputDirectories = OutputDirectories(evaluation.Project, projectDirectory);
            foreach (var kind in FileKinds)
            {
                foreach (var item in evaluation.Project.GetItems(kind))
                {
                    if (item.GetMetadataValue("AutoGen").Equals("true", StringComparison.OrdinalIgnoreCase))
                    {
                        continue;
                    }

                    var physicalPath = item.GetMetadataValue("FullPath");
                    if (string.IsNullOrEmpty(physicalPath))
                    {
                        physicalPath = Path.GetFullPath(Path.Combine(projectDirectory, item.EvaluatedInclude));
                    }

                    // Items inside the project's own output/intermediate
                    // directories are build artifacts, not sources. The same
                    // goes for binary outputs that projects include explicitly:
                    // they are not navigable source files and only add noise.
                    if (outputDirectories.Any(directory => IsUnderDirectory(physicalPath, directory))
                        || (kind != "Compile"
                            && ArtifactExtensions.Contains(Path.GetExtension(physicalPath))))
                    {
                        continue;
                    }

                    var link = item.GetMetadataValue("Link");
                    var logicalPath = string.IsNullOrEmpty(link)
                        ? Path.GetRelativePath(projectDirectory, physicalPath)
                        : link;
                    if (string.IsNullOrEmpty(link)
                        && loaded.RoslynDocumentFolders.TryGetValue(
                            SolutionIds.NormalizePath(physicalPath),
                            out var roslynFolders)
                        && roslynFolders.Count > 0)
                    {
                        logicalPath = string.Join(
                            '/',
                            roslynFolders.Append(Path.GetFileName(physicalPath)));
                    }
                    logicalPath = SolutionIds.NormalizeLogicalPath(logicalPath);
                    if (logicalPath.Length == 0 || logicalPath.StartsWith("..", StringComparison.Ordinal))
                    {
                        logicalPath = Path.GetFileName(physicalPath);
                    }

                    var isLinked = !string.IsNullOrEmpty(link)
                        || !IsUnderDirectory(physicalPath, projectDirectory);
                    var key = kind + ":" + logicalPath;
                    if (documents.TryGetValue(key, out var existing))
                    {
                        if (!existing.IsLinked && isLinked)
                        {
                            existing.IsLinked = true;
                        }

                        continue;
                    }

                    documents[key] = new DocumentEntry(
                        logicalPath,
                        SolutionIds.NormalizePath(physicalPath),
                        isLinked,
                        kind == "Compile")
                    {
                        Exists = File.Exists(physicalPath),
                    };
                }
            }

            foreach (var item in evaluation.Project.GetItems("Folder"))
            {
                var folderPath = Path.GetFullPath(
                    Path.Combine(projectDirectory, item.EvaluatedInclude));
                if (outputDirectories.Any(directory => IsUnderDirectory(folderPath, directory)))
                {
                    continue;
                }

                var folder = SolutionIds.NormalizeLogicalPath(item.EvaluatedInclude);
                if (folder.Length > 0)
                {
                    explicitFolders.Add(folder);
                }
            }

            foreach (var item in evaluation.Project.GetItems("ProjectReference"))
            {
                var referencePath = item.GetMetadataValue("FullPath");
                if (string.IsNullOrEmpty(referencePath))
                {
                    referencePath = Path.GetFullPath(
                        Path.Combine(projectDirectory, item.EvaluatedInclude));
                }

                var targetEntry = projectsByPath.GetValueOrDefault(
                    SolutionIds.NormalizePath(referencePath));
                var targetKey = targetEntry?.ProjectId ?? SolutionIds.NormalizePath(referencePath);
                var referenceId = SolutionIds.ProjectReference(entry.ProjectId, targetKey);
                if (references.Any(reference => reference.Id == referenceId))
                {
                    continue;
                }

                references.Add(new NodeBuilder
                {
                    Id = referenceId,
                    Kind = SolutionNodeKind.ProjectReference,
                    Name = targetEntry is null
                        ? Path.GetFileNameWithoutExtension(referencePath)
                        : Path.GetFileNameWithoutExtension(targetEntry.AbsolutePath),
                    LogicalPath = SolutionIds.NormalizeLogicalPath(
                        Path.GetRelativePath(projectDirectory, referencePath)),
                    PhysicalPath = SolutionIds.NormalizePath(referencePath),
                    ProjectId = entry.ProjectId,
                    TargetId = targetEntry?.ProjectId,
                    Capabilities = ["remove", "openProject"],
                });
            }

            foreach (var item in evaluation.Project.GetItems("PackageReference"))
            {
                var packageName = item.EvaluatedInclude;
                if (string.IsNullOrEmpty(packageName) || packages.ContainsKey(packageName))
                {
                    continue;
                }

                var version = item.GetMetadataValue("VersionOverride");
                if (string.IsNullOrEmpty(version))
                {
                    version = item.GetMetadataValue("Version");
                }

                packages[packageName] = new NodeBuilder
                {
                    Id = SolutionIds.PackageReference(entry.ProjectId, packageName),
                    Kind = SolutionNodeKind.PackageReference,
                    Name = packageName,
                    ProjectId = entry.ProjectId,
                    DeclaredVersion = string.IsNullOrEmpty(version) ? null : version,
                    Capabilities = ["remove", "update"],
                };
            }

            var outputType = evaluation.Project.GetPropertyValue("OutputType");
            var runCommand = evaluation.Project.GetPropertyValue("RunCommand");
            var targetPath = evaluation.Project.GetPropertyValue("TargetPath");
            if (string.IsNullOrEmpty(targetPath))
            {
                var assemblyName = evaluation.Project.GetPropertyValue("AssemblyName");
                var outputPath = evaluation.Project.GetPropertyValue("OutputPath");
                if (!string.IsNullOrEmpty(assemblyName) && !string.IsNullOrEmpty(outputPath))
                {
                    targetPath = Path.GetFullPath(
                        Path.Combine(projectDirectory, outputPath, assemblyName + ".dll"));
                }
            }

            node.LaunchTargets.Add(new LaunchTarget
            {
                ProjectId = entry.ProjectId,
                ProjectPath = SolutionIds.NormalizePath(entry.AbsolutePath),
                TargetFramework = evaluation.TargetFramework,
                Configuration = loaded.Configuration,
                Platform = loaded.Platform,
                Command = string.IsNullOrEmpty(runCommand) ? "dotnet" : runCommand,
                Arguments = string.IsNullOrEmpty(runCommand)
                    ? []
                    : SplitArguments(evaluation.Project.GetPropertyValue("RunArguments")),
                WorkingDirectory = NullIfEmpty(evaluation.Project.GetPropertyValue("RunWorkingDirectory")),
                OutputPath = NullIfEmpty(targetPath),
                RunCommand = NullIfEmpty(runCommand),
                IsRunnable = IsRunnableOutput(outputType, runCommand),
            });
        }

        var resolvedPackages = AssetsFileReader.ReadResolvedVersions(Path.Combine(projectDirectory, "obj"));
        foreach (var (packageName, package) in packages)
        {
            if (resolvedPackages.TryGetValue(packageName, out var resolved))
            {
                package.ResolvedVersion = resolved;
            }

            node.Children.Add(package);
        }

        var rootFolders = new Dictionary<string, NodeBuilder>(StringComparer.Ordinal);
        foreach (var folder in explicitFolders)
        {
            EnsureFolder(node, rootFolders, folder, projectDirectory, isVirtual: true);
        }

        foreach (var document in documents.Values.OrderBy(document => document.LogicalPath, StringComparer.Ordinal))
        {
            var segments = document.LogicalPath.Split('/', StringSplitOptions.RemoveEmptyEntries);
            NodeBuilder? parent = null;
            var currentPath = string.Empty;
            for (var index = 0; index < segments.Length - 1; index++)
            {
                currentPath = currentPath.Length == 0 ? segments[index] : currentPath + "/" + segments[index];
                parent = EnsureFolder(node, rootFolders, currentPath, projectDirectory, document.IsLinked);
            }

            var documentNode = new NodeBuilder
            {
                Id = SolutionIds.Document(entry.ProjectId, document.LogicalPath),
                Kind = SolutionNodeKind.Document,
                Name = segments.Length > 0 ? segments[^1] : document.LogicalPath,
                LogicalPath = document.LogicalPath,
                PhysicalPath = document.PhysicalPath,
                ProjectId = entry.ProjectId,
                IsLinked = document.IsLinked,
                Capabilities = ["open", "rename", "delete", "move"],
            };

            if (!document.Exists)
            {
                documentNode.Diagnostics.Add(SolutionDiagnostic.Warning(
                    "The file referenced by the project does not exist.",
                    entry.ProjectId,
                    document.PhysicalPath));
            }

            (parent ?? node).Children.Add(documentNode);
        }

        node.Children.InsertRange(0, references);
    }

    private static NodeBuilder EnsureFolder(
        NodeBuilder projectNode,
        Dictionary<string, NodeBuilder> rootFolders,
        string logicalPath,
        string projectDirectory,
        bool isVirtual)
    {
        if (rootFolders.TryGetValue(logicalPath, out var existing))
        {
            if (isVirtual)
            {
                existing.IsVirtual = true;
            }

            return existing;
        }

        var segments = logicalPath.Split('/', StringSplitOptions.RemoveEmptyEntries);
        var name = segments.Length > 0 ? segments[^1] : logicalPath;
        var parentPath = segments.Length > 1 ? string.Join('/', segments[..^1]) : string.Empty;
        NodeBuilder? parent = parentPath.Length > 0
            ? EnsureFolder(projectNode, rootFolders, parentPath, projectDirectory, isVirtual)
            : null;

        var physicalDirectory = Path.Combine(projectDirectory, logicalPath);
        var folder = new NodeBuilder
        {
            Id = SolutionIds.Folder(projectNode.ProjectId!, logicalPath),
            Kind = SolutionNodeKind.Folder,
            Name = name,
            LogicalPath = logicalPath,
            PhysicalPath = SolutionIds.NormalizePath(physicalDirectory),
            ProjectId = projectNode.ProjectId,
            IsVirtual = isVirtual || !Directory.Exists(physicalDirectory),
            Capabilities = ["addFile", "addFolder", "rename", "delete"],
        };
        rootFolders[logicalPath] = folder;
        (parent ?? projectNode).Children.Add(folder);
        return folder;
    }

    private static readonly HashSet<string> ArtifactExtensions = new(StringComparer.OrdinalIgnoreCase)
    {
        ".dll",
        ".exe",
        ".pdb",
        ".so",
        ".dylib",
        ".a",
        ".lib",
        ".obj",
        ".o",
        ".cache",
        ".nupkg",
        ".snupkg",
        ".tlog",
        ".lastbuildstate",
        ".ilk",
        ".exp",
    };

    /// Evaluated output and intermediate directories for one target framework.
    /// `OutputPath`/`IntermediateOutputPath` already include the configuration
    /// and TFM segments, so multi-targeted layouts are covered.
    private static HashSet<string> OutputDirectories(
        Microsoft.Build.Evaluation.Project project,
        string projectDirectory)
    {
        var directories = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var property in new[]
        {
            "BaseOutputPath",
            "OutputPath",
            "BaseIntermediateOutputPath",
            "IntermediateOutputPath",
            "MSBuildProjectExtensionsPath",
        })
        {
            var value = project.GetPropertyValue(property);
            if (string.IsNullOrWhiteSpace(value))
            {
                continue;
            }

            // MSBuild reports paths with the separators of the project's
            // declared platform, which may be Windows-style on other OSes.
            var normalized = value.Replace('\\', Path.DirectorySeparatorChar);
            directories.Add(Path.GetFullPath(Path.Combine(projectDirectory, normalized)));
        }

        return directories;
    }

    private static bool IsUnderDirectory(string path, string directory)
    {
        var normalizedPath = Path.GetFullPath(path);
        var normalizedDirectory = Path.GetFullPath(directory)
            .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar)
            + Path.DirectorySeparatorChar;
        return normalizedPath.StartsWith(normalizedDirectory, StringComparison.OrdinalIgnoreCase)
            || string.Equals(normalizedPath, Path.GetFullPath(directory), StringComparison.OrdinalIgnoreCase);
    }

    private static bool IsRunnableOutput(string outputType, string runCommand) =>
        !string.IsNullOrEmpty(runCommand)
        || outputType.Equals("Exe", StringComparison.OrdinalIgnoreCase)
        || outputType.Equals("WinExe", StringComparison.OrdinalIgnoreCase);

    private static string[] SplitArguments(string arguments) =>
        string.IsNullOrWhiteSpace(arguments)
            ? []
            : arguments.Split(' ', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);

    private static string? NullIfEmpty(string value) => string.IsNullOrEmpty(value) ? null : value;

    internal sealed record ProjectEntry(
        SolutionProjectModel Project,
        string ProjectId,
        string AbsolutePath,
        string SolutionFolderPath);

    private sealed class DocumentEntry(
        string logicalPath,
        string physicalPath,
        bool isLinked,
        bool isCompile)
    {
        public string LogicalPath { get; } = logicalPath;

        public string PhysicalPath { get; } = physicalPath;

        public bool IsLinked { get; set; } = isLinked;

        public bool IsCompile { get; } = isCompile;

        public bool Exists { get; set; }
    }
}

internal sealed class NodeBuilder
{
    public required string Id { get; init; }

    public required string Kind { get; init; }

    public required string Name { get; init; }

    public string? LogicalPath { get; init; }

    public string? PhysicalPath { get; init; }

    public string? ProjectId { get; init; }

    public string? TargetId { get; init; }

    public string? Fingerprint { get; set; }

    public string? DeclaredVersion { get; init; }

    public string? ResolvedVersion { get; set; }

    public string? ParentPath { get; init; }

    public bool IsVirtual { get; set; }

    public bool IsLinked { get; set; }

    public IReadOnlyList<string> Capabilities { get; init; } = [];

    public List<SolutionDiagnostic> Diagnostics { get; } = [];

    public List<NodeBuilder> Children { get; } = [];

    public List<string?> TargetFrameworks { get; } = [];

    public List<LaunchTarget> LaunchTargets { get; } = [];

    public SolutionNode Build() => new()
    {
        Id = Id,
        Kind = Kind,
        Name = Name,
        LogicalPath = LogicalPath,
        PhysicalPath = PhysicalPath,
        ProjectId = ProjectId,
        TargetId = TargetId,
        Fingerprint = Fingerprint,
        DeclaredVersion = DeclaredVersion,
        ResolvedVersion = ResolvedVersion,
        TargetFramework = TargetFrameworks.Count == 1 ? TargetFrameworks[0] : null,
        IsVirtual = IsVirtual,
        IsLinked = IsLinked,
        Capabilities = Capabilities,
        Diagnostics = Diagnostics,
        Children = Children.Select(child => child.Build()).ToList(),
    };
}
