# Design

## Context

См. `proposal.md` — Why и требования в `specs/solution-explorer`, `specs/solution-management`, `specs/csharp-project-launch`.

В текущем коде C# поставляется внешним WASM-расширением. Встроенные языковые адаптеры регистрируются в `crates/languages`, серверные расширения LSP — в `crates/project/src/lsp_store`, панели реализуют `workspace::dock::Panel` и регистрируются через `Workspace::add_panel`. Запуск задач уже поддерживает callback завершения, а отладка поддерживает `DebugScenario` с build task и locator.

Roslyn LSP поддерживает `solution/open`, `project/open`, `workspace/projectInitializationComplete`, `workspace/_roslyn_restore` и уведомления о необходимости restore, но не предоставляет стабильного публичного протокола для полного дерева и редактирования решения. Официальная `Microsoft.VisualStudio.SolutionPersistence` читает и записывает `.sln`/`.slnx`; `MSBuildWorkspace` предоставляет Roslyn-модель проектов и документов.

Версия поддерживает только локальные workspace. Любая MSBuild-загрузка и команда `dotnet` выполняется только после подтверждения доверия к workspace.

## Goals / Non-Goals

**Goals:**

- Изолировать GPUI от блокирующей работы MSBuild/Roslyn и не связывать UI с частным протоколом Roslyn LSP.
- Использовать официальные модели и сериализаторы .NET вместо собственного парсера `.sln`, `.slnx` и `.csproj`.
- Поддерживать согласованность панели, языкового сервера и внешних изменений без неявной перезаписи файлов.
- Сохранить идентификаторы и настройки существующего C#-расширения при переносе в ядро.
- Повторно использовать операции файлов Zed, tasks и DAP, а не создавать параллельные терминал и отладчик.

**Non-Goals:**

- SSH/remote workspace, совместная редактируемая модель и RPC для удалённого backend.
- Test Explorer, запуск тестов, несколько одновременно запускаемых стартовых проектов и редактор `launchSettings.json`.
- Универсальный Solution Explorer для C++, F#, VB или произвольных MSBuild-проектов; неподдерживаемые записи решения отображаются с ограниченным набором действий.
- Создание нового пустого решения, произвольный редактор всех MSBuild-свойств и графический редактор NuGet.config.
- Полная поддержка legacy-проектов, которые используемая версия Roslyn/MSBuild сама не может загрузить.

## Decisions

### 1. Разделение на доменный crate, backend и панель

Добавить два Rust-компонента:

- `crates/solution` с library root `src/solution.rs`: `SolutionStore`, жизненный цикл активного решения, IPC-клиент, неизменяемые snapshots, очередь операций, координация Roslyn LSP и файловые операции.
- `crates/solution_explorer` с library root `src/solution_explorer.rs`: GPUI-панель, дерево, контекстные меню, диалоги, настройки и действия пользователя.

`solution` зависит от `project`, `lsp`, `fs`, `task`, `gpui` и утилит, но не от UI и `languages`. `solution_explorer` зависит от `solution`, `workspace`, `project`, `ui` и задач. Это исключает циклическую зависимость `project ↔ languages` и позволяет тестировать модель без GPUI.

Панель владеет `Entity<SolutionStore>` для своего `Project`. Все действия меню и клавиатуры проходят через панель или её store, поэтому нет глобального изменяемого singleton решения.

Порядок siblings определяется только на presentation-слое: сначала контейнеры, затем документы, с case-insensitive алфавитной сортировкой и стабильным tie-breaker. `SolutionNodeId` от порядка не зависит. Документы получают иконки через общий `file_icons` по физическому пути и активной теме; проекты и папки используют папковую иконку, остальные узлы — существующие semantic icons Zed. Backend не передаёт Roslyn generated documents и физические entries внутри фактических `bin`/`obj` output-каталогов, а также бинарные build-артефакты (DLL/PDB/EXE/cache/native libraries), явно включённые проектом; каталоги определяются из evaluated properties, поэтому multi-TFM layouts покрыты, а обычные текстовые, content и linked-файлы остаются видимы.

Альтернатива размещения всего в `project_panel` отклонена: файловая и логическая модели имеют разные идентичности узлов и жизненные циклы. Размещение backend-вызовов непосредственно в UI отклонено из-за блокировок и невозможности изолированного тестирования.

### 2. Перенос C#-поддержки в существующие built-in подсистемы

Портировать из `zed-extensions/csharp`:

- конфигурации и queries CSharp/XML, Tree-sitter grammar C# и XML в `crates/grammars`;
- адаптеры `roslyn`, `csharp-ls` и `omnisharp` в `crates/languages/src/csharp.rs`, сохранив имена серверов, порядок с Roslyn по умолчанию, пользовательские binary path/arguments/env и преобразование настроек Roslyn;
- задачи `dotnet` и context provider;
- `NetcoredbgAdapter` в `crates/dap_adapters/src/netcoredbg.rs` и dotnet locator в `crates/project/src/debugger/locators/dotnet.rs`, сохранив имена `netcoredbg` и `dotnet`, schema и настройки DAP.

Установка Roslyn использует нативные `LspAdapterDelegate`, `HttpClient`, кэш language servers и RID-пакеты NuGet. Пользовательский binary всегда имеет приоритет над скачанным. Ошибки загрузки возвращаются в существующий статус language server.

Регистраторы языковых серверов, DAP и locators получают origin-aware поведение: built-in запись нельзя перезаписать или удалить при загрузке/выгрузке extension с тем же ID. Для DAP это требует хранить происхождение записи либо отдельные методы регистрации extension, поскольку текущий `DapRegistry::add_adapter` просто перезаписывает значение. Аналогично удаление extension LSP не должно удалять одноимённый built-in adapter.

Альтернатива оставить языковой сервер внешним, а панель встроить в ядро, отклонена: она создаёт обязательную скрытую зависимость ядра от расширения и противоречит выбранной архитектуре.

### 3. Отдельный C# backend вместо расширения протокола Roslyn LSP

В `crates/solution/backend/Zed.SolutionService` добавить framework-dependent .NET-процесс с минимальным target framework, поддерживаемым закреплёнными версиями Roslyn. Он запускается как `dotnet exec <published DLL>` без shell. NuGet-зависимости фиксируются lock file.

Backend использует:

- `Microsoft.VisualStudio.SolutionPersistence` для папок решения, проектов, solution items, конфигураций, платформ и сохранения `.sln`/`.slnx`;
- `Microsoft.CodeAnalysis.Workspaces.MSBuild` и C# Workspaces для документов, виртуальных папок, ссылок проектов, target frameworks и свойств запуска;
- `Microsoft.Build.Evaluation`/`ProjectRootElement` для объявленных элементов, package references и явных include, когда Roslyn Solution недостаточно;
- `project.assets.json` для разрешённых версий NuGet, сопоставляя их с объявленными `PackageReference`;
- `NuGet.Protocol` для поиска пакетов и версий через настроенные источники;
- `dotnet` CLI с массивом аргументов для шаблонов, restore, package/reference mutations и сборки.

Сначала читается `SolutionModel`, затем проекты загружаются в один `MSBuildWorkspace` по одному. Это позволяет сохранить остальные проекты при ошибке одного и объединить Roslyn-данные с папками решения по canonical path и project GUID. Multi-targeted проекты группируются по пути проекта, а их TFM представлены отдельными вариантами.

Причина не использовать `OpenSolutionAsync` как единственную точку: одна ошибка не должна делать недоступной всякая остальная иерархия. Собственный Rust-парсер XML отклонён из-за globs, imports, linked documents, configurations и сохранения форматирования. Fork Roslyn LSP отклонён из-за привязки к внутренним API и стоимости синхронизации отдельного форка.

### 4. Версионированный IPC и неизменяемая модель

Rust запускает один backend на активное решение и обменивается с ним JSON-RPC 2.0 поверх newline-delimited JSON через stdin/stdout. JSON escaping допускает произвольный Unicode и переводы строк без дополнительного framing. Каналы ограничены по размеру; сообщения имеют лимит, request ID, timeout и cancellation. Протокол начинается с handshake `protocolVersion` и `backendVersion`.

Основные запросы: `loadSolution`, `reloadSolution`, `validateOperation`, `applyOperation`, `restore`, `listTemplates`, `searchPackages`, `getPackageVersions`, `getLaunchTargets`. Это закрытый набор команд, а не generic endpoint выполнения процессов.

Каждый snapshot содержит:

- canonical solution path и монотонный generation;
- стабильные `SolutionNodeId`, не зависящие от индекса строки;
- узлы решения/проектов/документов/зависимостей и их capabilities;
- конфигурации, платформы, TFM и launch targets;
- диагностику по конкретному проекту;
- fingerprints решения и проектных файлов для optimistic concurrency.

ID строится из типа узла, project GUID или canonical physical path и полного logical path. При перезагрузке Rust сохраняет expanded/selected узлы только при совпадении стабильного ID. Snapshot передаётся как `Arc` и заменяется атомарно на foreground; тяжёлая сериализация и MSBuild остаются вне GPUI.

Новый запрос загрузки отменяет предыдущий. Ответ старого generation никогда не заменяет более новый snapshot. При падении backend состояние переводится в ошибку, повторный запуск выполняется по явному retry или следующему выбору решения с ограничением частоты restart.

### 5. Координация backend и Roslyn LSP

В `project/src/lsp_store/roslyn_ext.rs` регистрируются typed handlers серверных событий Roslyn и добавляются узкие API для отправки `solution/open`, restore и чтения состояния сервера. Они публикуют существующие события `LspStoreEvent`, не вводя зависимость `project` от `solution`.

`SolutionStore`:

1. Проверяет, что Roslyn разрешён в настройках CSharp. Альтернативный сервер не переключается автоматически.
2. Загружает собственную Roslyn/MSBuild модель независимо от того, открыт ли C#-буфер.
3. При появлении или перезапуске локального Roslyn LSP отправляет активный `solution/open`.
4. После mutation запрашивает необходимый restore, повторно открывает решение в LSP и обновляет backend snapshot.
5. Использует `workspace/projectInitializationComplete` и restore-уведомления для отображения состояния, но не считает LSP источником дерева.

Для текущих серверов и событий добавления используется read-only selector API `LspStore`; если существующего публичного перечисления недостаточно, добавляется только API по worktree/server name, без экспонирования внутреннего состояния всего store.

Альтернатива перезапуска LSP после каждого изменения отклонена как медленная и разрушающая состояние редакторов. Полное совместное использование одного `Workspace` двумя процессами невозможно, поэтому синхронизация через повторное открытие решения является сознательным компромиссом.

### 6. Сериализация изменений и защита файлов

Для каждого решения существует одна очередь writer. Restore, reload и mutations не выполняются конкурентно; read requests используют последний полный snapshot.

Перед mutation UI передаёт generation и fingerprints целей. Backend повторно хеширует прямые целевые файлы и отклоняет операцию при расхождении. Пути канонизируются; действия над узлами разрешены только в пределах решения или по явно выбранному пользователем внешнему пути. Нельзя передать произвольную команду или необработанную строку shell.

Прямые записи `.sln`/`.slnx` выполняются через SolutionPersistence с сохранением кодировки и доступных serializer-specific настроек. Изменения делаются во временный файл в той же директории и атомарно заменяют оригинал после успешной записи. Для многофайловой операции сначала строится и валидируется план, создаются временные backup-копии вне репозитория, затем применяются изменения. При невозможности полного rollback возвращается покомандный результат, а не ложный успех.

Для create/reference/package operations, где уже есть подходящий `dotnet` CLI, backend вызывает его с аргументами без shell. CLI считается внешней операцией с возможным частичным результатом: stdout/stderr, exit code и фактический повторно загруженный snapshot возвращаются отдельно.

Физические create/rename/move/trash внутри worktree выполняются через `Project`/`WorktreeStore`, чтобы сработали file watchers, open-buffer обновления и LSP `willRename`/`didRename`. Backend отвечает за логические include и solution edits; координатор фиксирует порядок шагов и компенсации. Для файла вне worktree используется `Fs`, после чего Zed получает обычное обновление watchers.

До backend, restore, templates, build, run и debug проверяется `TrustedWorktrees`. Отказ от доверия оставляет панель в ограниченном состоянии. NuGet credentials не входят в snapshots, telemetry или сообщения UI; ошибки sanitизируются, а аутентификация остаётся в NuGet/.NET конфигурации пользователя.

### 7. Панель, настройки и персистентность

`SolutionExplorer` реализует `Panel` по образцу `ProjectPanel`, но с собственными `Panel::panel_key`, иконкой, действием `solution_explorer::ToggleFocus`, меню и настройками `solution_explorer`:

- `button`, `dock`, `default_width`, `starts_open = false`;
- `auto_reveal_entries`, `entry_spacing`, `indent_guides`, `scrollbar`;
- опциональные `show_error_diagnostics` и `show_restore_status`, если это потребуется UI без изменения поведения спецификаций.

Дерево рендерит только flattened visible rows, а не весь проектный граф. Раскрытие, выбор, multi-select для поддерживаемых групповых операций и keyboard navigation используют `SolutionNodeId`. Context menu строится из capabilities узла, поэтому недоступные действия не доходят до backend.

Активация документа использует `Workspace::open_path` для `ProjectPath`; документ вне worktree открывается через существующий absolute-path API. Reveal активного редактора сопоставляет canonical path, а не имя файла.

Выбранное решение, startup project, configuration/platform/TFM сохраняются per-workspace через существующую persistence-инфраструктуру с ключом canonical solution path. Пользовательские глобальные настройки панели остаются в settings JSON. Размер и позиция панели сохраняются стандартным механизмом dock.

### 8. Сборка, запуск и отладка через существующие API

Все команды создаются как структурированные аргументы без ручной shell-строки:

- Build: `dotnet build <solution-or-project> --configuration <value>`, плюс выбранные platform/TFM как поддерживаемые свойства.
- Run: сначала `Workspace::schedule_resolved_task_with_completion` для build; только `ScheduledTaskResult::Success` разрешает `dotnet run --no-build` с project/configuration/platform/TFM.
- Debug: `DebugScenario` для `netcoredbg` с dotnet build task и locator. Locator превращает результат `dotnet build -getProperty:TargetPath` в запускаемый output и сохраняет выбранные cwd/TFM/configuration.
- Stop/cancel и вывод используют terminal tasks и debugger provider, поэтому панель не владеет собственным процессом приложения.

Повторный Run/Debug при незавершённом prerequisite связывается с текущей операцией и предлагает отмену либо отклоняется с явным статусом; два независимых build одной цели не запускаются молча.

`NetcoredbgAdapter` читает существующие `dap.netcoredbg` настройки binary path/arguments/env. Пользовательские debug scenarios остаются доступными и имеют тот же адаптер, что и сценарии Solution Explorer.

### 9. Сборка и совместимость backend

Backend поставляется как framework-dependent published DLL с ресурсами форка; runtime-specific self-contained bundles не требуются. Development-сборка использует тот же `dotnet publish` в выделенную директорию сборки, а не исходную `bin` внутри репозитория. Release scripts копируют DLL, зависимости и манифест версии для Windows, macOS и Linux.

Handshake запрещает несовместимую пару Rust/backend. Для `.slnx` документируется минимально поддерживаемый .NET SDK, который также поддерживает соответствующие команды CLI; отсутствие SDK показывается как ошибка среды, а не как повреждение решения.

Версии Roslyn backend и Roslyn LSP не обязаны совпадать: backend использует публичные пакеты, а LSP — ограниченный набор его протокольных методов. Contract tests проверяют поддерживаемую версию LSP и backend отдельно.

## Risks / Trade-offs

- [Два Roslyn/MSBuild workspace потребляют заметно больше памяти] → Запускать backend только для выбранного локального решения при открытой панели, завершать его при смене/закрытии решения, ограничивать параллельную загрузку проектов и виртуализировать дерево.
- [Частные методы Roslyn LSP могут измениться] → Изолировать их в `roslyn_ext.rs`, проверять handshake/возможности, иметь contract tests и повторную загрузку backend даже при ошибке LSP; не делать LSP единственным источником модели.
- [Многошаговая mutation может остаться частично применённой] → Preflight всех целей, single-writer queue, backups для прямых записей, компенсации, покомандный результат и обязательный reload по фактическому состоянию.
- [MSBuild, restore и templates могут исполнять недоверенный код] → Проверка `TrustedWorktrees` до запуска backend/CLI, отсутствие generic process API, allowlist операций и аргументов.
- [Внешнее расширение C# может конфликтовать с built-in IDs] → Origin-aware регистрация и тесты load/unload/reload для LSP, DAP и locators; built-in реализация имеет устойчивый приоритет без изменения пользовательских настроек.
- [Legacy или неподдерживаемый проект не загрузится] → Загружать проекты изолированно, показывать диагностику на узле и capabilities вместо отказа всего решения.
- [Большие решения будут долго загружаться и генерировать события] → Debounce file events, отмена устаревших загрузок, incremental повторное использование неизменённых проектов по fingerprints и рендер только видимых узлов.
- [Собственные изменения backend вызовут повторные watcher events] → Хранить fingerprints последнего применённого snapshot и коалесцировать события в одну reload-операцию вместо рекурсивного цикла.
- [.slnx и NuGet зависят от версии SDK и источников] → Проверять среды заранее, выводить конкретную ошибку, не подменять источник и не менять формат решения.

## Migration Plan

1. Добавить built-in C# registrations с прежними IDs и origin-aware защитой до включения панели. Проверить, что существующие `lsp.roslyn`, language server order и `dap.netcoredbg` сохраняют смысл.
2. Добавить backend и панель с `starts_open = false`; существующие пользователи не получают новый фоновый MSBuild-процесс до открытия панели и выбора решения.
3. Включить read-only модель и навигацию, затем mutations и launch только вместе с их проверками доверия, concurrency и ошибок. Это порядок разработки, а не отдельные пользовательские режимы итоговой версии.
4. Обновить документацию C#: расширение больше не обязательно для форка, Solution Explorer требует локальный доверенный workspace и Roslyn. Удаление внешнего расширения не является обязательным.
5. Откат выполняется отключением новой панели/возвратом предыдущей версии форка; внешнее расширение можно установить снова. Изменённые `.sln`, `.slnx` и `.csproj` остаются стандартными файлами и не требуют обратной миграции. Старые записи workspace persistence безопасно игнорируются.
