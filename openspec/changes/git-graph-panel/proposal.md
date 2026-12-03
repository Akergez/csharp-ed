# Proposal

## Why

Git Graph открывается отдельной вкладкой редактора, хотя это справочный инструмент навигации по истории, а не документ: вкладка занимает место в pane, теряется при закрытии, плодится по репозиториям и источникам лога и не имеет привычного для Zed способа жить рядом с редактором. Пользователю нужен Git Graph как обычная док-панель (по умолчанию снизу) с кнопкой в статус-баре, перемещаемая настройкой и перетаскиванием.

## What Changes

- Git Graph становится док-панелью workspace: одна панель на workspace, по умолчанию в нижнем доке; позиция задаётся настройкой `git_graph.dock` и меняется перетаскиванием между `left`, `right` и `bottom`, как у остальных панелей Zed.
- Вкладка Git Graph удаляется: `GitGraph` перестаёт быть `Item` и `SerializableItem`, а сохранённые вкладки Git Graph из прошлых сессий больше не восстанавливаются.
- Кнопка в статус-баре открывает и скрывает панель; её видимость управляется настройкой `git_graph.button`.
- Все точки входа (`git_graph::Open`, `git_graph::OpenAtCommit`, File History, «Show in Git Graph» из контекстного меню коммита и тулбара CommitView, кнопка в Git panel) открывают или фокусируют панель и переключают её на нужный репозиторий и источник лога, выбирая коммит при необходимости.
- Панель переключает репозиторий и источник лога на месте, сохраняя поиск, выбор коммита, панель изменённых файлов и контекстные меню.
- **BREAKING**: настройка `git_graph` дополняется полями `button`, `dock`, `default_height` и `starts_open`; ранее сохранённые вкладки Git Graph перестают восстанавливаться.

## Capabilities

### New Capabilities

- `git-graph-panel`: размещение, позиционирование, кнопка и точки входа Git Graph как док-панели workspace.

### Modified Capabilities

Нет. В `openspec/specs/` пока нет заархивированных спецификаций; изменение не меняет требования `git-diff-file-navigation` и `commit-local-comparison` из находящегося в работе изменения `improve-git-view-file-navigation`.

## Impact

- `crates/git_ui/src/git_graph.rs`: `GitGraph` перестаёт быть вкладкой, получает `Panel`, переключение репозитория и источника лога, регистрацию действий; персистентность вкладок (`persistence::GitGraphsDb`) перестаёт использоваться.
- `crates/git_ui/src/git_ui.rs`, `git_panel.rs`, `commit_context_menu.rs`, `commit_view.rs`: точки входа переводятся на открытие панели.
- `crates/settings_content/src/settings_content.rs`, `assets/settings/default.json`, `docs/src/reference/all-settings.md`: новые поля `git_graph`.
- `crates/zed/src/zed.rs`: регистрация панели в `initialize_panels`.
- Тесты, завязанные на вкладку: `crates/git_ui` (модули `git_graph` и `git_panel`), `crates/project_panel/src/project_panel_tests.rs`, `crates/collab/tests/integration/git_tests.rs`.
