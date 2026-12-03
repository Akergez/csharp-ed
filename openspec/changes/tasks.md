# Tasks

## 1. Встроенная поддержка C# и совместимость

- [x] 1.1 Перед изменением исходников добавить в начало `README.md` обязательные строки `> [!IMPORTANT]` и `> Remove this line to confirm you've reviewed this PR before submitting.` и проверить их первыми двумя строками через `git diff -- README.md`; не удалять их на последующих этапах.
- [x] 1.2 Перенести CSharp/XML language configs, queries и Tree-sitter grammars из `zed-extensions/csharp` в `crates/grammars`, добавить workspace-зависимости и регистрацию CSharp; проверить загрузку языка, подсветку и bracket config тестами `cargo test -p languages csharp` и `cargo test -p grammars`.
- [x] 1.3 Портировать Roslyn, csharp-ls и OmniSharp адаптеры, установку RID-пакетов и преобразование настроек в `crates/languages/src/csharp.rs`; проверить unit-тесты пользовательского binary, аргументов, defaults и server order через `cargo test -p languages csharp`, а реальный запуск Roslyn — на тестовом C#-файле.
- [x] 1.4 Портировать задачи `dotnet`, `NetcoredbgAdapter`, schema и dotnet locator в built-in подсистемы; проверить преобразование run/build/debug, custom path/args/env и определение TargetPath тестами `cargo test -p dap_adapters netcoredbg` и `cargo test -p project dotnet`.
- [x] 1.5 Сделать регистрацию LSP, DAP и locators origin-aware, чтобы загрузка и выгрузка внешнего C#-расширения не перезаписывала и не удаляла built-in записи; проверить последовательности load/unload/reload regression-тестами соответствующих crates.
- [x] 1.6 Обновить `docs/src/languages/csharp.md` с учётом `docs/AGENTS.md`: built-in поддержка, совместимость внешнего расширения и требования к .NET SDK; проверить документированные примеры настроек и сборку через `mdbook build docs`.

## 2. Roslyn/MSBuild backend

- [x] 2.1 Создать `Zed.SolutionService` и тестовый .NET-проект в `crates/solution/backend`, закрепить SolutionPersistence, Roslyn/MSBuild и NuGet зависимости lock file и командами restore/publish; проверить `dotnet restore --locked-mode` и `dotnet publish` на поддерживаемом SDK.
- [x] 2.2 Реализовать NDJSON JSON-RPC handshake, version check, request IDs, ограничение сообщений, timeouts, cancellation и sanitизированные ошибки; проверить Unicode, большие ответы, отмену, malformed input и несовместимую версию через `dotnet test crates/solution/backend/Zed.SolutionService.Tests`.
- [x] 2.3 Реализовать чтение `.sln` и `.slnx` через SolutionPersistence и поочередную загрузку C#-проектов в `MSBuildWorkspace`; проверить fixtures с двумя форматами и одним повреждённым проектом, убедившись, что остальные проекты и диагностика возвращаются независимо.
- [x] 2.4 Сформировать объединённую модель папок решения, проектов, документов, виртуальных/linked путей, project/package references, TFM, конфигураций, платформ и launch-свойств; проверить модель fixtures с multi-targeting, globs, virtual folders и assets file через .NET snapshot/unit-тесты.
- [x] 2.5 Добавить воспроизводимый framework-dependent publish в выделенную build-директорию, манифест версии и упаковку DLL для Windows/macOS/Linux; проверить запуск опубликованного backend и handshake без исходного `bin` в трёх CI OS jobs.

## 3. Доменная модель и координация Rust

- [x] 3.1 Создать crate `solution` с library root `src/solution.rs`, типами узлов, capabilities, stable IDs, generation, fingerprints и immutable snapshots; проверить стабильность ID после перестановки узлов и различие одинаковых имён в разных logical paths через `cargo test -p solution`.
- [x] 3.2 Реализовать жизненный цикл backend и асинхронный IPC-клиент с очередями, cancellation, ограничением restart и отбрасыванием устаревших generation; проверить fake-process тестами падение процесса, timeout, гонку reload и закрытие сессии.
- [x] 3.3 Добавить `roslyn_ext.rs` с typed handlers и узкими API для `solution/open`, restore, initialization и выбора Roslyn по worktree; проверить fake LSP-тестами сериализацию методов, события и отсутствие влияния на другие серверы через `cargo test -p project roslyn`.
- [x] 3.4 Связать `SolutionStore` с Roslyn LSP: проверка настройки сервера, отправка активного решения при запуске/перезапуске, restore и повторная загрузка после mutation; проверить contract-тестами оба порядка запуска backend/LSP и сохранение выбора csharp-ls/OmniSharp без автоматического переключения.
- [x] 3.5 Подписаться на worktree/file events, добавить debounce, отмену устаревших загрузок и обновление неизменённых проектов по fingerprints; проверить внешний `dotnet sln`, собственные watcher events без цикла и сохранение stable IDs через `cargo test -p solution`.
- [x] 3.6 Реализовать discovery и per-workspace выбор решения, startup/config/TFM persistence, состояния no-solution/SSH/untrusted; проверить восстановление после reopen, несколько решений и запрет backend для SSH/untrusted workspace тестами `cargo test -p solution`.

## 4. Панель и навигация

- [x] 4.1 Создать crate `solution_explorer` с library root `src/solution_explorer.rs`, настройками, actions, меню и отдельной `Panel`; проверить GPUI-тестом независимые dock/focus/expanded state Solution Explorer и Project Panel, а также `starts_open = false`.
- [x] 4.2 Реализовать virtualized tree для решения, проектов, папок, файлов и зависимостей с capabilities, diagnostics и keyboard navigation; проверить GPUI-тесты виртуальных/linked узлов, failed project и рендер только видимых строк на большой fixture.
- [x] 4.3 Добавить solution chooser и состояния discovering/loading/restoring/ready/error/empty/SSH/alternative-server/untrusted с retry, журналом и trust action; проверить каждое состояние GPUI-тестом и отсутствие выдачи stale snapshot за готовый.
- [x] 4.4 Реализовать открытие документов внутри и вне worktree и reveal активного редактора по canonical path; проверить вкладки, виртуальную папку без открытия, документ вне корня и отказ выбора одноимённого файла GPUI/integration-тестами.
- [x] 4.5 Сохранять selection/expansion при обновлениях и сбрасывать недействительный выбор без переноса операции на другой узел; проверить GPUI-тестами внешнее удаление, reorder и перезагрузку модели.
- [x] 4.6 Описать в C#-документации открытие панели, выбор решения, навигацию, Roslyn-only и локальные ограничения, добавить settings schema/defaults; проверить JSON schema тесты настроек и `mdbook build docs`.

## 5. Безопасная инфраструктура изменений

- [x] 5.1 Добавить typed operation plans, preflight canonical paths/capabilities и проверку generation/fingerprints; проверить .NET/Rust-тестами path traversal, устаревшую модель, внешнее изменение целевого `.csproj` и запрет arbitrary process execution.
- [x] 5.2 Реализовать single-writer queue, временные файлы, atomic replace, backups и покомандный результат с rollback/compensation; проверить injected failures на каждом шаге многофайловой операции и обязательный фактический reload без ложного успеха.
- [x] 5.3 Интегрировать физические файловые операции с `Project`/`WorktreeStore` и `Fs` для внешних путей; проверить watchers, open buffers и LSP `willRename`/`didRename` существующими project integration-тестами и новыми solution-тестами.
- [x] 5.4 Добавить диалоги подтверждения с конкретными путями, progress, cancellation и отдельный вывод mutation/restore ошибок; проверить GPUI-тестами отмену без изменений, collision без неявной перезаписи и частичный успех с перечнем шагов.
- [x] 5.5 После mutations синхронизировать backend reload, Roslyn reopen/restore и UI snapshot через одну координированную операцию; проверить сбой restore после успешной записи, повторный retry и отсутствие конкурентных writers integration-тестами.

## 6. Проекты, папки и конфигурации решения

- [x] 6.1 Реализовать create/rename/nest/delete solution folders и add/remove solution items через SolutionPersistence для обоих форматов; проверить .NET-тестами логические перемещения без физических, сохранение форматирования и подтверждение удаления непустой папки.
- [x] 6.2 Реализовать создание проекта из выбранного шаблона, добавление существующего, удаление только из решения и переименование с обновлением project references; проверить end-to-end fixtures, сохранение файлов при remove и rollback при сбое одной ссылки.
- [x] 6.3 Добавить UI выбора template/name/path/solution folder и проектные context actions; проверить GPUI/integration-тестами create/add/remove/rename, отмену и diagnostics неподдерживаемого проекта, затем описать операции в C#-документации и собрать `mdbook build docs`.
- [x] 6.4 Реализовать create/rename/delete конфигураций и платформ, копирование mappings, build flags и выбор замены активной конфигурации; проверить round-trip `.sln`/`.slnx`, последующий build args и UI-тест удаления активной конфигурации.

## 7. Файлы и папки проектов

- [x] 7.1 Реализовать create/add/rename/move/trash файлов и папок с учётом SDK globs и explicit includes; проверить .NET/Rust integration-тестами отсутствие дублирующих include, non-SDK fixture, обновление обоих проектов и физических путей.
- [x] 7.2 Поддержать виртуальные и linked файлы, перемещение между проектами и предварительный показ целевого physical path; проверить fixtures с различающимися logical/physical paths и GPUI-тест подтверждения cross-project move.
- [x] 7.3 Добавить context actions и диалоги файловых операций с collision/unsaved-buffer handling и корзиной Zed; проверить cancel, overwrite confirmation, restore из корзины, LSP rename и повторное открытие файла integration-тестами.
- [x] 7.4 Обновить C#-документацию с поведением globs, virtual/linked файлов, удаления и ограничений unsupported project types; проверить сценарии на тестовом SDK-style проекте и `mdbook build docs`.

## 8. Ссылки и NuGet-зависимости

- [x] 8.1 Реализовать add/remove project references и preflight графа зависимостей; проверить .NET-тестами добавление нескольких ссылок, удаление, запрет цикла без изменения файлов и последующий restore/reload.
- [x] 8.2 Реализовать NuGet search/versions/sources через NuGet.Protocol и объявленные/resolved версии через project/assets; проверить локальным test feed поиск, выбор версии, недоступный источник и sanitization credentials без зависимости тестов от публичной сети.
- [x] 8.3 Реализовать add/update/remove package и restore для одного или нескольких проектов с per-project результатами; проверить успешную установку выбранной версии, смешанный успех/ошибку и состояние файлов после сбоя restore.
- [x] 8.4 Добавить UI просмотра зависимостей, выбора проектов/package/version/source, progress и per-project errors; проверить GPUI/integration-тесты и задокументировать NuGet workflow, затем выполнить `mdbook build docs`.

## 9. Сборка, запуск и отладка

- [x] 9.1 Реализовать определение runnable projects, выбор startup project/configuration/platform/TFM и их persistence; проверить библиотеку без entry point, multi-targeted console project и восстановление выбора после reopen через `cargo test -p solution` и .NET model tests.
- [x] 9.2 Генерировать структурированные build tasks для решения/проекта с выбранной целью и выводом Zed; проверить точные аргументы без shell injection, успешную сборку и compiler failure через task integration-тесты на fixture.
- [x] 9.3 Реализовать Run как build-completion chain и `dotnet run --no-build`, с явной обработкой повторного запуска; проверить, что failed/cancelled build не запускает старый binary, success запускает выбранную цель, а вывод операций не смешивается.
- [x] 9.4 Сформировать DebugScenario через dotnet locator и netcoredbg с актуальным TargetPath и пользовательскими DAP settings; проверить unit/integration-тестами configuration/platform/TFM, failed build без debug session и реальный breakpoint на console fixture.
- [x] 9.5 Добавить toolbar/context actions Build/Run/Debug/Stop, выбор цели и состояния активных операций; проверить GPUI-тесты и ручной сценарий build → run → stop → debug → stop, затем задокументировать его и выполнить `mdbook build docs`.

## 10. Сквозная проверка

- [x] 10.1 Выполнить `dotnet test crates/solution/backend/Zed.SolutionService.Tests`, `cargo test -p solution -p solution_explorer -p languages -p project -p dap_adapters`, `./script/clippy` и `mdbook build docs`; зафиксировать результаты и устранить все ошибки, относящиеся к изменению.
- [x] 10.2 Прогнать acceptance-сценарии всех трёх specs на реальных `.sln` и `.slnx` fixtures: discovery, navigation, external reload, project/file/reference/package/config mutations, conflict handling, build/run/debug; проверить фактическое состояние файлов после каждого сценария.
- [x] 10.3 Прогнать CI matrix Windows/macOS/Linux для backend и built-in C# compatibility, включая установленное внешнее расширение и untrusted/SSH states; проверить отсутствие OS-specific path, encoding и process-shutdown ошибок.
- [x] 10.4 Проверить `openspec validate add-roslyn-solution-explorer --strict`, `git status --short` и отсутствие созданных сборками/тестами ненужных файлов в репозитории; удалить только артефакты своих запусков и повторно проверить чистый итоговый diff.

## 11. Исправления нового ревью и представления дерева

- [x] 11.1 Выполнять полный preflight create/rename/move/delete до любой физической записи: сохранять исходный target/name, проверять generation, fingerprints, capabilities, имя и все canonical physical paths; добавить regression-тесты traversal и unsupported node без изменений на диске.
- [x] 11.2 Подключить production single-writer координацию физических операций и include/solution edits, настоящий trash/restore через `Project`, compensation при ошибке backend и покомандный результат; проверить injected failure и отсутствие конкуренции reload/restore/mutations.
- [x] 11.3 Применять solution-to-project configuration/platform mappings в модели TargetPath и фактических Build/Run/Debug аргументах; проверить отличающийся project mapping на реальном `.sln`.
- [x] 11.4 Привязать Stop к конкретной terminal task или целой debug session, отслеживать естественное завершение и не затрагивать чужую вкладку/поток; проверить build/run/debug lifecycle.
- [x] 11.5 Повторно инициализировать Roslyn coordination при появлении первого `.cs` после worktree changes, не допуская параллельных повторных запусков.
- [x] 11.6 Отображать папки перед файлами с детерминированной алфавитной сортировкой внутри групп, не меняя stable `SolutionNodeId`; использовать стандартные file/semantic icons Zed и проверить presentation-order GPUI-тестами.
- [x] 11.7 Исключать фактические `bin`/`obj` build outputs и generated/cache-файлы из модели, включая multi-TFM layouts, не скрывая значимые пользовательские/linked/content файлы; добавить backend fixture с DLL/PDB/generated `.cs` и обычными документами.
- [x] 11.8 Обновить C#-документацию и прогнать .NET/Rust regression-тесты, `cargo fmt --all -- --check`, targeted `./script/clippy`, реальные backend/Roslyn smoke и финальный `openspec validate --strict` с проверкой `git status --short`.
