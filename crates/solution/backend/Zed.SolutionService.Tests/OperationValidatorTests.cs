using System.Text.Json;
using System.Text.Json.Nodes;

using Zed.SolutionService.Protocol;
using Zed.SolutionService.Solutions;

namespace Zed.SolutionService.Tests;

public sealed class OperationValidatorTests
{
    private static string Root([System.Runtime.CompilerServices.CallerFilePath] string sourceFile = "") =>
        Path.GetFullPath(Path.Combine(Path.GetDirectoryName(sourceFile)!, "..", "fixtures"));

    private static SolutionSnapshot Snapshot(string root) => new()
    {
        Generation = 7,
        SolutionPath = Path.Combine(root, "App.sln"),
        Name = "App",
        Format = "sln",
        RootDirectory = root,
        Fingerprint = "solution",
        Configurations = ["Debug"],
        Platforms = ["Any CPU"],
        Projects =
        [
            new SolutionNode
            {
                Id = "proj:app",
                Kind = SolutionNodeKind.Project,
                Name = "App",
                PhysicalPath = Path.Combine(root, "App", "App.csproj"),
                Capabilities = ["rename", "delete", "update", "remove", "addFile"],
                Children =
                [
                    new SolutionNode
                    {
                        Id = "doc:program",
                        Kind = SolutionNodeKind.Document,
                        Name = "Program.cs",
                        PhysicalPath = Path.Combine(root, "App", "Program.cs"),
                        Capabilities = ["open"],
                    },
                ],
            },
        ],
    };

    private static JsonElement Params(JsonObject value) =>
        JsonDocument.Parse(value.ToJsonString()).RootElement.Clone();

    private static RpcException Validate(JsonObject parameters) =>
        Assert.Throws<RpcException>(() =>
            OperationValidator.Validate(Snapshot(Path.GetTempPath()), Params(parameters)));

    [Fact]
    public void RejectsStaleGeneration()
    {
        var error = Validate(new JsonObject
        {
            ["generation"] = 6,
            ["operation"] = "rename",
            ["targetIds"] = new JsonArray("proj:app"),
        });
        Assert.Equal(ErrorCodes.OperationRejected, error.Code);
        Assert.Contains("generation", error.Message, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void RejectsPathsOutsideTheSolution()
    {
        var error = Validate(new JsonObject
        {
            ["generation"] = 7,
            ["operation"] = "rename",
            ["targetIds"] = new JsonArray("proj:app"),
            ["paths"] = new JsonArray(new JsonObject
            {
                ["path"] = Path.Combine(Path.GetTempPath(), "..", "outside.csproj"),
                ["fingerprint"] = "whatever",
            }),
        });
        Assert.Equal(ErrorCodes.OperationRejected, error.Code);
        Assert.Contains("outside the solution", error.Message, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void RejectsNamesThatCouldEscapeOrRunCommands()
    {
        foreach (var name in new[] { "../../outside", "file; rm -rf /", "a/b", ".." })
        {
            var error = Validate(new JsonObject
            {
                ["generation"] = 7,
                ["operation"] = "createFile",
                ["targetIds"] = new JsonArray("proj:app"),
                ["names"] = new JsonArray(name),
            });
            Assert.Equal(ErrorCodes.OperationRejected, error.Code);
            Assert.Contains("not valid", error.Message, StringComparison.OrdinalIgnoreCase);
        }
    }

    [Fact]
    public void RejectsUnknownTargetsAndUnsupportedOperations()
    {
        var unknown = Validate(new JsonObject
        {
            ["generation"] = 7,
            ["operation"] = "rename",
            ["targetIds"] = new JsonArray("proj:missing"),
        });
        Assert.Contains("not part of the loaded solution", unknown.Message, StringComparison.OrdinalIgnoreCase);

        var unsupported = Validate(new JsonObject
        {
            ["generation"] = 7,
            ["operation"] = "runArbitraryCommand",
        });
        Assert.Contains("not supported", unsupported.Message, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void RejectsFilesChangedOutsideZed()
    {
        var root = Path.Combine(Path.GetTempPath(), $"zed-operation-{Guid.NewGuid():N}");
        Directory.CreateDirectory(Path.Combine(root, "App"));
        try
        {
            var project = Path.Combine(root, "App", "App.csproj");
            File.WriteAllText(project, "<Project />");
            var snapshot = Snapshot(root);

            OperationValidator.Validate(snapshot, Params(new JsonObject
            {
                ["generation"] = 7,
                ["operation"] = "rename",
                ["targetIds"] = new JsonArray("proj:app"),
                ["paths"] = new JsonArray(new JsonObject
                {
                    ["path"] = project,
                    ["fingerprint"] = SolutionIds.Fingerprint([project]),
                }),
            }));

            File.WriteAllText(project, "<Project><PropertyGroup /></Project>");
            var error = Assert.Throws<RpcException>(() =>
                OperationValidator.Validate(snapshot, Params(new JsonObject
                {
                    ["generation"] = 7,
                    ["operation"] = "rename",
                    ["targetIds"] = new JsonArray("proj:app"),
                    ["paths"] = new JsonArray(new JsonObject
                    {
                        ["path"] = project,
                        ["fingerprint"] = SolutionIds.Fingerprint([project])
                            .Insert(0, "stale-"),
                    }),
                })));
            Assert.Contains("changed outside Zed", error.Message, StringComparison.OrdinalIgnoreCase);
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [Fact]
    public void IncludeOperationsRepeatCapabilityAndPhysicalPathChecks()
    {
        var root = Path.GetTempPath();
        var snapshot = Snapshot(root);

        var capability = Assert.Throws<RpcException>(() =>
            OperationValidator.Validate(snapshot, Params(new JsonObject
            {
                ["generation"] = 7,
                ["operation"] = "removeInclude",
                ["targetIds"] = new JsonArray("doc:program"),
                ["path"] = Path.Combine(root, "App", "Program.cs"),
                ["projectPath"] = Path.Combine(root, "App", "App.csproj"),
            })));
        Assert.Contains("does not support 'delete'", capability.Message, StringComparison.Ordinal);

        var traversal = Assert.Throws<RpcException>(() =>
            OperationValidator.Validate(snapshot, Params(new JsonObject
            {
                ["generation"] = 7,
                ["operation"] = "addInclude",
                ["targetIds"] = new JsonArray("proj:app"),
                ["path"] = Path.Combine(root, "..", "Outside.cs"),
                ["projectPath"] = Path.Combine(root, "App", "App.csproj"),
            })));
        Assert.Contains("outside the solution", traversal.Message, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void AcceptsAValidPlan()
    {
        OperationValidator.Validate(Snapshot(Path.GetTempPath()), Params(new JsonObject
        {
            ["generation"] = 7,
            ["operation"] = "rename",
            ["targetIds"] = new JsonArray("proj:app"),
            ["names"] = new JsonArray("App2"),
        }));
    }
}
