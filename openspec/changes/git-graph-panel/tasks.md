# Tasks

## 1. Настройки и регистрация панели

- [x] 1.1 До изменения исходников проверить, что первые две строки `README.md` — это `> [!IMPORTANT]` и `> Remove this line to confirm you've reviewed this PR before submitting.`, и добавить их, если их нет; проверить через `git diff -- README.md` и не удалять на следующих этапах.
- [x] 1.2 Добавить в `GitGraphSettingsContent` (`crates/settings_content/src/settings_content.rs`) поля `button`, `dock`, `default_height`, `default_width` и `starts_open`, заполнить дефолты в `assets/settings/default.json` (`dock: "bottom"`, `button: true`, `starts_open: false`) и расширить `GitGraphSettings` в `crates/git_ui/src/git_graph.rs`; проверить unit-тестом дефолты и `cargo check -p git_ui`.
- [x] 1.3 Реализовать для `GitGraph` `workspace::Panel` (persistent name, panel key, `position` из `git_graph.dock`, `position_is_valid` для `left`/`right`/`bottom`, `set_position` через `settings::update_settings_file`, `default_size`, `icon`, `icon_tooltip`, `toggle_action`, `starts_open`, `activation_priority`, `hide_button_setting`) и асинхронный `load`; зарегистрировать панель в `crates/zed/src/zed.rs::initialize_panels`; проверить тестом панели, что workspace содержит ровно одну панель Git Graph с позицией `bottom` по умолчанию, и `cargo check -p zed`.
- [x] 1.4 Обновить `docs/src/reference/all-settings.md` для новых полей `git_graph`; выполнить `cd docs && npx prettier --write src/reference/all-settings.md`, `cd docs && npx prettier --check src/reference/all-settings.md` и `mdbook build docs`.

## 2. Переключение репозитория и удаление вкладки

- [x] 2.1 Убрать из `GitGraph` `impl Item` и `impl workspace::SerializableItem`, удалить `register_serializable_item::<GitGraph>` и использование `persistence::GitGraphsDb`, заменить `ItemEvent::Edit` и `ItemNavHistory` на панельные аналоги; добавить тест, что workspace с сохранёнными вкладками Git Graph открывается без ошибки и вкладок не создаёт, затем выполнить `cargo test -p git_ui`.
- [x] 2.2 Сделать репозиторий и источник лога переключаемыми в существующей панели (сброс состояния графа, переподписка, перезагрузка данных) и добавить метод выбора коммита по sha; проверить тестами переключение репозитория и источника лога без создания второй панели и сохранение выбора коммита, затем выполнить `cargo test -p git_ui`.
- [x] 2.3 Заменить `open_or_reuse_graph` на открытие и фокус панели и перевести на него точки входа в `crates/git_ui/src/git_ui.rs`, `git_panel.rs`, `commit_context_menu.rs` и `commit_view.rs`, сохранив действия `git_graph::Open` и `git_graph::OpenAtCommit`; проверить тестами, что действие, «Show in Git Graph» и File History открывают панель и выбирают нужный репозиторий, источник лога и коммит, а без активного репозитория панель не открывается, затем выполнить `cargo test -p git_ui`.
- [ ] 2.4 Обновить тесты, завязанные на вкладку: `crates/project_panel/src/project_panel_tests.rs` и `crates/collab/tests/integration/git_tests.rs`; выполнить `cargo test -p project_panel` и `cargo test -p collab --features test-support --test collab_tests git_graph`.

## 3. Сквозная проверка

- [x] 3.1 Выполнить `cargo fmt --all -- --check`, `cargo test -p git_ui`, `cargo test -p project_panel` и targeted `./script/clippy -p git_ui`; устранить ошибки, относящиеся к изменению, и повторить команды до успешного результата.
- [ ] 3.2 На реальном локальном репозитории проверить: панель открывается снизу, перетаскивается между left/right/bottom и позиция сохраняется, кнопка статус-бара открывает и скрывает панель, `git_graph::Open`, «Show in Git Graph» и File History открывают панель и выбирают коммит, повторное открытие не создаёт вторую панель, вкладка Git Graph не появляется и не восстанавливается; зафиксировать результат каждого сценария и не отмечать задачу при пропущенной проверке.
- [x] 3.3 Выполнить `openspec validate git-graph-panel --strict`, проверить `git status --short`, удалить только ненужные артефакты собственных тестов/сборок и убедиться, что обязательные строки README сохранены, а чужие изменения не затронуты.
