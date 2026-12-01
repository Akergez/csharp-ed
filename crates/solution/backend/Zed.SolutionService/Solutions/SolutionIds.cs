using System.Security.Cryptography;
using System.Text;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Stable identifiers and path normalization shared by the snapshot builder and
/// the Rust side. Ids are derived from node kind plus a stable key (project id or
/// canonical physical path) and the full logical path, never from list indices.
/// </summary>
public static class SolutionIds
{
    public static string Solution(string solutionPath) =>
        "sln:" + NormalizePath(solutionPath);

    public static string SolutionFolder(string logicalPath) =>
        "sfl:" + NormalizeLogicalPath(logicalPath);

    public static string Project(string key) =>
        "proj:" + NormalizeKey(key);

    public static string ProjectFromPath(string projectPath) =>
        Project(NormalizePath(projectPath));

    public static string Folder(string projectId, string logicalPath) =>
        "fld:" + projectId + ":" + NormalizeLogicalPath(logicalPath);

    public static string Document(string projectId, string logicalPath) =>
        "doc:" + projectId + ":" + NormalizeLogicalPath(logicalPath);

    public static string ProjectReference(string projectId, string targetKey) =>
        "pref:" + projectId + ":" + NormalizeKey(targetKey);

    public static string PackageReference(string projectId, string packageName) =>
        "pkg:" + projectId + ":" + packageName.ToLowerInvariant();

    public static string NormalizePath(string path)
    {
        var fullPath = Path.GetFullPath(path);
        if (Path.DirectorySeparatorChar != '/')
        {
            fullPath = fullPath.Replace(Path.DirectorySeparatorChar, '/');
        }

        return OperatingSystem.IsWindows() ? fullPath.ToLowerInvariant() : fullPath;
    }

    public static string NormalizeLogicalPath(string path)
    {
        var normalized = path.Replace('\\', '/');
        while (normalized.Contains("//", StringComparison.Ordinal))
        {
            normalized = normalized.Replace("//", "/", StringComparison.Ordinal);
        }

        return normalized.Trim('/');
    }

    private static string NormalizeKey(string key)
    {
        var normalized = NormalizeLogicalPath(key);
        return OperatingSystem.IsWindows() ? normalized.ToLowerInvariant() : normalized;
    }

    public static string Fingerprint(IEnumerable<string> filePaths)
    {
        using var hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        foreach (var path in filePaths
                     .Select(NormalizePath)
                     .OrderBy(path => path, StringComparer.Ordinal))
        {
            hash.AppendData(Encoding.UTF8.GetBytes(path));
            hash.AppendData([0]);
            if (File.Exists(path))
            {
                using var stream = File.OpenRead(path);
                var buffer = new byte[64 * 1024];
                int read;
                while ((read = stream.Read(buffer, 0, buffer.Length)) > 0)
                {
                    hash.AppendData(buffer, 0, read);
                }
            }
            else
            {
                hash.AppendData("<missing>"u8);
            }

            hash.AppendData([0]);
        }

        return Convert.ToHexString(hash.GetHashAndReset()).ToLowerInvariant();
    }
}
