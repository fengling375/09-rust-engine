//! Pure-Rust 3D viewport Transform Gizmo projection, axis hit-testing, and
//! screen-to-world drag translation for `editor_gpui`.
//!
//! Zero external dependencies: all math uses plain `f32` `std` operations.
//!
//! Camera convention matches `plugin_render`:
//! - vertical FOV = 48 deg, near = 0.1, far = 100.0
//! - right-handed view (`look_to`):
//!   - forward = normalize([sin(yaw)*cos(pitch), sin(pitch), -cos(yaw)*cos(pitch)])
//!   - right   = normalize(cross(forward, [0, 1, 0]))
//!   - up      = cross(right, forward)

const FOV_Y_RADIANS: f32 = 48.0_f32.to_radians();
const NEAR_CLIP_Z: f32 = 0.05;
const HIT_THRESHOLD_UV: f32 = 0.045;
const DRAG_CLAMP: f32 = 25.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GizmoAxis {
    None,
    X,
    Y,
    Z,
}

impl GizmoAxis {
    pub fn label(self) -> &'static str {
        match self {
            GizmoAxis::None => "None",
            GizmoAxis::X => "X",
            GizmoAxis::Y => "Y",
            GizmoAxis::Z => "Z",
        }
    }

    #[allow(dead_code)]
    pub fn to_u32(self) -> u32 {
        match self {
            GizmoAxis::None => 0,
            GizmoAxis::X => 1,
            GizmoAxis::Y => 2,
            GizmoAxis::Z => 3,
        }
    }

    pub fn unit_vec(self) -> [f32; 3] {
        match self {
            GizmoAxis::None => [0.0, 0.0, 0.0],
            GizmoAxis::X => [1.0, 0.0, 0.0],
            GizmoAxis::Y => [0.0, 1.0, 0.0],
            GizmoAxis::Z => [0.0, 0.0, 1.0],
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GizmoDragState {
    pub active_axis: GizmoAxis,
    pub dragging: bool,
    pub drag_start_uv: [f32; 2],
    pub start_translation: [f32; 3],
}

impl Default for GizmoDragState {
    fn default() -> Self {
        Self {
            active_axis: GizmoAxis::None,
            dragging: false,
            drag_start_uv: [0.0, 0.0],
            start_translation: [0.0, 0.0, 0.0],
        }
    }
}

#[inline]
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = dot3(v, v).sqrt();
    if len <= 1e-8 {
        [0.0, 0.0, 0.0]
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

/// Camera basis: (forward, right, up) in world space.
fn camera_basis(yaw: f32, pitch: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let forward = normalize3([
        yaw.sin() * pitch.cos(),
        pitch.sin(),
        -yaw.cos() * pitch.cos(),
    ]);
    let right = normalize3(cross3(forward, [0.0, 1.0, 0.0]));
    let up = cross3(right, forward);
    (forward, right, up)
}

/// Project a world-space point to viewport UV in `[0, 1]`.
///
/// Returns `None` if the point is behind the camera (`vz <= 0.05`).
pub fn project_world_to_uv(
    world_pos: [f32; 3],
    cam_pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    aspect: f32,
) -> Option<[f32; 2]> {
    let (forward, right, up) = camera_basis(yaw, pitch);
    let d = sub3(world_pos, cam_pos);
    let vx = dot3(d, right);
    let vy = dot3(d, up);
    let vz = dot3(d, forward);
    if vz <= NEAR_CLIP_Z {
        return None;
    }
    let tan_half = (FOV_Y_RADIANS * 0.5).tan();
    let aspect = aspect.max(0.01);
    let ndc_x = vx / (vz * tan_half * aspect);
    let ndc_y = vy / (vz * tan_half);
    let u = ndc_x * 0.5 + 0.5;
    let v = 0.5 - ndc_y * 0.5;
    Some([u, v])
}

/// Squared distance from 2D point `p` to segment `a`-`b`.
fn point_to_segment_dist_sq(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let ab_sq = abx * abx + aby * aby;
    let apx = p[0] - a[0];
    let apy = p[1] - a[1];
    let t = if ab_sq > 1e-12 {
        ((apx * abx + apy * aby) / ab_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = a[0] + abx * t;
    let cy = a[1] + aby * t;
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    dx * dx + dy * dy
}

/// Hit-test the 3 gizmo axis handles at `click_uv`.
///
/// Projects `origin` and `origin + axis * axis_len` for X/Y/Z, then picks the
/// axis whose projected 2D segment is closest to `click_uv`. Returns
/// `GizmoAxis::None` if no axis is within `0.045` UV units.
pub fn hit_test_gizmo_axis(
    click_uv: [f32; 2],
    origin: [f32; 3],
    cam_pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    aspect: f32,
    axis_len: f32,
) -> GizmoAxis {
    let Some(origin_uv) = project_world_to_uv(origin, cam_pos, yaw, pitch, aspect) else {
        return GizmoAxis::None;
    };

    let axes = [GizmoAxis::X, GizmoAxis::Y, GizmoAxis::Z];
    let mut best_axis = GizmoAxis::None;
    let mut best_dist_sq = HIT_THRESHOLD_UV * HIT_THRESHOLD_UV;

    for axis in axes {
        let u = axis.unit_vec();
        let tip = add3(origin, [u[0] * axis_len, u[1] * axis_len, u[2] * axis_len]);
        let Some(tip_uv) = project_world_to_uv(tip, cam_pos, yaw, pitch, aspect) else {
            continue;
        };
        let dist_sq = point_to_segment_dist_sq(click_uv, origin_uv, tip_uv);
        if dist_sq <= best_dist_sq {
            best_dist_sq = dist_sq;
            best_axis = axis;
        }
    }

    best_axis
}

/// Convert a UV drag into a translation delta along `axis`.
///
/// Projects `start_translation` and `start_translation + unit(axis)` to UV,
/// then solves for the world-space delta along the axis whose projected motion
/// matches the screen delta `cur_uv - start_uv`. Clamped to `[-25, 25]`.
pub fn compute_drag_translation(
    axis: GizmoAxis,
    start_uv: [f32; 2],
    cur_uv: [f32; 2],
    start_translation: [f32; 3],
    cam_pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    aspect: f32,
) -> [f32; 3] {
    let unit = axis.unit_vec();
    let (Some(p0), Some(p1)) = (
        project_world_to_uv(start_translation, cam_pos, yaw, pitch, aspect),
        project_world_to_uv(
            add3(start_translation, unit),
            cam_pos,
            yaw,
            pitch,
            aspect,
        ),
    ) else {
        return start_translation;
    };

    let axis_uv = [p1[0] - p0[0], p1[1] - p0[1]];
    let len_sq = axis_uv[0] * axis_uv[0] + axis_uv[1] * axis_uv[1];
    if len_sq < 1e-6 {
        return start_translation;
    }

    let world_delta = (((cur_uv[0] - start_uv[0]) * axis_uv[0]
        + (cur_uv[1] - start_uv[1]) * axis_uv[1])
        / len_sq)
        .clamp(-DRAG_CLAMP, DRAG_CLAMP);

    add3(
        start_translation,
        [unit[0] * world_delta, unit[1] * world_delta, unit[2] * world_delta],
    )
}

/// Convert a UV drag into a rotation delta (degrees) around `axis`.
pub fn compute_drag_rotation_deg(
    axis: GizmoAxis,
    start_uv: [f32; 2],
    cur_uv: [f32; 2],
    start_rotation_deg: [f32; 3],
) -> [f32; 3] {
    let delta_deg = ((cur_uv[0] - start_uv[0]) - (cur_uv[1] - start_uv[1])) * 180.0;
    let mut out = start_rotation_deg;
    match axis {
        GizmoAxis::X => out[0] += delta_deg,
        GizmoAxis::Y => out[1] += delta_deg,
        GizmoAxis::Z => out[2] += delta_deg,
        GizmoAxis::None => {}
    }
    out
}

/// Convert a UV drag into a positive scale along `axis`, clamped to `[0.05, 20.0]`.
pub fn compute_drag_scale(
    axis: GizmoAxis,
    start_uv: [f32; 2],
    cur_uv: [f32; 2],
    start_scale: [f32; 3],
) -> [f32; 3] {
    let factor = (1.0 + ((cur_uv[0] - start_uv[0]) - (cur_uv[1] - start_uv[1])) * 3.0).clamp(0.05, 20.0);
    let mut out = start_scale;
    match axis {
        GizmoAxis::X => out[0] = (start_scale[0] * factor).clamp(0.05, 20.0),
        GizmoAxis::Y => out[1] = (start_scale[1] * factor).clamp(0.05, 20.0),
        GizmoAxis::Z => out[2] = (start_scale[2] * factor).clamp(0.05, 20.0),
        GizmoAxis::None => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAM: [f32; 3] = [0.0, 2.0, 5.0];
    const YAW: f32 = 0.0;
    const PITCH: f32 = 0.0;
    const ASPECT: f32 = 16.0 / 9.0;

    #[test]
    fn projects_origin_near_center() {
        // A point directly in front of the camera along its forward axis
        // (yaw=0, pitch=0 -> forward = -Z) projects to the viewport center.
        let point = [0.0, 2.0, 0.0];
        let uv = project_world_to_uv(point, CAM, YAW, PITCH, ASPECT).expect("in front");
        assert!((uv[0] - 0.5).abs() < 1e-4, "u = {}", uv[0]);
        assert!((uv[1] - 0.5).abs() < 1e-4, "v = {}", uv[1]);

        // Behind the camera returns None.
        assert!(project_world_to_uv([0.0, 2.0, 10.0], CAM, YAW, PITCH, ASPECT).is_none());
    }

    #[test]
    fn hit_tests_x_y_z_axes() {
        let origin = [0.0, 2.0, 0.0];
        let axis_len = 1.0;

        for axis in [GizmoAxis::X, GizmoAxis::Y, GizmoAxis::Z] {
            let u = axis.unit_vec();
            let mid = [
                origin[0] + u[0] * axis_len * 0.5,
                origin[1] + u[1] * axis_len * 0.5,
                origin[2] + u[2] * axis_len * 0.5,
            ];
            let mid_uv = project_world_to_uv(mid, CAM, YAW, PITCH, ASPECT).expect("visible axis");
            let hit = hit_test_gizmo_axis(mid_uv, origin, CAM, YAW, PITCH, ASPECT, axis_len);
            assert_eq!(hit, axis, "midpoint of {:?} should hit {:?}", axis, axis);
        }

        // Far away from all gizmo handles -> None.
        let far_uv = [0.02, 0.98];
        assert_eq!(
            hit_test_gizmo_axis(far_uv, origin, CAM, YAW, PITCH, ASPECT, axis_len),
            GizmoAxis::None
        );
    }

    #[test]
    fn drag_along_x_and_y_moves_translation_accurately() {
        let start_translation = [0.0, 2.0, 0.0];
        let start_uv = project_world_to_uv(start_translation, CAM, YAW, PITCH, ASPECT).unwrap();

        // Drag along X: move one full projected X unit in screen space.
        let x_unit = [1.0, 0.0, 0.0];
        let x_uv = project_world_to_uv(
            [
                start_translation[0] + x_unit[0],
                start_translation[1] + x_unit[1],
                start_translation[2] + x_unit[2],
            ],
            CAM,
            YAW,
            PITCH,
            ASPECT,
        )
        .unwrap();
        let moved = compute_drag_translation(
            GizmoAxis::X,
            start_uv,
            x_uv,
            start_translation,
            CAM,
            YAW,
            PITCH,
            ASPECT,
        );
        assert!((moved[0] - 1.0).abs() < 1e-3, "x = {}", moved[0]);
        assert!((moved[1] - 2.0).abs() < 1e-4, "y = {}", moved[1]);
        assert!((moved[2] - 0.0).abs() < 1e-4, "z = {}", moved[2]);

        // Drag along Y: move one full projected Y unit in screen space.
        let y_unit = [0.0, 1.0, 0.0];
        let y_uv = project_world_to_uv(
            [
                start_translation[0] + y_unit[0],
                start_translation[1] + y_unit[1],
                start_translation[2] + y_unit[2],
            ],
            CAM,
            YAW,
            PITCH,
            ASPECT,
        )
        .unwrap();
        let moved_y = compute_drag_translation(
            GizmoAxis::Y,
            start_uv,
            y_uv,
            start_translation,
            CAM,
            YAW,
            PITCH,
            ASPECT,
        );
        assert!((moved_y[0] - 0.0).abs() < 1e-4, "x = {}", moved_y[0]);
        assert!((moved_y[1] - 3.0).abs() < 1e-3, "y = {}", moved_y[1]);
        assert!((moved_y[2] - 0.0).abs() < 1e-4, "z = {}", moved_y[2]);
    }

    #[test]
    fn drag_rotate_changes_euler_deg() {
        let rot = compute_drag_rotation_deg(GizmoAxis::Y, [0.5, 0.5], [0.75, 0.5], [0.0, 45.0, 0.0]);
        assert!((rot[1] - 90.0).abs() < 1e-3, "rot_y = {}", rot[1]);
        assert!((rot[0] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn drag_scale_clamps_minimum() {
        let grown = compute_drag_scale(GizmoAxis::X, [0.5, 0.5], [0.75, 0.5], [1.0, 1.0, 1.0]);
        assert!((grown[0] - 1.75).abs() < 1e-3, "sx = {}", grown[0]);
        let shrunk = compute_drag_scale(GizmoAxis::Z, [0.5, 0.5], [0.0, 1.0], [1.0, 1.0, 1.0]);
        assert!(shrunk[2] >= 0.05 && shrunk[2] <= 0.051, "sz = {}", shrunk[2]);
    }
}
