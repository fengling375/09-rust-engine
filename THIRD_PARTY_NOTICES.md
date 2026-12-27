# Third-Party Notices & License Scope

## 1. Project Original Work

All original source code, WGSL shaders, scripts, documentation, and assets authored for `09-rust-engine` are licensed under the **MIT + NO CLAUDE License (MITNC-1.0)** (`LicenseRef-MITNC-1.0`), found in [`LICENSE`](LICENSE).

> Note: Because MITNC-1.0 excludes a named party (Anthropic, PBC and its affiliates/models/crawlers), it is a **source-available** license rather than an OSI-approved open-source license.

## 2. Vendored / Patched Third-Party Components

The following directories contain modified upstream third-party source code and **remain governed exclusively by their original upstream licenses** (MITNC-1.0 does not override or relicense upstream works):

| Path | Upstream Project | Copyright / Maintainer | License |
| :--- | :--- | :--- | :--- |
| `editor/patches/gpui/` | GPUI (`0.3.0`) | Zed Industries, Inc. | Apache License 2.0 (see `editor/patches/gpui/LICENSE-APACHE`) |
| `editor/patches/gpui_renderer_d3d11/` | GPUI D3D11 Renderer (`0.3.0`) | Zed Industries, Inc. | Apache License 2.0 |

## 3. External Cargo Dependencies (Not Vendored)

External dependencies declared in `Cargo.toml` and `editor/Cargo.toml` are fetched from crates.io and governed by their own upstream licenses, including:

- `bevy_ecs`, `bevy_tasks`, `bevy_reflect` — MIT OR Apache-2.0
- `wgpu`, `wgpu-hal` — MIT OR Apache-2.0
- `glam`, `bytemuck`, `serde`, `serde_json`, `ron`, `slotmap`, `libloading`, `pollster`, `windows` — MIT OR Apache-2.0 (or Zlib/MIT/Apache-2.0 for `bytemuck`/`slotmap`)
- `rapier3d` — Apache-2.0
- `cpal` — Apache-2.0
- `gpui-component` — Apache-2.0
