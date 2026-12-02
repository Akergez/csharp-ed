using System.IO.Compression;
using System.Text;

using Zed.SolutionService.Operations;
using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Tests;

public sealed class NuGetServiceTests
{
    private static string CreateLocalFeed()
    {
        var directory = Path.Combine(
            Path.GetTempPath(),
            "zed-solution-nuget-tests",
            Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        var packagePath = Path.Combine(directory, "test.package.1.0.0.nupkg");
        using var archive = ZipFile.Open(packagePath, ZipArchiveMode.Create);
        var nuspec = archive.CreateEntry("Test.Package.nuspec");
        using (var writer = new StreamWriter(nuspec.Open(), Encoding.UTF8))
        {
            writer.Write(
                """
                <?xml version="1.0" encoding="utf-8"?>
                <package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd">
                  <metadata>
                    <id>Test.Package</id>
                    <version>1.0.0</version>
                    <authors>Tests</authors>
                    <description>A local test package.</description>
                  </metadata>
                </package>
                """);
        }
        var placeholder = archive.CreateEntry("lib/netstandard2.0/_._");
        placeholder.Open().Dispose();
        return directory;
    }

    [Fact]
    public async Task SearchesAndListsVersionsFromALocalFeed()
    {
        var feed = CreateLocalFeed();
        try
        {
            var service = new NuGetService([feed]);
            var results = await service.SearchAsync(
                "Test.Package",
                includePrerelease: false,
                skip: 0,
                take: 10,
                CancellationToken.None);
            Assert.Contains(results, result => result.Id == "Test.Package");

            var versions = await service.GetVersionsAsync(
                "Test.Package",
                includePrerelease: false,
                CancellationToken.None);
            Assert.Equal("Test.Package", versions.Id);
            Assert.Contains("1.0.0", versions.Versions);
        }
        finally
        {
            Directory.Delete(feed, recursive: true);
        }
    }

    [Fact]
    public async Task UnavailableSourcesFailWithoutLeakingCredentials()
    {
        var service = new NuGetService(["https://user:secret@127.0.0.1:1/v3/index.json"]);
        var error = await Assert.ThrowsAsync<RpcException>(() =>
            service.GetVersionsAsync("Test.Package", includePrerelease: false, CancellationToken.None));
        Assert.Equal(ErrorCodes.OperationRejected, error.Code);
        Assert.DoesNotContain("secret", error.Message, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("user", error.Message, StringComparison.OrdinalIgnoreCase);
    }
}
