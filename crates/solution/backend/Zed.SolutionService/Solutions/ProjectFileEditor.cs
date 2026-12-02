using System.Xml.Linq;

namespace Zed.SolutionService.Solutions;

/// <summary>
/// Edits the explicit item list of a project file while respecting SDK default
/// globs. A file that the SDK already includes must not get a second, explicit
/// entry; for non-SDK projects and disabled default items an explicit entry is
/// required instead.
/// </summary>
public static class ProjectFileEditor
{
    private static readonly string[] ItemKinds = ["Compile", "EmbeddedResource", "Content", "None"];

    public static void EnsureIncluded(string projectPath, string filePath, string? logicalPath = null)
    {
        var document = Load(projectPath);
        var projectDirectory = Path.GetDirectoryName(projectPath)!;
        var normalizedFile = Path.GetFullPath(filePath);
        if (FindItem(document, projectDirectory, normalizedFile) is not null)
        {
            return;
        }

        var relative = Relative(projectDirectory, normalizedFile);
        var link = NormalizeLogical(logicalPath);
        if (link.Length > 0 && link == relative)
        {
            link = string.Empty;
        }

        if (link.Length == 0 && IsImplicitlyIncluded(document, projectDirectory, normalizedFile))
        {
            return;
        }

        var ns = document.Root!.Name.Namespace;
        var itemGroup = document.Root.Elements().LastOrDefault(element => element.Name.LocalName == "ItemGroup")
            ?? new XElement(ns + "ItemGroup");
        if (itemGroup.Parent is null)
        {
            document.Root.Add(itemGroup);
        }

        var item = new XElement(ns + ItemKind(normalizedFile), new XAttribute("Include", relative));
        if (link.Length > 0)
        {
            item.SetAttributeValue("Link", link);
        }

        itemGroup.Add(item);
        Save(projectPath, document);
    }

    public static void RemoveIncluded(string projectPath, string filePath)
    {
        var document = Load(projectPath);
        var projectDirectory = Path.GetDirectoryName(projectPath)!;
        var normalizedFile = Path.GetFullPath(filePath);
        var removed = false;
        foreach (var item in Items(document).ToList())
        {
            if (ResolveItem(projectDirectory, item) == normalizedFile)
            {
                item.Remove();
                removed = true;
            }
        }

        if (removed)
        {
            Save(projectPath, document);
        }
    }

    public static void RenameIncluded(
        string projectPath,
        string oldPath,
        string newPath,
        bool isDirectory)
    {
        var document = Load(projectPath);
        var projectDirectory = Path.GetDirectoryName(projectPath)!;
        var oldFull = Path.GetFullPath(oldPath);
        var newFull = Path.GetFullPath(newPath);
        var changed = false;

        foreach (var item in Items(document).ToList())
        {
            var resolved = ResolveItem(projectDirectory, item);
            if (resolved is null)
            {
                continue;
            }

            if (!string.Equals(resolved, oldFull, StringComparison.Ordinal)
                && !(isDirectory && resolved.StartsWith(
                    oldFull + Path.DirectorySeparatorChar,
                    StringComparison.Ordinal)))
            {
                continue;
            }

            var suffix = resolved[oldFull.Length..];
            var target = newFull + suffix;
            item.SetAttributeValue("Include", Relative(projectDirectory, target));
            changed = true;
        }

        if (changed)
        {
            Save(projectPath, document);
        }
    }

    private static bool IsImplicitlyIncluded(
        XDocument document,
        string projectDirectory,
        string filePath)
    {
        if (!IsSdkStyle(document)
            || !filePath.StartsWith(projectDirectory + Path.DirectorySeparatorChar, StringComparison.Ordinal))
        {
            return false;
        }

        var kind = ItemKind(filePath);
        var propertyName = kind switch
        {
            "Compile" => "EnableDefaultCompileItems",
            "EmbeddedResource" => "EnableDefaultEmbeddedResourceItems",
            _ => "EnableDefaultNoneItems",
        };
        var property = document.Descendants()
            .LastOrDefault(element => element.Name.LocalName == propertyName)
            ?.Value;
        if (property is not null && property.Trim().Equals("false", StringComparison.OrdinalIgnoreCase))
        {
            return false;
        }

        // An explicit remove or a wildcard that does not cover this file would
        // make the file disappear from the project, so an explicit include is
        // safer than assuming the default glob applies.
        foreach (var item in Items(document))
        {
            if (item.Name.LocalName != kind)
            {
                continue;
            }

            var remove = (string?)item.Attribute("Remove");
            if (remove is not null && GlobMatches(projectDirectory, remove, filePath))
            {
                return false;
            }
        }

        return kind is "Compile" or "EmbeddedResource" or "None";
    }

    private static bool GlobMatches(string projectDirectory, string pattern, string filePath)
    {
        var regex = System.Text.RegularExpressions.Regex.Escape(pattern.Replace('\\', '/'))
            .Replace(@"\*\*", ".*")
            .Replace(@"\*", "[^/]*");
        var relative = Relative(projectDirectory, filePath).Replace('\\', '/');
        return System.Text.RegularExpressions.Regex.IsMatch(
            relative,
            "^" + regex + "$",
            System.Text.RegularExpressions.RegexOptions.IgnoreCase);
    }

    private static XElement? FindItem(XDocument document, string projectDirectory, string filePath) =>
        Items(document).FirstOrDefault(item =>
            string.Equals(ResolveItem(projectDirectory, item), filePath, StringComparison.Ordinal));

    private static IEnumerable<XElement> Items(XDocument document) =>
        document.Descendants().Where(element =>
            element.Parent?.Name.LocalName == "ItemGroup"
            && ItemKinds.Contains(element.Name.LocalName)
            && element.Attribute("Include") is not null);

    private static string? ResolveItem(string projectDirectory, XElement item)
    {
        var include = (string?)item.Attribute("Include");
        if (string.IsNullOrEmpty(include) || include.Contains('*'))
        {
            return null;
        }

        return Path.GetFullPath(Path.Combine(projectDirectory, include.Replace('/', Path.DirectorySeparatorChar)));
    }

    private static string ItemKind(string filePath) =>
        Path.GetExtension(filePath).ToLowerInvariant() switch
        {
            ".cs" => "Compile",
            ".resx" => "EmbeddedResource",
            _ => "None",
        };

    private static bool IsSdkStyle(XDocument document) =>
        document.Root?.Attribute("Sdk") is not null;

    private static string NormalizeLogical(string? logicalPath) =>
        logicalPath is null ? string.Empty : SolutionIds.NormalizeLogicalPath(logicalPath);

    private static string Relative(string projectDirectory, string filePath) =>
        Path.GetRelativePath(projectDirectory, filePath).Replace('\\', '/');

    private static XDocument Load(string projectPath) =>
        XDocument.Parse(File.ReadAllText(projectPath), LoadOptions.PreserveWhitespace);

    private static void Save(string projectPath, XDocument document)
    {
        var temporary = projectPath + ".zed-tmp";
        document.Save(temporary, SaveOptions.DisableFormatting);
        File.Move(temporary, projectPath, overwrite: true);
    }
}
