using Microsoft.Build.Evaluation;
using Microsoft.CodeAnalysis.MSBuild;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// MSBuild evaluation for one solution load. Evaluations are created per target
/// framework so that multi-targeted projects contribute every TFM without
/// requiring a workspace reload.
/// </summary>
public sealed class SolutionWorkspace : IDisposable
{
    private readonly ProjectCollection _collection = new();

    public LoadedProject LoadProject(
        string projectPath,
        string configuration,
        string platform,
        CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();

        var baseProject = Evaluate(projectPath, configuration, platform, targetFramework: null);
        var targetFrameworks = ReadTargetFrameworks(baseProject);
        var evaluations = new List<ProjectEvaluation>();
        if (targetFrameworks.Count == 0)
        {
            evaluations.Add(new ProjectEvaluation(null, baseProject));
        }
        else
        {
            foreach (var targetFramework in targetFrameworks)
            {
                evaluations.Add(new ProjectEvaluation(
                    targetFramework,
                    Evaluate(projectPath, configuration, platform, targetFramework)));
            }
        }

        var roslynFolders = TryReadRoslynFolders(projectPath, cancellationToken);
        return new LoadedProject(evaluations, roslynFolders, configuration, platform);
    }

    private Project Evaluate(
        string projectPath,
        string configuration,
        string platform,
        string? targetFramework)
    {
        var globalProperties = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
        {
            ["Configuration"] = configuration,
            ["Platform"] = platform,
        };

        if (targetFramework is not null)
        {
            globalProperties["TargetFramework"] = targetFramework;
        }

        return _collection.LoadProject(projectPath, globalProperties, toolsVersion: null);
    }

    private static List<string> ReadTargetFrameworks(Project project)
    {
        var targetFrameworks = project.GetPropertyValue("TargetFrameworks");
        if (!string.IsNullOrWhiteSpace(targetFrameworks))
        {
            return targetFrameworks
                .Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .ToList();
        }

        var targetFramework = project.GetPropertyValue("TargetFramework");
        return string.IsNullOrWhiteSpace(targetFramework) ? [] : [targetFramework.Trim()];
    }

    /// <summary>
    /// Roslyn is used for its logical document folders. It is best-effort: a
    /// workspace failure must not turn a project that MSBuild evaluated fine into
    /// a failed project.
    /// </summary>
    private static Dictionary<string, IReadOnlyList<string>> TryReadRoslynFolders(
        string projectPath,
        CancellationToken cancellationToken)
    {
        var folders = new Dictionary<string, IReadOnlyList<string>>(StringComparer.Ordinal);
        try
        {
            using var workspace = MSBuildWorkspace.Create();
            workspace.SkipUnrecognizedProjects = true;
            var project = workspace
                .OpenProjectAsync(projectPath, progress: null, cancellationToken)
                .GetAwaiter()
                .GetResult();

            foreach (var document in project.Documents)
            {
                if (document.FilePath is { Length: > 0 } filePath)
                {
                    folders[SolutionIds.NormalizePath(filePath)] = document.Folders;
                }
            }

            foreach (var document in project.AdditionalDocuments)
            {
                if (document.FilePath is { Length: > 0 } filePath)
                {
                    folders[SolutionIds.NormalizePath(filePath)] = document.Folders;
                }
            }
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception)
        {
            folders.Clear();
        }

        return folders;
    }

    public void Dispose() => _collection.Dispose();
}

public sealed record ProjectEvaluation(string? TargetFramework, Project Project);

public sealed record LoadedProject(
    IReadOnlyList<ProjectEvaluation> Evaluations,
    IReadOnlyDictionary<string, IReadOnlyList<string>> RoslynDocumentFolders,
    string Configuration,
    string Platform);
