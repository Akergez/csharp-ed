# Design

## Context

См. `proposal.md` — Why и требования в `specs/solution-explorer` и `specs/csharp-project-launch`.

Текущая реализация сосредоточена в `crates/solution_explorer/src/panel.rs`. Build/Run используют прямой `Workspace::spawn_in_terminal`, Run вручную ждёт `ExitStatus`, а Debug создаёт `DebugScenario` с `locator_name: None` и заранее вычисленным `program`. Активная операция хранится в нескольких независимых полях, поэтому повторный запуск может перезаписать идентификатор предыдущей задачи.

`SolutionStoreEvent::OperationFailed`, ошибка NuGet search и неуспешная сборка перед Run выставляют `show_log = true`. Ветка рендера с этим флагом заменяет дерево внутренним `operation_log`. Часть ранних ошибок (`resolve_task`, отсутствующий workspace/terminal/debug provider, отсутствующий physical path) завершается без понятного сообщения.

В `Workspace` уже есть `schedule_resolved_task_with_completion`, `MessageNotification`, `NotificationId` и действие `OpenLog`. Dotnet locator в `crates/project/src/debugger/locators/dotnet.rs` после сборки запрашивает у MSBuild фактический `TargetPath`. Новые общие API и зависимости не нужны.

## Goals / Non-Goals

**Goals:**

- Не менять состав дерева и существующие mutations при переносе launch-действий.
- Иметь одну явную цель и одно согласованное состояние для каждой Build/Run/Debug-операции.
- Использовать существующие task completion, terminal stop, DAP shutdown и notifications вместо параллельной инфраструктуры.
- Сделать все ошибки действий видимыми, не разрушая состояние панели.

**Non-Goals:**

- Параллельный запуск нескольких приложений из одной панели, несколько startup projects и собственный process manager.
- Новая корневая строка решения, отдельный редактор логов или отдельный терминал Solution Explorer.
- Изменение общих task/debugger APIs, backend IPC и модели Roslyn, если для исправления достаточно существующих данных snapshot.
- Переработка остальных кнопок панели и операций NuGet/файлов, кроме перевода их ошибок на общий механизм уведомлений.

## Decisions

### 1. Контекстные меню без изменения иерархии

Удалить из постоянного toolbar только Build, Run, Debug, Stop и теперь неиспользуемый переключатель внутреннего Log. New/Add/Folder, Cancel текущей store-операции и Undo delete остаются без изменений.

Ввести отдельный внутренний `ContextAction`, который содержит либо существующий `FormAction`, либо launch-действие с явной целью. Не добавлять запуск в `FormAction`: он не является формой и требует другого набора данных.

Project-меню получает Build всегда при наличии physical project path, а Run/Debug — только для применимого launch target. Solution-меню открывается из названия активного решения в заголовке: Build адресован `.sln`/`.slnx`, Run/Debug — назначенному startup project. Отдельную корневую строку в дерево не добавлять.

Stop показывается только в меню цели, владеющей активной launch-операцией. Для solution-level Run/Debug это меню решения; для project-level операций — меню соответствующего проекта.

### 2. Явное разрешение цели до запуска

Использовать внутреннее представление цели `Solution` или `Project(NodeId)`. При выборе пункта меню один раз разрешить его против текущего snapshot и зафиксировать в операции:

- generation и стабильный project ID, если применимо;
- solution/project path и рабочую директорию;
- effective configuration/platform и выбранный target framework;
- launch target, аргументы и cwd для Run/Debug.

Project-действия не проходят через текущий `startup_project()` и потому не используют его fallback к выделенному или первому проекту. Для solution-level Run/Debug startup project обязателен; при его отсутствии показывается ошибка с предложением назначить startup project. Для multi-targeted проекта неоднозначный framework не выбирается молча: пользователь сначала выбирает TFM.

Build решения использует `snapshot.solution_path` и не передаёт project-specific TFM. Build проекта использует effective mapping из существующего launch/MSBuild snapshot. Отсутствие требуемого пути или runnable target — предметная ошибка, а не безмолвный return.

Перед запуском сохраняются текущие ограничения local/trusted workspace. Snapshot generation используется для диагностики устаревшего контекста; операция не переносится на другой узел после reload.

### 3. Build и Run через штатный task completion

Заменить прямой `spawn_in_terminal` для этих действий на `Workspace::schedule_resolved_task_with_completion` с `TaskSourceKind::UserInput` и структурированным `ResolvedTask`. Общий helper отвечает за resolve, scheduling и преобразование раннего сбоя в уведомление.

Build имеет один completion callback: Success завершает операцию успешно; Failure/SpawnFailed сообщает ошибку; Cancelled очищает состояние без запуска последующих этапов. Полный compiler output остаётся в terminal task Zed.

Run — та же последовательность из двух задач:

1. Запланировать `dotnet build` и сохранить его `TaskId` как активную фазу.
2. Только на `ScheduledTaskResult::Success` создать `dotnet run --no-build` с зафиксированными параметрами и заменить активный `TaskId` на ID run-задачи.
3. На Failure/SpawnFailed/Cancelled build не создавать run-задачу. Завершение run очищает состояние и сообщает только о неуспехе.

Callback получает монотонный operation ID и перед изменением панели проверяет, что операция всё ещё активна. Это исключает влияние позднего completion отменённой или заменённой операции на новую.

Альтернатива ручного ожидания `Task<Option<Result<ExitStatus>>>` отклонена: она дублирует scheduler, по-разному обрабатывает spawn errors и не даёт единого поведения с обычными задачами Zed.

### 4. Единое состояние активной launch-операции

Заменить разрозненные `active_terminal_task`, `debug_session`, `debug_subscription` и связанные label-флаги одной структурой активной launch-операции: operation ID, цель, вид, фаза Build/Run/Debug и текущий `TaskId` либо `Entity<Session>` с subscription.

В этой версии панель допускает одну активную launch-операцию. Новая Build/Run/Debug при активной операции отклоняется с уведомлением и предложением сначала остановить текущую. Это сознательно строже прежнего поведения, которое перезаписывало идентификаторы; параллельные запуски остаются доступны через обычные задачи Zed.

Stop использует `TerminalPanel::kill_task` для сохранённого `TaskId` либо `DapStore::shutdown_session` для сохранённой session. Отмена build-фазы Run не допускает последующий запуск благодаря operation ID и результату completion. Естественное завершение task/session очищает только совпадающую активную запись.

Cancel для `SolutionStore` mutations остаётся отдельным: он не должен случайно завершать приложение или debug session.

### 5. Debug через dotnet locator

`DebugScenario` продолжает использовать `netcoredbg` и существующий build template, но `BuildTaskDefinition::Template.locator_name` становится `Some("dotnet")`.

Из overlay config убрать предвычисленный `program`: locator возвращает `LaunchRequest.program` из `dotnet build -getProperty:TargetPath`, а старое значение могло бы перезаписать актуальный результат при merge. В overlay остаются программные аргументы, выбранный cwd, `stopAtEntry` и `justMyCode`.

Build template содержит те же effective configuration/platform/TFM, что и Run. Существующий DAP registry и адаптер продолжают применять пользовательские binary path/arguments/env. Отсутствие adapter/debug provider и ошибки создания session сообщаются через общий error helper; shutdown очищает активное состояние.

Альтернатива использования `LaunchTarget.output_path` отклонена: это вычисленное до сборки значение модели, тогда как locator повторно спрашивает фактический TargetPath у MSBuild и уже поддерживает нужную логику.

### 6. Центральные Workspace notifications вместо режима лога

Добавить в панель один `report_operation_error`, который:

1. Записывает полный sanitизированный контекст через `log::error!`.
2. Показывает `Workspace::show_notification` со стабильным `NotificationId` для Solution Explorer, error icon и кратким сообщением с названием операции.
3. Создаёт `MessageNotification` с primary action Open Log, который диспетчит `workspace::OpenLog` через `window`.

Одинаковый notification ID заменяет предыдущее уведомление панели вместо неограниченного накопления. Для task failure в журнал попадают label, цель и результат/exit status; полный compiler output доступен в связанной terminal task. Для backend/mutation errors сохраняется их существующая sanitization.

Все пути, которые сейчас выставляют `show_log`, а также ранние безмолвные failure paths переводятся на helper. `show_log`, полноэкранная ветка рендера и внутренний `operation_log` удаляются; информационные успешные статусы не требуют error notification.

При наличии snapshot тело панели всегда продолжает строиться из дерева, form или confirmation; ошибка операции не участвует в выборе body. Fatal load error без snapshot сохраняет существующий empty/error state с Retry и дополнительно использует тот же канал журнала.

### 7. Проверки на уровне поведения и реальных процессов

Чистые unit-тесты покрывают разрешение цели, exact build/run args, отсутствие `program` в debug overlay и наличие dotnet locator. GPUI-тесты покрывают состав меню, отсутствие старого toolbar, notification с Open Log и неизменность rows/selection/expansion после ошибки.

Task lifecycle тестируется с fake terminal provider и управляемыми completion results: success, compiler failure, spawn failure, cancellation, stale callback, natural completion и Stop по точному TaskId. Debug scenario проверяется совместно с существующими dotnet locator tests; shutdown/Stop проверяется на fake/session seam без завершения чужой session.

Обязательная acceptance-проверка на реальном console fixture: Build решения и проекта, failed Build, Run после успешного Build, запрет Run после failed Build, Debug с breakpoint и фактическим TargetPath, Stop для Run и Debug, затем повторный запуск после ошибки. Документация обновляется на контекстные entry points.

## Risks / Trade-offs

- [Completion старой задачи приходит после Stop или новой операции] → Сравнивать монотонный operation ID и текущую фазу перед любым изменением состояния или запуском следующей задачи.
- [Одна активная launch-операция ограничивает параллельную работу] → Явно сообщать об ограничении; не перезаписывать чужие идентификаторы. Расширение до per-target операций будет отдельным изменением.
- [Dotnet locator выполняет дополнительный MSBuild property evaluation] → Принять стоимость ради актуального TargetPath и переиспользования поддерживаемого locator, не дублировать его логику в панели.
- [Open Log не заменяет полный вывод компилятора] → Сохранять вывод в terminal task, а в общий журнал записывать точный статус и контекст; сообщение не должно обещать перенос всех compiler lines в Zed log.
- [Уведомление при частых повторных ошибках может мешать] → Использовать один стабильный notification ID и краткое сообщение, сохраняя подробности в журнале.
- [Контекст устарел после solution reload] → Зафиксировать generation и project ID, не переносить действие на совпадающий по имени узел и предложить повторить действие из нового меню.

## Migration Plan

Изменения локальны для UI и не меняют настройки, persistence, IPC или файлы решения. Сначала вводятся явная цель и lifecycle с регрессионными тестами, затем существующие меню подключаются к ним, после чего удаляются старые toolbar и log-view. Откат выполняется обычным revert без миграции данных; уже запущенные задачи и debug sessions остаются под управлением стандартных компонентов Zed.
