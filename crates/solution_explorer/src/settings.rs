use gpui::{App, Pixels};
use settings::{DockSide, IntoGpui, RegisterSetting, Settings};

#[derive(Debug, Clone, Copy, PartialEq, RegisterSetting)]
pub struct SolutionExplorerSettings {
    pub button: bool,
    pub default_width: Pixels,
    pub dock: DockSide,
    pub starts_open: bool,
    pub auto_reveal_entries: bool,
    pub show_error_diagnostics: bool,
    pub show_restore_status: bool,
    pub show_project_references: bool,
    pub show_package_references: bool,
}

impl Settings for SolutionExplorerSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let panel = content
            .solution_explorer
            .as_ref()
            .expect("solution_explorer settings must have defaults");

        Self {
            button: panel.button.unwrap(),
            default_width: panel.default_width.unwrap().into_gpui(),
            dock: panel.dock.unwrap(),
            starts_open: panel.starts_open.unwrap(),
            auto_reveal_entries: panel.auto_reveal_entries.unwrap(),
            show_error_diagnostics: panel.show_error_diagnostics.unwrap(),
            show_restore_status: panel.show_restore_status.unwrap(),
            show_project_references: panel.show_project_references.unwrap(),
            show_package_references: panel.show_package_references.unwrap(),
        }
    }
}

/// Convenience accessor so the panel does not import `Settings` everywhere.
pub fn settings(cx: &App) -> SolutionExplorerSettings {
    *SolutionExplorerSettings::get_global(cx)
}
