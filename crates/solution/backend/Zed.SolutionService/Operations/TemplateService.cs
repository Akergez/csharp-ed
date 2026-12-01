using System.Text.RegularExpressions;

namespace Zed.SolutionService.Operations;

public sealed record ProjectTemplate(
    string Name,
    IReadOnlyList<string> ShortNames,
    IReadOnlyList<string> Languages,
    IReadOnlyList<string> Tags);

/// <summary>
/// Parses `dotnet new list` output. The CLI has no machine-readable listing, so
/// columns are split on runs of two or more spaces, which is how the command
/// aligns its table.
/// </summary>
public static partial class TemplateService
{
    public static async Task<IReadOnlyList<ProjectTemplate>> ListAsync(
        CancellationToken cancellationToken)
    {
        var result = await ProcessRunner.RunAsync(
            "dotnet",
            ["new", "list", "--language", "C#"],
            workingDirectory: null,
            TimeSpan.FromMinutes(1),
            cancellationToken).ConfigureAwait(false);

        if (!result.Succeeded)
        {
            return [];
        }

        return Parse(result.StandardOutput);
    }

    public static IReadOnlyList<ProjectTemplate> Parse(string output)
    {
        var templates = new List<ProjectTemplate>();
        var started = false;
        foreach (var rawLine in output.Split('\n'))
        {
            var line = rawLine.TrimEnd('\r');
            if (line.Length == 0)
            {
                continue;
            }

            if (line.StartsWith("---", StringComparison.Ordinal))
            {
                started = true;
                continue;
            }

            if (!started)
            {
                continue;
            }

            var columns = ColumnSeparator().Split(line.Trim());
            if (columns.Length < 4)
            {
                continue;
            }

            var languages = columns[2]
                .Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
                .Select(language => language.Trim('[', ']'))
                .ToList();

            if (languages.Count > 0
                && !languages.Contains("C#", StringComparer.OrdinalIgnoreCase))
            {
                continue;
            }

            templates.Add(new ProjectTemplate(
                columns[0],
                columns[1].Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries),
                languages,
                columns[3].Split('/', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)));
        }

        return templates;
    }

    [GeneratedRegex(@"\s{2,}")]
    private static partial Regex ColumnSeparator();
}
