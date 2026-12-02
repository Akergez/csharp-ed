using System.Text.Json.Serialization;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Immutable description of a loaded solution. It is serialized verbatim to the
/// Rust side, so property names and shapes are part of the IPC contract.
/// </summary>
public sealed class SolutionSnapshot
{
    public int ProtocolVersion { get; init; } = JsonRpc.JsonRpcServer.ProtocolVersion;

    public long Generation { get; init; }

    public required string SolutionPath { get; init; }

    public required string Name { get; init; }

    /// <summary>Either <c>sln</c> or <c>slnx</c>.</summary>
    public required string Format { get; init; }

    public required string RootDirectory { get; init; }

    /// <summary>Hash over the solution and project files used for optimistic concurrency.</summary>
    public required string Fingerprint { get; init; }

    public IReadOnlyList<string> Configurations { get; init; } = [];

    public IReadOnlyList<string> Platforms { get; init; } = [];

    public IReadOnlyList<SolutionNode> SolutionFolders { get; init; } = [];

    public IReadOnlyList<SolutionNode> Projects { get; init; } = [];

    public IReadOnlyList<LaunchTarget> LaunchTargets { get; init; } = [];

    public IReadOnlyList<SolutionDiagnostic> Diagnostics { get; init; } = [];
}

public static class SolutionNodeKind
{
    public const string Solution = "solution";
    public const string SolutionFolder = "solutionFolder";
    public const string Project = "project";
    public const string Folder = "folder";
    public const string Document = "document";
    public const string ProjectReference = "projectReference";
    public const string PackageReference = "packageReference";
}

public sealed class SolutionNode
{
    public required string Id { get; init; }

    public required string Kind { get; init; }

    public required string Name { get; init; }

    /// <summary>Path relative to the project (for documents and folders) or the solution.</summary>
    public string? LogicalPath { get; init; }

    public string? PhysicalPath { get; init; }

    public string? ProjectId { get; init; }

    /// <summary>Stable id of the referenced project for project references.</summary>
    public string? TargetId { get; init; }

    /// <summary>
    /// Hash of the project file a project node was built from. Unchanged
    /// projects can be reused across reloads and reported to the UI as such.
    /// </summary>
    public string? Fingerprint { get; init; }

    public string? DeclaredVersion { get; init; }

    public string? ResolvedVersion { get; init; }

    public string? TargetFramework { get; init; }

    public bool IsVirtual { get; init; }

    public bool IsLinked { get; init; }

    public IReadOnlyList<string> Capabilities { get; init; } = [];

    public IReadOnlyList<SolutionNode> Children { get; init; } = [];

    public IReadOnlyList<SolutionDiagnostic> Diagnostics { get; init; } = [];
}

public sealed class SolutionDiagnostic
{
    public required string Severity { get; init; }

    public required string Message { get; init; }

    public string? ProjectId { get; init; }

    public string? Path { get; init; }

    public static SolutionDiagnostic Error(string message, string? projectId = null, string? path = null) =>
        new() { Severity = "error", Message = message, ProjectId = projectId, Path = path };

    public static SolutionDiagnostic Warning(string message, string? projectId = null, string? path = null) =>
        new() { Severity = "warning", Message = message, ProjectId = projectId, Path = path };
}

public sealed class LaunchTarget
{
    public required string ProjectId { get; init; }

    public required string ProjectPath { get; init; }

    public string? TargetFramework { get; init; }

    public string? Configuration { get; init; }

    public string? Platform { get; init; }

    public required string Command { get; init; }

    public IReadOnlyList<string> Arguments { get; init; } = [];

    public string? WorkingDirectory { get; init; }

    public string? OutputPath { get; init; }

    public string? RunCommand { get; init; }

    public bool IsRunnable { get; init; }

    public bool IsLibrary => !IsRunnable;
}

internal static class SolutionJson
{
    public static readonly System.Text.Json.JsonSerializerOptions Options = new()
    {
        PropertyNamingPolicy = System.Text.Json.JsonNamingPolicy.CamelCase,
        DictionaryKeyPolicy = System.Text.Json.JsonNamingPolicy.CamelCase,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
        WriteIndented = false,
    };
}
