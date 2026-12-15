//! Events flowing from the platform layer and modules to the app.

use crate::hotkey::HotkeyAction;
use crate::module::ModuleId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// A registered global hotkey was pressed.
    Hotkey(HotkeyAction),
    /// Monitors were added, removed or rearranged.
    DisplayChanged,
    /// Another `Deskmate.exe` was started; bring this one to the front.
    SecondInstance,
    /// Show a short notification to the user.
    Notify { title: String, body: String },
    /// A module failed and stopped itself.
    ModuleFailed { module: ModuleId, error: String },
}
