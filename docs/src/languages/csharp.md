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
  "debugger": {
    "adapters": {
      "netcoredbg": {
        "binary": {
          "path": "/path/to/netcoredbg"
        }
      }
    }
  }
}
```

For attaching to a process, configure the debug configuration with
`"request": "attach"` and a `"processId"`.

## See Also

- [C# extension on GitHub](https://github.com/zed-extensions/csharp)
