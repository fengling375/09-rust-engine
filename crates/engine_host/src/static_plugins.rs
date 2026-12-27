//! Static plugin entry points for ADR-005 (`--features static-plugins`).
//! Links `plugin_logic`, `plugin_mock_audio`, and `plugin_render` as `rlib`s
//! with zero `libloading` / `FreeLibrary` overhead and zero duplicate C symbols.

use engine_render_sdk::RenderPluginVTable;
use engine_sdk::PluginVTable;

pub fn logic_vtable() -> PluginVTable {
    plugin_logic::static_vtable()
}

pub fn physics_vtable() -> PluginVTable {
    plugin_physics::static_vtable()
}

pub fn input_vtable() -> PluginVTable {
    plugin_input::static_vtable()
}

pub fn runtime_ui_vtable() -> PluginVTable {
    plugin_runtime_ui::static_vtable()
}

pub fn navmesh_vtable() -> PluginVTable {
    plugin_navmesh::static_vtable()
}

pub fn behavior_graph_vtable() -> PluginVTable {
    plugin_behavior_graph::static_vtable()
}

pub fn netcode_vtable() -> PluginVTable {
    plugin_netcode::static_vtable()
}

pub fn mock_audio_vtable() -> PluginVTable {
    plugin_mock_audio::static_vtable()
}

pub fn spatial_audio_vtable() -> PluginVTable {
    plugin_spatial_audio::static_vtable()
}

pub fn render_vtable() -> RenderPluginVTable {
    plugin_render::static_render_vtable()
}
