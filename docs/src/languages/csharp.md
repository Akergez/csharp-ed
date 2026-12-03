---
title: C#
description: "Configure C# language support in Zed, including language servers, formatting, and debugging."
---

# C#

C# support is built into Zed. Tree-sitter parsing, semantic tokens, language
servers, tasks, and debugging are available without installing the C# extension.

- Tree-sitter: [tree-sitter/tree-sitter-c-sharp](https://github.com/tree-sitter/tree-sitter-c-sharp)
- Language Servers (Roslyn is enabled by default):
  - [roslyn-language-server](https://www.nuget.org/packages/roslyn-language-server#readme)
  - [csharp-ls](https://github.com/razzmatazz/csharp-language-server)
  - [OmniSharp/omnisharp-roslyn](https://github.com/OmniSharp/omnisharp-roslyn)

If you have the [C# extension](https://github.com/zed-extensions/csharp)
installed, you don't need to remove it, but its C# support does not load:
built-in support takes precedence and extension registrations with the same
IDs (`roslyn`, `csharp-ls`, `omnisharp`, `netcoredbg`, `dotnet`) are ignored
and never replace or remove the built-in entries.

## .NET SDK

Roslyn and csharp-ls are NuGet packages that run on the .NET runtime. You
need the [.NET SDK](https://dotnet.microsoft.com/en-us/download) on your
`PATH` (for example, `dotnet` on Linux/macOS or `dotnet.exe` on Windows).
Roslyn is downloaded automatically and runs via the `dotnet` host; csharp-ls
is downloaded as a NuGet package. OmniSharp is self-contained and does not
require the SDK.

Debugging with netcoredbg (see [Debugging](#debugging)) also requires the .NET
SDK, since it builds projects with `dotnet build`.

The C# language name used in settings is "CSharp", not "C#".

## Language Servers

Roslyn is enabled by default. To switch to csharp-ls or OmniSharp, add the following to your Zed settings file:

```json [settings]
{
  "languages": {
    "CSharp": {
      "language_servers": ["csharp-ls", "!roslyn", "!omnisharp", "..."]
    }
  }
}
```

## Configuration

Roslyn can be configured with the following language server settings:

```json [settings]
{
  "lsp": {
    "roslyn": {
      "settings": {
        // Default values are shown below, along with alternative options where applicable.
        "csharp|symbol_search": {
          "dotnet_search_reference_assemblies": true
        },
        "csharp|type_members": {
          "dotnet_member_insertion_location": "atTheEnd",
          "dotnet_property_generation_behavior": "preferThrowingProperties"
        },
        "csharp|completion": {
          "dotnet_show_name_completion_suggestions": true,
          "dotnet_provide_regex_completions": true,
          "dotnet_show_completion_items_from_unimported_namespaces": true,
          "dotnet_trigger_completion_in_argument_lists": true
        },
        "csharp|quick_info": {
          "dotnet_show_remarks_in_quick_info": true
        },
        "csharp|navigation": {
          "dotnet_navigate_to_decompiled_sources": true,
          "dotnet_navigate_to_source_link_and_embedded_sources": true
        },
        "csharp|highlighting": {
          "dotnet_highlight_related_json_components": true,
          "dotnet_highlight_related_regex_components": true
        },
        "csharp|inlay_hints": {
          "dotnet_enable_inlay_hints_for_parameters": true,
          "dotnet_enable_inlay_hints_for_literal_parameters": true,
          "dotnet_enable_inlay_hints_for_indexer_parameters": true,
          "dotnet_enable_inlay_hints_for_object_creation_parameters": true,
          "dotnet_enable_inlay_hints_for_other_parameters": true,
          "dotnet_suppress_inlay_hints_for_parameters_that_differ_only_by_suffix": true,
          "dotnet_suppress_inlay_hints_for_parameters_that_match_method_intent": true,
          "dotnet_suppress_inlay_hints_for_parameters_that_match_argument_name": true,
          "csharp_enable_inlay_hints_for_types": true,
          "csharp_enable_inlay_hints_for_implicit_variable_types": true,
          "csharp_enable_inlay_hints_for_lambda_parameter_types": true,
          "csharp_enable_inlay_hints_for_implicit_object_creation": true,
          "csharp_enable_inlay_hints_for_collection_expressions": true
        },
        "csharp|code_style.formatting.indentation_and_spacing": {
          "tab_width": 4,
          "indent_size": 4,
          "indent_style": "space"
        },
        "csharp|code_style.formatting.new_line": {
          "end_of_line": "...",
          "insert_final_newline": false
        },
        "csharp|background_analysis": {
          "dotnet_analyzer_diagnostics_scope": "default",
          "dotnet_compiler_diagnostics_scope": "openFiles"
        },
        "csharp|code_lens": {
          "dotnet_enable_references_code_lens": false,
          "dotnet_enable_tests_code_lens": false
        },
        "csharp|auto_insert": {
          "dotnet_enable_auto_insert": true
        },
        "csharp|projects": {
          "dotnet_binary_log_path": null,
          "dotnet_enable_automatic_restore": true,
          "dotnet_enable_file_based_programs": true,
          "dotnet_enable_file_based_programs_when_ambiguous": true
        },
        "csharp|formatting": {
          "dotnet_organize_imports_on_format": false
        }
      },
      "binary": {
        "path": "/path/to/roslyn-language-server",
        "arguments": ["--stdio", "--autoLoadProjects"]
      }
    }
  }
}
```

csharp-ls can be configured in a Zed settings file with:

```json [settings]
{
  "lsp": {
    "csharp-ls": {
      "binary": {
        "path": "/path/to/csharp-ls",
        "arguments": [/* add extra arguments */]
      },
      "settings": {
        // Default values are shown below.
        "logLevel": "information",
        "applyFormattingOptions": false,
        "analyzersEnabled": false,
        "useMetadataUris": true,
        "razorSupport": false,
        "solutionPathOverride": null,
        "locale": null,
        "debug": {
          "debugMode": false,
          "solutionLoadDelay": null
        }
      }
    }
  }
}
```

OmniSharp can be configured in a Zed settings file with:

```json [settings]
{
  "lsp": {
    "omnisharp": {
      "binary": {
        "path": "/path/to/OmniSharp",
        "arguments": ["-lsp"]
      }
    }
  }
}
```

## Tasks

C# files provide a built-in `dotnet run` task. `.csproj` and `.slnx` files
provide `Restore Current Project` / `Build Current Project` and
`Restore/Build Current Solution` tasks (`dotnet restore` and `dotnet build`).

## Debugging {#debugging}

The `netcoredbg` debug adapter is built in and is the default adapter for
C# projects. It requires the .NET SDK on your `PATH`.

Use a `dotnet run` task as the debug target; the `dotnet` locator builds the
project with `dotnet build` and locates the produced assembly. To debug a
specific project, pass `--project`:

```json [settings]
{
  "dap": {
    "netcoredbg": {
      "binary": "/path/to/netcoredbg",
      "args": ["--interpreter=vscode"],
      "env": {}
    }
  }
}
```

For attaching to a process, configure the debug configuration with
`"request": "attach"` and a `"processId"`.

## Solution Explorer {#solution-explorer}

Solution Explorer shows the logical structure of a `.sln` or `.slnx` file:
the solution itself as the root row, then solution folders, projects, nested
and linked files, project references, and NuGet packages. It is a separate
dockable panel and does not replace the file-based Project Panel.

Open it with `ctrl-shift-alt-e` (`cmd-shift-alt-e` on macOS), from the status
bar button, or by toggling it from the command palette.

The panel requires:

- a local workspace that has been granted trust, since loading the model runs
  MSBuild and `dotnet`;
- the Roslyn language server, which is used to read the solution. The panel
  starts Roslyn itself by registering the first C# document in the worktree, so
  opening a `.cs` file manually is not required. If the worktree has no C# file
  yet, the panel retries when the first one is created or added, without
  reopening the panel. If C# is configured to run only
  `csharp-ls` or OmniSharp, the panel explains the limitation and keeps your
  language server choice unchanged.

When the worktree contains exactly one `.sln` or `.slnx` file it is selected
automatically; otherwise the panel asks which solution to open. The selection
is remembered per workspace. Changes made outside the editor, such as
`dotnet sln add`, reload the model automatically.

Activating a file opens it in the editor, `up`/`down` move the selection,
`left`/`right` collapse or expand a node, `enter` opens the selected file, and
`alt-r` reveals the active editor document in the tree. The solution root row
expands and collapses like a folder and is expanded when a solution is
selected; collapsing it hides everything below it.

Solution Explorer settings:

```json [settings]
{
  "solution_explorer": {
    "button": true,
    "default_width": 300,
    "dock": "left",
    "starts_open": false,
    "auto_reveal_entries": true,
    "show_error_diagnostics": true,
    "show_restore_status": true
  }
}
```

### Managing projects and solution folders

Right-click a node in Solution Explorer for its context actions. The toolbar
also has `New` (create a project from a .NET template), `Add` (add an existing
`.csproj`) and `Folder` (create a solution folder).

- **Create project** asks for a template, name, location and target solution
  folder. The template is run as `dotnet new <template>` with an argument list,
  never through a shell; the new project is added to the selected solution.
- **Add existing project** accepts a path below the solution directory.
- **Remove project** removes only the solution entry and keeps every file on
  disk.
- **Rename project** renames the `.csproj` and updates every `ProjectReference`
  that pointed at it. If one reference cannot be rewritten, the rename is
  rolled back.
- **Solution folders** can be created, renamed, nested and deleted. Moving a
  project between solution folders changes only the logical path; its physical
  directory is not moved. Deleting a non-empty solution folder asks first and
  lists the affected entry.

### Files, virtual folders and linked files

Creating, renaming, moving and deleting files and folders works from the
project or folder context menu. Files that the SDK already includes through its
default globs (`**/*.cs` and `**/*.resx`) do not get a duplicate explicit
`Compile` or `EmbeddedResource` entry. Projects that disable default items, and
non-SDK projects, get an explicit entry instead.

Sibling nodes sort containers before their contents: folders first, then files,
references and packages, each alphabetically, so a folder is never interleaved
with files. The tree hides generated files and anything under the project's own
evaluated output and intermediate directories (`bin`/`obj`, including
per-configuration and per-target-framework subdirectories), as well as binary
build artifacts such as DLL, PDB, EXE, cache and native libraries that projects
include explicitly; ordinary text, content and linked user files stay visible.
Projects, solution folders and folders all use the folder icon, exactly like the
file-based Project Panel, so the two trees read the same way.

Virtual and linked files keep their logical path and physical path separate.
The tree marks them with `virtual` and `linked`, and opening one opens the
physical file. Moving a file across projects shows the target physical path
before the operation. File creation, renames and deletions go through the same
worktree APIs as the Project Panel, so open buffers, watchers and LSP
`willRename`/`didRename` see them; the backend only updates the project item
list afterwards. A target path is never silently overwritten.

Deleting a file or folder moves it to the platform trash through Zed's own
trash support, and `Undo delete` restores the most recently deleted item. If
the backend cannot update the project file after the physical step, the
physical change is rolled back and the error reports both steps, so the tree
never claims success for a partial edit.

### Project references and NuGet

`Add reference` offers the other projects of the selected solution and rejects
a reference that would create a cycle before writing any project file. Removing
a reference updates only the selected project. A restore runs after reference
and package changes; its output is reported separately from the file edit.

`Add package` and `Update package` write a `PackageReference` and then run
`dotnet restore`. An explicitly chosen source is passed to both the package
lookup and that restore. Batch updates are applied per project, with a separate
success or error for each project. Search and version lookups use the NuGet
sources configured for the user; when a source is unavailable, the error is
shown without changing the project and without printing credentials.

### Configurations, platforms and build targets

Create a configuration or platform from the project context menu and choose an
existing one to copy its project mappings. Renaming copies the mappings to the
new name before removing the old name. Deleting the configuration currently
selected for build or run clears the selection, so the next build asks for a
valid configuration instead of using a removed one.

`Set as startup project` marks the project with `startup` in the tree and is
remembered per solution together with the selected configuration, platform and
target framework. For multi-targeted projects, choose the target framework from
the same menu.

Solution configurations can map a project to a different project configuration
or platform. The panel applies that mapping to the evaluated `TargetPath` and to
the actual **Build**, **Run** and **Debug** arguments, so a project mapped from
`Release|Any CPU` to `Debug|Any CPU` builds and launches from its `Debug`
output instead of the solution-level configuration.

Right-click the solution root row to build the whole solution with **Build
solution**, or to run and debug its startup project. Right-click a project to
build, run or debug that project instead; the solution-level **Build solution**
entry does not appear in project menus. Run and Debug appear only when the
target supports them. The panel tracks one active launch operation at a time;
stop it or wait for it to finish before starting another. You can still run
independent tasks through Zed's usual task UI.

- **Build solution** runs `dotnet build` on the solution file with the selected
  configuration and platform; output appears in a task terminal.
- **Build** runs `dotnet build` for a project with the selected configuration,
  platform and target framework; output appears in a task terminal.
- **Run** first builds the project and starts `dotnet run --no-build` only when
  the build succeeded. A failed or cancelled build never starts an older
  binary.
- **Debug** builds the project and resolves the actual `TargetPath` through the
  dotnet locator before starting `netcoredbg`. It uses the existing
  `dap.netcoredbg` settings (binary path, arguments and environment) rather
  than a separate debugger mechanism.
- **Stop** appears in the context menu of the target that owns the active
  operation, so the solution root row stops only solution-level operations. It
  kills exactly that task (including one still waiting to start) or shuts down
  the whole debug session; it does not affect an unrelated terminal tab or a
  single thread. Tasks and sessions that finish on their own clear the panel's
  active state, so a later **Stop** never targets an operation that already
  ended.

Operation failures appear in a Zed notification with an **Open Log** action.
The solution tree, selection and expanded nodes stay available, so you can
inspect the log and retry without reopening the panel. Build output remains in
the task terminal. **Cancel** next to an in-flight solution edit is separate:
it aborts that edit before the next write and reloads the model from disk.

Unsupported project types stay in the tree with a diagnostic and only expose
actions that are safe for them; file, reference and package operations are
rejected with an explanation before any file is changed.
The panel relies on the `Zed.SolutionService` backend. Packaged Zed builds ship
it next to the editor (`libexec/solution-backend` on Linux, `Resources` in the
macOS bundle and `solution-backend` next to `Zed.exe` on Windows). The packaging
scripts publish it with `script/publish-solution-backend` automatically, so an
installed editor does not need a manual publish step. The backend is
framework-dependent and needs a .NET SDK that can load the solution.

Development builds additionally look for
`crates/solution/backend/build/publish/Zed.SolutionService.dll`; build it with
`script/publish-solution-backend`. `ZED_SOLUTION_BACKEND` can point at another
copy or directory.

## See Also

- [C# extension on GitHub](https://github.com/zed-extensions/csharp)
