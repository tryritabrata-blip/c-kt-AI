//! Studio UI panels (chat-first shell, dock tabs, projects launcher).

mod bom;
mod canvas;
pub mod chat;
mod chrome;
pub mod cloud;
pub use cloud::CloudAuth;
mod command_palette;
mod console;
mod design_manager;
mod export_modal;
pub mod header;
mod inspector;
mod layout;
mod messages;
pub mod nav;
mod place_panel;
pub use place_panel::PlaceScope;
pub(crate) use place_panel::{AddMpnEvent, DsvireEvent};
mod projects;
pub(crate) use projects::CompanionSyncEvent;
pub(crate) mod realtime;
mod settings;
pub use settings::SettingsSection;
mod shortcuts;
pub mod stub;
mod viewer3d;
