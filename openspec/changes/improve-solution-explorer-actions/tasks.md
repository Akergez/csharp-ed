# Tasks

## 1. Ошибки без потери дерева

- [x] 1.1 До изменения исходников добавить в начало `README.md` обязательные строки `> [!IMPORTANT]` и `> Remove this line to confirm you've reviewed this PR before submitting.`, если их ещё нет; проверить первые две строки через `git diff -- README.md` и не удалять их на следующих этапах.
- [x] 1.2 В `crates/solution_explorer/src/panel.rs` добавить центральный `report_operation_error`: sanitизированные подробности писать через `log::error!`, показывать `MessageNotification` с error icon и Open Log через `workspace::OpenLog`; перевести `OperationFailed`, NuGet search и существующие безмолвные failure paths на helper и проверить GPUI-тестами наличие notification ID, краткой причины и действия Open Log.
- [x] 1.3 Удалить `show_log`, полноэкранный `operation_log` и связанную ветку рендера, не затрагивая fatal load state с Retry; добавить регрессионные GPUI-тесты, что после backend/mutation/run error rows, selection и expansion сохраняются, повторное действие доступно, а `cargo test -p solution_explorer` проходит.

## 2. Явная цель и жизненный цикл Build/Run

- [x] 2.1 Ввести `OperationTarget` и resolved target с generation, solution/project path, effective configuration/platform/TFM и launch arguments; убрать fallback project-действий на selected/first project, требовать startup для solution Run/Debug и явный TFM при неоднозначности; проверить unit-тестами solution Build, project Build, отсутствие startup, non-runnable project, multi-TFM и trusted-workspace preflight.
- [x] 2.2 Заменить разрозненные task/debug поля единой активной launch-операцией с монотонным operation ID, фазой и владельцем; ограничить панель одной launch-операцией, реализовать Stop по точному `TaskId`/session и очистку при естественном завершении; проверить GPUI/unit-тестами повторный запуск, Stop после завершения, stale callback и отсутствие влияния на чужую задачу/session.
- [x] 2.3 Перевести Build и двухэтапный Run на `schedule_resolved_task_with_completion`: запускать `dotnet run --no-build` только после `ScheduledTaskResult::Success`, явно обрабатывать resolve/spawn/failure/cancelled и сохранять compiler output в task terminal; проверить fake terminal provider тестами exact args, Build решения/проекта, успешный Run, запрет Run после failed/cancelled build и `cargo test -p solution_explorer`.

## 3. Рабочая отладка

- [x] 3.1 Формировать `DebugScenario` с `locator_name: Some("dotnet")`, убрать предвычисленный `program` из overlay config и сохранить args/cwd/netcoredbg settings; добавить unit-тесты effective configuration/platform/TFM и отсутствия override у locator, затем выполнить `cargo test -p solution_explorer` и `cargo test -p project dotnet`.
- [x] 3.2 Связать созданную debug session с активной операцией, обрабатывать отсутствие adapter/debug provider, shutdown, failed build и Stop целой session без затрагивания других sessions; проверить fake/session-тестами очистку состояния, запрет запуска после failed build и повторный Debug после ошибки.

## 4. Контекстные действия и документация

- [x] 4.1 Добавить отдельный `ContextAction`, project-level Build/Run/Debug и solution-level меню на названии решения; показывать Run/Debug только для применимых целей, Stop только у владельца активной операции, удалить Build/Run/Debug/Stop/Log из постоянного toolbar без добавления корневой строки; проверить GPUI-тестами состав меню, привязку к правому NodeId, сохранение New/Add/Folder/Cancel/Undo и `cargo test -p solution_explorer`.
- [x] 4.2 Обновить раздел Solution Explorer в `docs/src/languages/csharp.md`: контекстные entry points и цели, одна активная launch-операция, failed build semantics, Debug через актуальный TargetPath, Stop и уведомления с Open Log; выполнить `cd docs && npx prettier --write src/languages/csharp.md`, `cd docs && npx prettier --check src/languages/csharp.md` и `mdbook build docs`.

## 5. Сквозная проверка

- [x] 5.1 Выполнить `cargo fmt --all -- --check`, `cargo test -p solution_explorer`, `cargo test -p project dotnet` и targeted `./script/clippy`; устранить ошибки, относящиеся к изменению, и повторить команды до успешного результата.
- [ ] 5.2 На реальном local trusted console solution проверить контекстные Build решения и проекта, compiler failure с сохранённым деревом и Open Log, Run после успешной сборки, отсутствие Run после failed build, Run → Stop, Debug с breakpoint и фактическим TargetPath, Debug → Stop и повторный запуск после ошибки; зафиксировать результат каждого сценария и не отмечать задачу при пропущенной отладке.
- [ ] 5.3 Выполнить `openspec validate improve-solution-explorer-actions --strict`, проверить `git status --short`, удалить только ненужные артефакты собственных тестов/сборок и убедиться, что обязательные строки README сохранены, а чужие изменения не затронуты.
