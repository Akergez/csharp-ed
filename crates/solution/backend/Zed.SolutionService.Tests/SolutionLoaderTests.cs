using System.Runtime.CompilerServices;
using Microsoft.VisualStudio.SolutionPersistence.Serializer;
using Zed.SolutionService.Solutions;

namespace Zed.SolutionService.Tests;

public sealed class SolutionLoaderTests
{
    private static string FixturesDirectory([CallerFilePath] string sourceFile = "") =>
        Path.GetFullPath(Path.Combine(Path.GetDirectoryName(sourceFile)!, "..", "fixtures"));

    private static Task<SolutionSnapshot> LoadAsync(string relativePath) =>
        LoadAsync(relativePath, configuration: null, platform: null);

    private static async Task<SolutionSnapshot> LoadAsync(
        string relativePath,
        string? configuration,
        string? platform,
        Action<string>? customizeSolution = null)
    {
        var sourcePath = Path.Combine(FixturesDirectory(), relativePath);
        var sourceDirectory = Path.GetDirectoryName(sourcePath)!;
        var solutionFile = Path.GetFileName(sourcePath);

        // MSBuildWorkspace writes obj/bin while loading. Copy the fixture so the
        // checked-in tree stays untouched and tests cannot race each other.
        var temporaryRoot = Path.Combine(
            Path.GetTempPath(),
            "zed-solution-tests",
            Guid.NewGuid().ToString("N"));
        var temporaryDirectory = Path.Combine(temporaryRoot, Path.GetFileName(sourceDirectory));
        try
        {
            CopyFixtureDirectory(sourceDirectory, temporaryDirectory);
            WriteAssetsFixture(temporaryDirectory);

            var copiedSolution = Path.Combine(temporaryDirectory, solutionFile);
            customizeSolution?.Invoke(copiedSolution);
            var loader = new SolutionLoader();
            return await loader.LoadAsync(
                copiedSolution,
                generation: 1,
                configuration,
                platform,
                CancellationToken.None);
        }
        finally
        {
            if (Directory.Exists(temporaryRoot))
            {
                Directory.Delete(temporaryRoot, recursive: true);
            }
        }
    }

    private const string NewtonsoftAssetsFixture = """
        {
          "version": 3,
          "targets": { "net10.0": { "Newtonsoft.Json/13.0.3": { "type": "package" } } },
          "libraries": { "Newtonsoft.Json/13.0.3": { "sha512": "fixture", "type": "package", "path": "newtonsoft.json/13.0.3" } },
          "projectFileDependencyGroups": { "net10.0": ["Newtonsoft.Json >= 13.0.3"] },
          "packageFolders": {},
          "project": { "version": "1.0.0" }
        }
        """;

    private static void WriteAssetsFixture(string solutionsDirectory)
    {
        // The build artifacts directory is ignored, so tests synthesize the
        // restore output their fixture expects instead of checking it in.
        var appDirectory = Path.Combine(solutionsDirectory, "App");
        if (!Directory.Exists(appDirectory))
        {
            return;
        }

        var objDirectory = Path.Combine(appDirectory, "obj");
        Directory.CreateDirectory(objDirectory);
        File.WriteAllText(
            Path.Combine(objDirectory, "project.assets.json"),
            NewtonsoftAssetsFixture);
    }

    private static void CopyFixtureDirectory(string source, string destination)
    {
        Directory.CreateDirectory(destination);
        foreach (var file in Directory.EnumerateFiles(source))
        {
            File.Copy(file, Path.Combine(destination, Path.GetFileName(file)));
        }

        foreach (var directory in Directory.EnumerateDirectories(source))
        {
            var name = Path.GetFileName(directory);
            if (name is "bin" or "obj")
            {
                continue;
            }

            CopyFixtureDirectory(directory, Path.Combine(destination, name));
        }
    }

    private static IEnumerable<SolutionNode> Flatten(SolutionSnapshot snapshot)
    {
        var stack = new Stack<SolutionNode>(snapshot.Projects.Concat(snapshot.SolutionFolders));
        while (stack.Count > 0)
        {
            var node = stack.Pop();
            yield return node;
            foreach (var child in node.Children)
            {
                stack.Push(child);
            }
        }
    }

    private static SolutionNode FindProject(SolutionSnapshot snapshot, string name) =>
        Flatten(snapshot).First(node =>
            node.Kind == SolutionNodeKind.Project && node.Name == name);

    [Fact]
    public async Task LoadsSlnWithFoldersProjectsDocumentsAndReferences()
    {
        var snapshot = await LoadAsync("BasicSolution/BasicSolution.sln");

        Assert.Equal("sln", snapshot.Format);
        Assert.Contains("Debug", snapshot.Configurations);
        Assert.Contains("Release", snapshot.Configurations);
        Assert.Contains("Any CPU", snapshot.Platforms);

        var sourceFolder = Assert.Single(snapshot.SolutionFolders);
        Assert.Equal("src", sourceFolder.Name);
        Assert.Equal(3, sourceFolder.Children.Count(child => child.Kind == SolutionNodeKind.Project));

        var app = FindProject(snapshot, "App");
        var lib = FindProject(snapshot, "Lib");

        Assert.Equal("net10.0", app.TargetFramework);
        Assert.EndsWith("App/App.csproj", app.PhysicalPath, StringComparison.Ordinal);

        var documents = Flatten(snapshot)
            .Where(node => node.Kind == SolutionNodeKind.Document && node.ProjectId == app.Id)
            .ToList();
        Assert.Contains(documents, document => document.LogicalPath == "Program.cs" && !document.IsLinked);
        Assert.Contains(documents, document => document.LogicalPath == "Virtual/Linked.cs" && document.IsLinked);

        var reference = Assert.Single(
            app.Children,
            node => node.Kind == SolutionNodeKind.ProjectReference);
        Assert.Equal(lib.Id, reference.TargetId);

        var package = Assert.Single(
            app.Children,
            node => node.Kind == SolutionNodeKind.PackageReference);
        Assert.Equal("Newtonsoft.Json", package.Name);
        Assert.Equal("13.0.3", package.DeclaredVersion);
        Assert.Equal("13.0.3", package.ResolvedVersion);

        Assert.DoesNotContain(snapshot.Diagnostics, diagnostic => diagnostic.Severity == "error");

        var appLaunchTarget = Assert.Single(
            snapshot.LaunchTargets,
            target => target.ProjectId == app.Id);
        Assert.True(appLaunchTarget.IsRunnable);
        Assert.False(snapshot.LaunchTargets.First(target => target.ProjectId == lib.Id).IsRunnable);
    }

    [Fact]
    public async Task LoadsSlnxWithTheSameHierarchy()
    {
        var snapshot = await LoadAsync("BasicSolution/BasicSolution.slnx");

        Assert.Equal("slnx", snapshot.Format);
        var sourceFolder = Assert.Single(snapshot.SolutionFolders);
        Assert.Equal("src", sourceFolder.Name);

        var app = FindProject(snapshot, "App");
        Assert.Equal("net10.0", app.TargetFramework);
        Assert.Contains(
            Flatten(snapshot),
            node => node.Kind == SolutionNodeKind.Document && node.LogicalPath == "Virtual/Linked.cs" && node.IsLinked);
    }

    [Fact]
    public async Task SnapshotIdsAreStableAcrossLoads()
    {
        var first = await LoadAsync("BasicSolution/BasicSolution.sln");
        var second = await LoadAsync("BasicSolution/BasicSolution.sln");

        var firstIds = Flatten(first).Select(node => node.Id).OrderBy(id => id, StringComparer.Ordinal);
        var secondIds = Flatten(second).Select(node => node.Id).OrderBy(id => id, StringComparer.Ordinal);
        Assert.Equal(firstIds, secondIds);

        var ids = Flatten(first).Select(node => node.Id).ToList();
        Assert.Equal(ids.Count, ids.Distinct().Count());
    }

    [Fact]
    public async Task LaunchTargetsFollowTheRequestedConfiguration()
    {
        var debug = await LoadAsync("BasicSolution/BasicSolution.sln", "Debug", "Any CPU");
        var release = await LoadAsync("BasicSolution/BasicSolution.sln", "Release", "Any CPU");

        var debugApp = debug.LaunchTargets.First(target => target.ProjectId == FindProject(debug, "App").Id);
        var releaseApp = release.LaunchTargets.First(target => target.ProjectId == FindProject(release, "App").Id);

        Assert.Contains($"{Path.DirectorySeparatorChar}Debug{Path.DirectorySeparatorChar}", debugApp.OutputPath);
        Assert.Contains($"{Path.DirectorySeparatorChar}Release{Path.DirectorySeparatorChar}", releaseApp.OutputPath);
        Assert.NotEqual(debugApp.OutputPath, releaseApp.OutputPath);
    }

    [Fact]
    public async Task LaunchTargetsUseSolutionToProjectConfigurationMappings()
    {
        var snapshot = await LoadAsync(
            "BasicSolution/BasicSolution.sln",
            "Release",
            "Any CPU",
            solutionPath =>
            {
                var serializer = SolutionSerializers.GetSerializerByMoniker(solutionPath)!;
                var model = serializer.OpenAsync(solutionPath, CancellationToken.None)
                    .GetAwaiter().GetResult();
                var app = model.SolutionProjects.Single(project =>
                    project.FilePath.EndsWith("App.csproj", StringComparison.OrdinalIgnoreCase));
                var contents = File.ReadAllText(solutionPath);
                var projectGuid = $"{{{app.Id.ToString("D").ToUpperInvariant()}}}";
                var prefix = $"{projectGuid}.Release|Any CPU";
                var remapped = contents.Replace(
                    $"{prefix}.ActiveCfg = Release|Any CPU",
                    $"{prefix}.ActiveCfg = Debug|Any CPU",
                    StringComparison.Ordinal);
                remapped = remapped.Replace(
                    $"{prefix}.Build.0 = Release|Any CPU",
                    $"{prefix}.Build.0 = Debug|Any CPU",
                    StringComparison.Ordinal);
                Assert.NotEqual(contents, remapped);
                File.WriteAllText(solutionPath, remapped);
            });

        var app = snapshot.LaunchTargets.First(target =>
            target.ProjectId == FindProject(snapshot, "App").Id);
        var library = snapshot.LaunchTargets.First(target =>
            target.ProjectId == FindProject(snapshot, "Lib").Id);
        Assert.Equal("Debug", app.Configuration);
        Assert.Equal("Any CPU", app.Platform);
        Assert.Contains($"{Path.DirectorySeparatorChar}Debug{Path.DirectorySeparatorChar}", app.OutputPath);
        Assert.DoesNotContain($"{Path.DirectorySeparatorChar}Release{Path.DirectorySeparatorChar}", app.OutputPath);
        Assert.Equal("Release", library.Configuration);
        Assert.Equal("Any CPU", library.Platform);
        Assert.False(library.IsRunnable);
    }

    [Fact]
    public async Task BuildOutputsInsideBinAndObjAreNotShownAsDocuments()
    {
        var snapshot = await LoadAsync(
            "BasicSolution/BasicSolution.sln",
            null,
            null,
            solutionPath =>
            {
                var directory = Path.GetDirectoryName(solutionPath)!;
                var appDirectory = Path.Combine(directory, "App");
                File.WriteAllText(Path.Combine(appDirectory, "App.csproj"), """
                    <Project Sdk="Microsoft.NET.Sdk">
                      <PropertyGroup>
                        <OutputType>Exe</OutputType>
                        <TargetFramework>net10.0</TargetFramework>
                        <AssemblyName>App</AssemblyName>
                      </PropertyGroup>
                      <ItemGroup>
                        <ProjectReference Include="../Lib/Lib.csproj" />
                      </ItemGroup>
                      <ItemGroup>
                        <Compile Include="obj/Debug/net10.0/App.GlobalUsings.g.cs" />
                        <None Include="bin/Debug/net10.0/App.dll" />
                        <None Include="bin/Debug/net10.0/App.pdb" />
                        <None Include="lib/native.dll" />
                        <None Include="lib/readme.txt" />
                        <None Include="docs/readme.md" />
                        <Content Include="appsettings.json" />
                      </ItemGroup>
                    </Project>
                    """);
                var outputDirectory = Path.Combine(appDirectory, "bin", "Debug", "net10.0");
                Directory.CreateDirectory(outputDirectory);
                File.WriteAllText(Path.Combine(outputDirectory, "App.dll"), "");
                File.WriteAllText(Path.Combine(outputDirectory, "App.pdb"), "");
                var intermediateDirectory = Path.Combine(appDirectory, "obj", "Debug", "net10.0");
                Directory.CreateDirectory(intermediateDirectory);
                File.WriteAllText(
                    Path.Combine(intermediateDirectory, "App.GlobalUsings.g.cs"),
                    "global using global::System;");
                Directory.CreateDirectory(Path.Combine(appDirectory, "docs"));
                File.WriteAllText(Path.Combine(appDirectory, "docs", "readme.md"), "# App");
                Directory.CreateDirectory(Path.Combine(appDirectory, "lib"));
                File.WriteAllText(Path.Combine(appDirectory, "lib", "native.dll"), "");
                File.WriteAllText(Path.Combine(appDirectory, "lib", "readme.txt"), "lib");
                File.WriteAllText(Path.Combine(appDirectory, "appsettings.json"), "{}");
            });

        var app = FindProject(snapshot, "App");
        var names = Flatten(snapshot)
            .Where(node => node.ProjectId == app.Id)
            .Select(node => node.Name)
            .ToList();
        Assert.Contains("Program.cs", names);
        Assert.Contains("readme.md", names);
        Assert.Contains("readme.txt", names);
        Assert.Contains("appsettings.json", names);
        Assert.DoesNotContain("App.dll", names);
        Assert.DoesNotContain("native.dll", names);
        Assert.DoesNotContain("App.pdb", names);
        Assert.DoesNotContain("App.GlobalUsings.g.cs", names);
    }

    [Fact]
    public async Task EvaluationFailuresReportTheUnderlyingMSBuildError()
    {
        var snapshot = await LoadAsync(
            "BasicSolution/BasicSolution.sln",
            null,
            null,
            solutionPath =>
            {
                var directory = Path.GetDirectoryName(solutionPath)!;
                var projectPath = Path.Combine(directory, "App", "App.csproj");
                var contents = File.ReadAllText(projectPath);
                contents = contents.Replace(
                    "</Project>",
                    "  83.220.169.155\n</Project>",
                    StringComparison.Ordinal);
                File.WriteAllText(projectPath, contents);
            });

        var app = FindProject(snapshot, "App");
        var diagnostic = Assert.Single(app.Diagnostics);
        Assert.Contains("MSBuild", diagnostic.Message, StringComparison.Ordinal);
        Assert.Contains("unrecognized", diagnostic.Message, StringComparison.Ordinal);
    }

    [Fact]
    public async Task SameFileNameInDifferentFoldersGetsDifferentIds()
    {
        var snapshot = await LoadAsync("BasicSolution/BasicSolution.sln");
        var documents = Flatten(snapshot)
            .Where(node =>
                node.Kind == SolutionNodeKind.Document
                && node.Name == "Shared.cs"
                && node.LogicalPath is "One/Shared.cs" or "Two/Shared.cs")
            .ToList();

        Assert.Equal(2, documents.Count);
        Assert.NotEqual(documents[0].Id, documents[1].Id);
    }

    [Fact]
    public async Task MultiTargetedProjectsExposeEveryFrameworkAndVirtualFolders()
    {
        var snapshot = await LoadAsync("BasicSolution/BasicSolution.slnx");
        var multi = FindProject(snapshot, "Multi");

        Assert.Null(multi.TargetFramework);

        var targets = snapshot.LaunchTargets
            .Where(target => target.ProjectId == multi.Id)
            .Select(target => target.TargetFramework)
            .OrderBy(framework => framework, StringComparer.Ordinal)
            .ToList();
        Assert.Equal(["net10.0", "net8.0"], targets);

        var thing = Flatten(snapshot).Single(node =>
            node.Kind == SolutionNodeKind.Document
            && node.LogicalPath == "Thing.cs"
            && node.ProjectId == multi.Id);
        Assert.False(thing.IsLinked);

        var virtualFolder = Flatten(snapshot).Single(node =>
            node.Kind == SolutionNodeKind.Folder
            && node.LogicalPath == "VirtualOnly"
            && node.ProjectId == multi.Id);
        Assert.True(virtualFolder.IsVirtual);
        Assert.Empty(virtualFolder.Children);
    }

    [Fact]
    public async Task BrokenAndUnsupportedProjectsDoNotHideOtherProjects()
    {
        var snapshot = await LoadAsync("BrokenSolution/BrokenSolution.sln");

        var good = FindProject(snapshot, "Good");
        Assert.DoesNotContain(good.Diagnostics, diagnostic => diagnostic.Severity == "error");

        var broken = FindProject(snapshot, "Broken");
        Assert.Contains(broken.Diagnostics, diagnostic => diagnostic.Severity == "error");

        var unsupported = FindProject(snapshot, "Unsupported");
        Assert.Contains(
            unsupported.Diagnostics,
            diagnostic => diagnostic.Severity == "warning" && diagnostic.Message.Contains("not supported"));
    }
    [Fact]
    public async Task ProjectFingerprintsTrackOnlyChangedProjectFiles()
    {
        var sourceDirectory = Path.Combine(FixturesDirectory(), "BasicSolution");
        var temporaryRoot = Path.Combine(
            Path.GetTempPath(),
            "zed-solution-tests",
            Guid.NewGuid().ToString("N"));
        var temporaryDirectory = Path.Combine(temporaryRoot, "BasicSolution");
        try
        {
            CopyFixtureDirectory(sourceDirectory, temporaryDirectory);
            WriteAssetsFixture(temporaryDirectory);
            var solutionPath = Path.Combine(temporaryDirectory, "BasicSolution.sln");
            var loader = new SolutionLoader();

            var first = await loader.LoadAsync(solutionPath, generation: 1, CancellationToken.None);
            var second = await loader.LoadAsync(solutionPath, generation: 2, CancellationToken.None);

            var firstApp = FindProject(first, "App").Fingerprint;
            Assert.NotNull(firstApp);
            Assert.Equal(firstApp, FindProject(second, "App").Fingerprint);
            Assert.Equal(FindProject(first, "Lib").Fingerprint, FindProject(second, "Lib").Fingerprint);

            var appProjectPath = Path.Combine(temporaryDirectory, "App", "App.csproj");
            var appProject = await File.ReadAllTextAsync(appProjectPath);
            appProject = appProject.Replace(
                "</Project>",
                """
                  <PropertyGroup>
                    <DefineConstants>$(DefineConstants);EXTRA</DefineConstants>
                  </PropertyGroup>
                </Project>
                """,
                StringComparison.Ordinal);
            await File.WriteAllTextAsync(appProjectPath, appProject);

            var third = await loader.LoadAsync(solutionPath, generation: 3, CancellationToken.None);
            Assert.NotEqual(firstApp, FindProject(third, "App").Fingerprint);
            Assert.Equal(
                FindProject(second, "Lib").Fingerprint,
                FindProject(third, "Lib").Fingerprint);
        }
        finally
        {
            if (Directory.Exists(temporaryRoot))
            {
                Directory.Delete(temporaryRoot, recursive: true);
            }
        }
    }
    [Fact]
    public async Task ExternallyAddedProjectIsVisibleAfterReload()
    {
        var sourceDirectory = Path.Combine(FixturesDirectory(), "BasicSolution");
        var temporaryRoot = Path.Combine(
            Path.GetTempPath(),
            "zed-solution-tests",
            Guid.NewGuid().ToString("N"));
        var temporaryDirectory = Path.Combine(temporaryRoot, "BasicSolution");
        try
        {
            CopyFixtureDirectory(sourceDirectory, temporaryDirectory);
            WriteAssetsFixture(temporaryDirectory);
            var solutionPath = Path.Combine(temporaryDirectory, "BasicSolution.sln");
            var loader = new SolutionLoader();
            var before = await loader.LoadAsync(solutionPath, generation: 1, CancellationToken.None);
            Assert.DoesNotContain(Flatten(before), node => node.Name == "Added");

            var addedDirectory = Path.Combine(temporaryDirectory, "Added");
            Directory.CreateDirectory(addedDirectory);
            await File.WriteAllTextAsync(
                Path.Combine(addedDirectory, "Added.csproj"),
                """
                <Project Sdk="Microsoft.NET.Sdk">
                  <PropertyGroup>
                    <TargetFramework>net10.0</TargetFramework>
                  </PropertyGroup>
                </Project>
                """);
            await File.WriteAllTextAsync(
                Path.Combine(addedDirectory, "Class1.cs"),
                "public class Class1 { }");

            using var process = System.Diagnostics.Process.Start(
                new System.Diagnostics.ProcessStartInfo
                {
                    FileName = "dotnet",
                    ArgumentList = { "sln", solutionPath, "add", Path.Combine(addedDirectory, "Added.csproj") },
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                })!;
            await process.WaitForExitAsync();
            Assert.True(process.ExitCode == 0, await process.StandardError.ReadToEndAsync());

            var after = await loader.LoadAsync(solutionPath, generation: 2, CancellationToken.None);
            var added = FindProject(after, "Added");
            Assert.NotNull(added.Fingerprint);
        }
        finally
        {
            if (Directory.Exists(temporaryRoot))
            {
                Directory.Delete(temporaryRoot, recursive: true);
            }
        }
    }
}
