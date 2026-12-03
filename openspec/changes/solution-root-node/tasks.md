# Tasks

## 1. Корневой узел решения в дереве

- [x] 1.1 До изменения исходников проверить, что первые две строки `README.md` — это `> [!IMPORTANT]` и `> Remove this line to confirm you've reviewed this PR before submitting.`, и добавить их, если их нет; проверить через `git diff -- README.md` и не удалять на следующих этапах.
- [x] 1.2 В `crates/solution_explorer/src/panel.rs` ввести зарезервированный `NodeId` корня решения и добавить корневую строку в `visible_rows` с `depth` 0, сдвигом существующих корней на `depth` 1, `name` из `snapshot.name`, `physical_path` из `snapshot.solution_path` и `has_children` по `RowFilter`; добавить unit-тесты на первую строку, глубину +1, скрытие потомков при свёрнутом корне и решение без узлов, затем выполнить `cargo test -p solution_explorer`.
- [x] 1.3 Сделать корень развёрнутым по умолчанию и сохраняемым: добавлять id корня в `expanded` при `select_solution`, освободить зарезервированный id от `prune_panel_state` для `expanded` и `selected`, раскрывать корень в `reveal_active_file`; проверить unit-тестами развёрнутый корень по умолчанию, сохранение свёрнутого состояния после rebuild, неприкосновенность выделения корня и видимость раскрываемого файла, затем выполнить `cargo test -p solution_explorer`.
- [x] 1.4 Начать считать `NodeKind::Solution` контейнером в `row_indicators` и `render_row` (шеврон и иконка из индикаторов папки по родительской директории файла решения); проверить GPUI-тестом, что корневая строка рендерится с индикатором раскрытия и переключается кликом, затем выполнить `cargo test -p solution_explorer`.

## 2. Контекстное меню корня и заголовок

- [x] 2.1 Добавить в `open_context_menu` ветку зарезервированного id корня: меню из `launch_context_actions` с `OperationTarget::Solution`, подписью `Build solution` для сборки решения, без `FormAction` и без пункта `Delete`; проверить unit/GPUI-тестами состав меню (нет мутирующих действий, есть `Build solution`, Run/Debug только при назначенном startup project, Stop только при активной операции решения) и `cargo test -p solution_explorer`.
- [x] 2.2 Удалить обработчик правого клика по названию решения в заголовке и текущий `open_solution_context_menu`, оставив в заголовке имя решения и состояние загрузки; добавить GPUI-тест, что правый клик по названию в заголовке не открывает меню решения, и убедиться, что `cargo test -p solution_explorer` проходит.
- [x] 2.3 Обновить раздел Solution Explorer в `docs/src/languages/csharp.md`: корневая строка решения, контекстное меню на ней с `Build solution`, отсутствие меню решения в заголовке; выполнить `cd docs && npx prettier --write src/languages/csharp.md`, `cd docs && npx prettier --check src/languages/csharp.md` и `mdbook build docs`.

## 3. Сквозная проверка

- [x] 3.1 Выполнить `cargo fmt --all -- --check`, `cargo test -p solution_explorer` и targeted `./script/clippy -p solution_explorer`; устранить ошибки, относящиеся к изменению, и повторить команды до успешного результата.
- [ ] 3.2 На реальном local trusted console solution проверить корневую строку решения, её сворачивание и раскрытие, `Build solution` из контекстного меню корня, Run/Debug для startup project, Stop у решения и отсутствие контекстного меню решения в заголовке; зафиксировать результат каждого сценария и не отмечать задачу при пропущенной проверке.
- [x] 3.3 Выполнить `openspec validate solution-root-node --strict`, проверить `git status --short`, удалить только ненужные артефакты собственных тестов/сборок и убедиться, что обязательные строки README сохранены, а чужие изменения не затронуты.
