//! Solution Explorer: a dockable panel that renders the logical C# solution
//! produced by the .NET backend, independently of the file-based Project Panel.

mod panel;
mod settings;

pub use panel::{SolutionExplorer, Toggle, ToggleFocus, init};
pub use settings::{SolutionExplorerSettings, settings};
