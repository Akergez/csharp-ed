using System.Text.Json;
using System.Text.Json.Nodes;

using Microsoft.VisualStudio.SolutionPersistence;
using Microsoft.VisualStudio.SolutionPersistence.Model;
using Microsoft.VisualStudio.SolutionPersistence.Serializer;

using Zed.SolutionService.Protocol;
using Zed.SolutionService.Solutions;

namespace Zed.SolutionService.Tests;

public sealed class SolutionEditorTests
{
    private static string FixturesDirectory([System.Runtime.CompilerServices.CallerFilePath] string sourceFile = "") =>
        Path.GetFullPath(Path.Combine(Path.GetDirectoryName(sourceFile)!, "..", "fixtures"));

    private static string CopyFixture(string solutionName)
    {
        var sourceDirectory = Path.Combine(FixturesDirectory(), "BasicSolution");
        var temporaryDirectory = Path.Combine(
            Path.GetTempPath(),
            "zed-solution-editor-tests",
            Guid.NewGuid().ToString("N"),
            "BasicSolution");
        CopyDirectory(sourceDirectory, temporaryDirectory);
        return Path.Combine(temporaryDirectory, solutionName);
    }

    private static void CopyDirectory(string source, string destination)
    {
        Directory.CreateDirectory(destination);
        foreach (var file in Directory.GetFiles(source))
        {
            File.Copy(file, Path.Combine(destination, Path.GetFileName(file)));
        }
        foreach (var directory in Directory.GetDirectories(source))
        {
            if (Path.GetFileName(directory) is "bin" or "obj")
            {
                continue;
            }
            CopyDirectory(directory, Path.Combine(destination, Path.GetFileName(directory)));
        }
    }

    private static async Task<SolutionModel> OpenAsync(string solutionPath)
    {
        var serializer = SolutionSerializers.GetSerializerByMoniker(solutionPath)!;
        return await serializer.OpenAsync(solutionPath, CancellationToken.None);
    }

    private static JsonElement Parameters(JsonObject value) =>
        JsonDocument.Parse(value.ToJsonString()).RootElement.Clone();

    private static Task<JsonObject> ApplyAsync(string solutionPath, JsonObject parameters) =>
        new SolutionEditor().ApplyAsync(
            solutionPath,
            Parameters(parameters),
            CancellationToken.None);

    [Fact]
    public async Task CreatesRenamesAndMovesProjectsWithoutMovingFiles()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        var projectPath = Path.Combine(Path.GetDirectoryName(solutionPath)!, "App", "App.csproj");
        try
        {
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createSolutionFolder",
                ["name"] = "Apps",
            });

            var model = await OpenAsync(solutionPath);
            var apps = model.FindFolder("/Apps/");
            Assert.NotNull(apps);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "moveProjectToFolder",
                ["projectPath"] = "App/App.csproj",
                ["logicalPath"] = "Apps",
            });

            model = await OpenAsync(solutionPath);
            var app = model.FindProject("App/App.csproj");
            Assert.NotNull(app);
            Assert.Equal("/Apps/", app.Parent?.Path);
            Assert.True(File.Exists(projectPath), "moving between solution folders must not touch disk");

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "renameSolutionFolder",
                ["logicalPath"] = "src",
                ["name"] = "Source",
            });

            model = await OpenAsync(solutionPath);
            Assert.Null(model.FindFolder("/src/"));
            var renamed = model.FindFolder("/Source/");
            Assert.True(
                renamed is not null,
                string.Join(", ", model.SolutionFolders.Select(folder => folder.Path)));
            Assert.Equal(
                2,
                model.SolutionProjects.Count(project => project.Parent == renamed));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task AddsAndRemovesSolutionItems()
    {
        var solutionPath = CopyFixture("BasicSolution.slnx");
        try
        {
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createSolutionFolder",
                ["name"] = "Docs",
            });
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "addSolutionItem",
                ["logicalPath"] = "Docs",
                ["itemPath"] = "README.md",
            });

            var model = await OpenAsync(solutionPath);
            var docs = model.FindFolder("/Docs/")!;
            Assert.True(
                (docs.Files ?? []).Contains("README.md"),
                string.Join(", ", docs.Files ?? []));

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "removeSolutionItem",
                ["logicalPath"] = "Docs",
                ["itemPath"] = "README.md",
            });
            model = await OpenAsync(solutionPath);
            Assert.DoesNotContain("README.md", model.FindFolder("/Docs/")!.Files ?? []);
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task DeletingANonEmptyFolderRequiresConfirmation()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var error = await Assert.ThrowsAsync<RpcException>(() =>
                ApplyAsync(solutionPath, new JsonObject
                {
                    ["operation"] = "deleteSolutionFolder",
                    ["logicalPath"] = "src",
                }));
            Assert.Equal(ErrorCodes.OperationRejected, error.Code);
            Assert.NotNull((await OpenAsync(solutionPath)).FindFolder("/src/"));

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "deleteSolutionFolder",
                ["logicalPath"] = "src",
                ["force"] = true,
            });
            var model = await OpenAsync(solutionPath);
            Assert.Null(model.FindFolder("/src/"));
            Assert.DoesNotContain(
                model.SolutionProjects,
                project => project.FilePath.StartsWith("App", StringComparison.Ordinal));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task RejectsUnsupportedOperationsAndDuplicateFolders()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var duplicate = await Assert.ThrowsAsync<RpcException>(() =>
                ApplyAsync(solutionPath, new JsonObject
                {
                    ["operation"] = "createSolutionFolder",
                    ["name"] = "src",
                }));
            Assert.Contains("already exists", duplicate.Message, StringComparison.OrdinalIgnoreCase);

            var unsupported = await Assert.ThrowsAsync<RpcException>(() =>
                ApplyAsync(solutionPath, new JsonObject
                {
                    ["operation"] = "runArbitraryCommand",
                }));
            Assert.Contains("not supported", unsupported.Message, StringComparison.OrdinalIgnoreCase);
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }
    [Fact]
    public async Task AddsAndRemovesProjectsWithoutDeletingFiles()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            var extraDirectory = Path.Combine(directory, "Extra");
            Directory.CreateDirectory(extraDirectory);
            var extraProject = Path.Combine(extraDirectory, "Extra.csproj");
            await File.WriteAllTextAsync(
                extraProject,
                """
                <Project Sdk="Microsoft.NET.Sdk">
                  <PropertyGroup>
                    <TargetFramework>net10.0</TargetFramework>
                  </PropertyGroup>
                </Project>
                """);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "addProject",
                ["projectPath"] = extraProject,
            });
            var model = await OpenAsync(solutionPath);
            Assert.NotNull(model.FindProject("Extra/Extra.csproj"));

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "removeProject",
                ["projectPath"] = "Extra/Extra.csproj",
            });
            model = await OpenAsync(solutionPath);
            Assert.Null(model.FindProject("Extra/Extra.csproj"));
            Assert.True(File.Exists(extraProject), "removing from the solution keeps files on disk");
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task RenamesProjectAndUpdatesProjectReferences()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "renameProject",
                ["projectPath"] = "Lib/Lib.csproj",
                ["name"] = "Core",
            });

            var model = await OpenAsync(solutionPath);
            Assert.Null(model.FindProject("Lib/Lib.csproj"));
            Assert.NotNull(model.FindProject("Lib/Core.csproj"));

            var appProject = Path.Combine(Path.GetDirectoryName(solutionPath)!, "App", "App.csproj");
            var contents = await File.ReadAllTextAsync(appProject);
            Assert.Contains("../Lib/Core.csproj", contents);
            Assert.DoesNotContain("../Lib/Lib.csproj", contents);
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task CreatesProjectFromATemplate()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createProject",
                ["template"] = "classlib",
                ["name"] = "Generated",
                ["location"] = "Generated",
            });

            var model = await OpenAsync(solutionPath);
            Assert.NotNull(model.FindProject("Generated/Generated.csproj"));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }
    [Fact]
    public async Task RenameRollsBackWhenAReferenceCannotBeUpdated()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        var appProject = string.Empty;
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            appProject = Path.Combine(directory, "App", "App.csproj");
            File.SetAttributes(appProject, FileAttributes.ReadOnly);
            await Assert.ThrowsAnyAsync<Exception>(() =>
                ApplyAsync(solutionPath, new JsonObject
                {
                    ["operation"] = "renameProject",
                    ["projectPath"] = "Lib/Lib.csproj",
                    ["name"] = "Core",
                }));

            Assert.True(File.Exists(Path.Combine(directory, "Lib", "Lib.csproj")));
            Assert.False(File.Exists(Path.Combine(directory, "Lib", "Core.csproj")));
        }
        finally
        {
            if (appProject.Length > 0)
            {
                File.SetAttributes(appProject, FileAttributes.Normal);
            }
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }
    [Fact]
    public async Task CreatesRenamesTrashesAndRestoresFilesWithoutDuplicatingSdkGlobs()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            var appDirectory = Path.Combine(directory, "App");
            var appProject = Path.Combine(appDirectory, "App.csproj");
            var file = Path.Combine(appDirectory, "Generated.cs");
            var renamed = Path.Combine(appDirectory, "Renamed.cs");

            var created = await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createFile",
                ["path"] = file,
                ["isDirectory"] = false,
                ["projectPaths"] = new JsonArray(appProject),
            });
            Assert.True(File.Exists(file));
            Assert.DoesNotContain("Generated.cs", await File.ReadAllTextAsync(appProject));

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "rename",
                ["from"] = file,
                ["to"] = renamed,
                ["projectPaths"] = new JsonArray(appProject),
            });
            Assert.False(File.Exists(file));
            Assert.True(File.Exists(renamed));
            Assert.DoesNotContain("Renamed.cs", await File.ReadAllTextAsync(appProject));

            var deleted = await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "delete",
                ["path"] = renamed,
                ["projectPaths"] = new JsonArray(appProject),
            });
            Assert.False(File.Exists(renamed));
            var trash = deleted["details"]!["trashPath"]!.GetValue<string>();
            Assert.True(File.Exists(trash));

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "restoreFile",
                ["trashPath"] = trash,
                ["path"] = renamed,
                ["projectPaths"] = new JsonArray(appProject),
            });
            Assert.True(File.Exists(renamed));
            Assert.False(File.Exists(trash));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task AddsExplicitIncludeForNonSdkProjectsAndMovesFilesBetweenProjects()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            var legacyDirectory = Path.Combine(directory, "Legacy");
            Directory.CreateDirectory(legacyDirectory);
            var legacyProject = Path.Combine(legacyDirectory, "Legacy.csproj");
            await File.WriteAllTextAsync(
                legacyProject,
                """
                <Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
                  <ItemGroup>
                    <Compile Include="Existing.cs" />
                  </ItemGroup>
                </Project>
                """);
            var file = Path.Combine(legacyDirectory, "Added.cs");

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createFile",
                ["path"] = file,
                ["projectPaths"] = new JsonArray(legacyProject),
            });
            var contents = await File.ReadAllTextAsync(legacyProject);
            Assert.Contains("Added.cs", contents);

            var target = Path.Combine(directory, "App", "Moved.cs");
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "move",
                ["from"] = file,
                ["to"] = target,
                ["sourceProjectPath"] = legacyProject,
                ["targetProjectPath"] = Path.Combine(directory, "App", "App.csproj"),
                ["logicalPath"] = "Moved.cs",
            });
            Assert.False(File.Exists(file));
            Assert.True(File.Exists(target));
            Assert.DoesNotContain("Added.cs", await File.ReadAllTextAsync(legacyProject));
            Assert.DoesNotContain("Moved.cs", await File.ReadAllTextAsync(
                Path.Combine(directory, "App", "App.csproj")));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task RejectsCircularProjectReferences()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            var app = Path.Combine(directory, "App", "App.csproj");
            var lib = Path.Combine(directory, "Lib", "Lib.csproj");
            var error = await Assert.ThrowsAsync<RpcException>(() =>
                ApplyAsync(solutionPath, new JsonObject
                {
                    ["operation"] = "addProjectReference",
                    ["projectPath"] = lib,
                    ["targetPath"] = app,
                }));
            Assert.Contains("circular", error.Message, StringComparison.OrdinalIgnoreCase);
            Assert.DoesNotContain(
                "App.csproj",
                await File.ReadAllTextAsync(lib));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task AddsRemovesAndUpdatesPackages()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var lib = Path.Combine(Path.GetDirectoryName(solutionPath)!, "Lib", "Lib.csproj");
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "addPackage",
                ["projectPath"] = lib,
                ["package"] = "Serilog",
                ["version"] = "4.0.0",
            });
            Assert.Contains("Serilog", await File.ReadAllTextAsync(lib));
            Assert.Contains("4.0.0", await File.ReadAllTextAsync(lib));

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "addPackage",
                ["projectPath"] = lib,
                ["package"] = "Serilog",
                ["version"] = "4.1.0",
            });
            var contents = await File.ReadAllTextAsync(lib);
            Assert.Contains("4.1.0", contents);
            Assert.DoesNotContain("4.0.0", contents);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "removePackage",
                ["projectPath"] = lib,
                ["package"] = "Serilog",
            });
            Assert.DoesNotContain("Serilog", await File.ReadAllTextAsync(lib));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task CreatesRenamesAndDeletesConfigurationsAndPlatforms()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createConfiguration",
                ["name"] = "Staging",
                ["copyFrom"] = "Debug",
            });
            var model = await OpenAsync(solutionPath);
            Assert.Contains("Staging", model.BuildTypes);
            Assert.Contains(
                model.SolutionProjects,
                project => project.GetProjectConfiguration("Staging", "Any CPU").BuildType == "Debug");

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "renameConfiguration",
                ["from"] = "Staging",
                ["name"] = "Stage2",
            });
            model = await OpenAsync(solutionPath);
            Assert.DoesNotContain("Staging", model.BuildTypes);
            Assert.Contains("Stage2", model.BuildTypes);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "deleteConfiguration",
                ["name"] = "Stage2",
            });
            Assert.DoesNotContain("Stage2", (await OpenAsync(solutionPath)).BuildTypes);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createPlatform",
                ["name"] = "ARM64",
                ["copyFrom"] = "Any CPU",
            });
            model = await OpenAsync(solutionPath);
            Assert.Contains("ARM64", model.Platforms);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "deletePlatform",
                ["name"] = "ARM64",
            });
            Assert.DoesNotContain("ARM64", (await OpenAsync(solutionPath)).Platforms);
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }
    [Fact]
    public async Task EndToEndFixtureMutationsKeepDiskAndSolutionConsistent()
    {
        var solutionPath = CopyFixture("BasicSolution.slnx");
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            var appProject = Path.Combine(directory, "App", "App.csproj");
            var libProject = Path.Combine(directory, "Lib", "Lib.csproj");
            var multiProject = Path.Combine(directory, "Multi", "Multi.csproj");

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createSolutionFolder",
                ["name"] = "Apps",
            });
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "moveProjectToFolder",
                ["projectPath"] = "App/App.csproj",
                ["logicalPath"] = "Apps",
            });

            var file = Path.Combine(directory, "App", "Acceptance.cs");
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createFile",
                ["path"] = file,
                ["projectPaths"] = new JsonArray(appProject),
            });
            var renamed = Path.Combine(directory, "App", "AcceptanceRenamed.cs");
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "rename",
                ["from"] = file,
                ["to"] = renamed,
                ["projectPaths"] = new JsonArray(appProject),
            });
            var deleted = await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "delete",
                ["path"] = renamed,
                ["projectPaths"] = new JsonArray(appProject),
            });
            Assert.True(File.Exists(deleted["details"]!["trashPath"]!.GetValue<string>()));

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "addProjectReference",
                ["projectPath"] = libProject,
                ["targetPath"] = multiProject,
            });
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "removeProjectReference",
                ["projectPath"] = libProject,
                ["targetPath"] = multiProject,
            });

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "addPackage",
                ["projectPath"] = libProject,
                ["package"] = "Acceptance.Package",
                ["version"] = "1.2.3",
            });
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "removePackage",
                ["projectPath"] = libProject,
                ["package"] = "Acceptance.Package",
            });

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "createConfiguration",
                ["name"] = "Acceptance",
                ["copyFrom"] = "Debug",
            });
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "deleteConfiguration",
                ["name"] = "Acceptance",
            });

            var model = await OpenAsync(solutionPath);
            Assert.Equal("/Apps/", model.FindProject("App/App.csproj")!.Parent!.Path);
            Assert.True(File.Exists(appProject));
            Assert.False(File.Exists(renamed));
            Assert.DoesNotContain("Acceptance.Package", await File.ReadAllTextAsync(libProject));
            Assert.DoesNotContain("Acceptance", model.BuildTypes);
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }
    [Fact]
    public async Task IncludeOnlyOperationsMatchTheWorktreeFileLifecycle()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            var legacyDirectory = Path.Combine(directory, "Legacy");
            Directory.CreateDirectory(legacyDirectory);
            var legacyProject = Path.Combine(legacyDirectory, "Legacy.csproj");
            await File.WriteAllTextAsync(
                legacyProject,
                """
                <Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
                  <ItemGroup />
                </Project>
                """);
            var file = Path.Combine(legacyDirectory, "Added.cs");
            await File.WriteAllTextAsync(file, string.Empty);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "addInclude",
                ["projectPath"] = legacyProject,
                ["path"] = file,
            });
            var contents = await File.ReadAllTextAsync(legacyProject);
            Assert.Contains("Added.cs", contents);

            var renamed = Path.Combine(legacyDirectory, "Renamed.cs");
            File.Move(file, renamed);
            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "renameInclude",
                ["projectPath"] = legacyProject,
                ["from"] = file,
                ["to"] = renamed,
            });
            contents = await File.ReadAllTextAsync(legacyProject);
            Assert.Contains("Renamed.cs", contents);
            Assert.DoesNotContain("Added.cs", contents);

            await ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "removeInclude",
                ["projectPath"] = legacyProject,
                ["path"] = renamed,
            });
            Assert.DoesNotContain("Renamed.cs", await File.ReadAllTextAsync(legacyProject));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }

    [Fact]
    public async Task MoveIncludeRestoresBothProjectsWhenTheTargetEditFails()
    {
        var solutionPath = CopyFixture("BasicSolution.sln");
        try
        {
            var directory = Path.GetDirectoryName(solutionPath)!;
            var source = Path.Combine(directory, "App", "App.csproj");
            var target = Path.Combine(directory, "Lib", "Lib.csproj");
            var sourceContents = """
                <Project>
                  <ItemGroup><Compile Include="Move.cs" /></ItemGroup>
                </Project>
                """;
            var targetContents = "<Project";
            await File.WriteAllTextAsync(source, sourceContents);
            await File.WriteAllTextAsync(target, targetContents);

            await Assert.ThrowsAsync<System.Xml.XmlException>(() => ApplyAsync(solutionPath, new JsonObject
            {
                ["operation"] = "moveInclude",
                ["sourceProjectPath"] = source,
                ["targetProjectPath"] = target,
                ["from"] = Path.Combine(directory, "App", "Move.cs"),
                ["to"] = Path.Combine(directory, "Lib", "Move.cs"),
            }));

            Assert.Equal(sourceContents, await File.ReadAllTextAsync(source));
            Assert.Equal(targetContents, await File.ReadAllTextAsync(target));
        }
        finally
        {
            Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(solutionPath))!, recursive: true);
        }
    }
}
