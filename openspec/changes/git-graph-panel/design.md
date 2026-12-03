# Design

## Context

`crates/git_ui/src/git_graph.rs` реализует `GitGraph` как элемент вкладки: `impl Item`, `impl workspace::SerializableItem` с `persistence::GitGraphsDb`, регистрация через `workspace::register_serializable_item::<GitGraph>` в `git_graph::init`. Репозиторий и источник лога фиксируются в конструкторе (`repo_id`, `log_source`), а `open_or_reuse_graph` ищет существующую вкладку через `workspace.items_of_type::<GitGraph>()` и открывает новую через `add_item_to_active_pane`.

Точки входа: действия `git_graph::Open` и `git_graph::OpenAtCommit`, `git::FileHistory` (через `resolve_file_history_target` и `resolve_file_history_target_from_project_path`), кнопка «Open Git Graph» в Git panel, пункт «Show in Git Graph» в контекстном меню коммита и кнопка тулбара CommitView.

Паттерн док-панелей в репозитории: `impl workspace::Panel` с `persistent_name`, `panel_key`, `position` из настроек, `position_is_valid`, `set_position` через `settings::update_settings_file`, `default_size`, `icon`, `icon_tooltip`, `toggle_action`, `starts_open`, `activation_priority`, `hide_button_setting`, асинхронный `load(workspace, cx)` и регистрация в `crates/zed/src/zed.rs::initialize_panels` через `workspace.add_panel`. Настройки `git_graph` уже существуют (`GitGraphSettingsContent.date_style`, `GitGraphSettings` в `git_graph.rs`), но панельных полей не содержат.

See proposal.md — Why.

## Goals / Non-Goals

**Goals:**

- Git Graph живёт как обычная док-панель: одна на workspace, по умолчанию снизу, перемещается настройкой и перетаскиванием, имеет кнопку в статус-баре.
- Все существующие точки входа продолжают работать, открывая и фокусируя панель.
- Вкладка и её персистентность удаляются без поломки восстановления сессий.

**Non-Goals:**

- Содержимое графа, поиск, панель изменённых файлов, контекстные меню и custom Git command tasks не переписываются.
- Требования `git-diff-file-navigation` и `commit-local-comparison` из `improve-git-view-file-navigation` не меняются.
- Перенос панели в другие приложения, изменение протокола git или модели данных не планируются.

## Decisions

### 1. `GitGraph` становится панелью, а не обёрткой над вкладкой

`GitGraph` получает `impl workspace::Panel` и теряет `impl Item` и `impl workspace::SerializableItem`; `register_serializable_item::<GitGraph>` удаляется. Альтернатива с панелью-обёрткой, владеющей внутренним элементом графа, отклонена: она сохраняет item-семантику (фокус, `ItemEvent`, навигация), которую панель не использует.

`ItemEvent::Edit` и `ItemNavHistory` в графе больше не нужны; их вызовы удаляются или заменяются на `cx.notify()`.

### 2. Переключение репозитория и источника лога на месте

Поля `repo_id` и `log_source` перестают быть финальными: панель получает метод переключения, который сбрасывает состояние графа (`invalidate_state`), переподписывается на репозиторий и перезагружает данные. Альтернатива с пересозданием `GitGraph` при смене репозитория отклонена: панель — единственный экземпляр, и пересоздание ломает фокус и размеры.

Панель работает с активным репозиторием workspace по умолчанию и запоминает явно запрошенный источник лога (например, File History для файла), пока пользователь не переключит его обратно.

### 3. Регистрация и позиционирование

Панель регистрируется в `initialize_panels` (`crates/zed/src/zed.rs`) через `GitGraph::load` и `workspace.add_panel`, как остальные панели. `position` читается из `git_graph.dock` (по умолчанию `bottom`), `position_is_valid` разрешает все три дока, `set_position` пишет настройку через `settings::update_settings_file`. `default_size` использует `git_graph.default_height` в нижнем доке и `default_width` в боковых.

`starts_open` по умолчанию `false`, чтобы панель не занимала место при старте; `button` по умолчанию `true`.

### 4. Открытие через панель вместо вкладки

`open_or_reuse_graph` заменяется функцией, которая находит панель через `workspace.panel::<GitGraph>()`, открывает её (`workspace.open_panel`/фокус), переключает репозиторий и источник лога и при необходимости выбирает коммит. Все вызовы в `git_ui.rs`, `git_panel.rs`, `commit_context_menu.rs` и `commit_view.rs` переводятся на неё. Действия `Open` и `OpenAtCommit` сохраняют имена и namespace, чтобы существующие keymap и документация не ломались.

### 5. Персистентность

Панель не использует `persistence::GitGraphsDb`. Состояние панели (выбранный репозиторий, источник лога, скрытые колонки) либо не сохраняется, либо сохраняется через KVP-ключ панели, как у GitPanel; минимальный вариант — не сохранять, чтобы не тащить item-специфичную схему. Записи `git_graphs` из прошлых сессий остаются в базе, но больше не читаются; удаление таблицы — отдельная задача, не входящая в это изменение.

Восстановление сессии не должно падать: после удаления `register_serializable_item::<GitGraph>` workspace должен корректно обрабатывать неизвестный вид элемента (проверяется тестом).

### 6. Тесты

Тесты, которые ищут `items_of_type::<GitGraph>()`, переводятся на панель: `crates/git_ui` (модули `git_graph`, `git_panel`), `crates/project_panel/src/project_panel_tests.rs`, `crates/collab/tests/integration/git_tests.rs`. Добавляются тесты на одну панель на workspace, переключение репозитория, отсутствие вкладки и открытие через точки входа.

## Risks / Trade-offs

- [Восстановление сессии падает на неизвестном виде элемента] → Удалить регистрацию serializable item и проверить тестом, что workspace открывается без ошибки; при необходимости очистить записи `git_graphs`.
- [Смена репозитория оставляет устаревшее состояние графа или подписки] → Переключение проходит через `invalidate_state` и переподписку; покрывается тестом на переключение.
- [Фокус и клавиатурная навигация графа ломаются без item-семантики] → Панель реализует `activation_focus_handle` на поиске, а действия `FocusSearch`, `ScrollUp`, `ScrollDown`, `ToggleChangedFilesView` остаются привязанными к key context панели.
- [Кнопка и позиция конфликтуют с существующими настройками `git_graph`] → Новые поля добавляются в тот же `GitGraphSettingsContent` с дефолтами в `assets/settings/default.json`; `date_style` не меняется.
- [Параллельная работа с `improve-git-view-file-navigation`] → Изменение не трогает навигатор изменённых файлов и сравнение с локальным состоянием; при совпадении правок приоритет у поведения панели.

## Migration Plan

Порядок: настройки и регистрация панели → переключение репозитория и удаление item-семантики → точки входа → тесты и документация. Откат — обычный revert; пользователям, у которых остались сохранённые вкладки Git Graph, они просто перестанут восстанавливаться. Значение `git_graph.dock` по умолчанию `bottom`, поэтому панель появляется снизу без ручной настройки.

## Open Questions

Нет.
