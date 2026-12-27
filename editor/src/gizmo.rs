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

/// Screen-space constant-size gizmo world length, matching `plugin_render`'s
/// `gizmo_scale = dist.clamp(1.2, 60.0) * 0.22` and local tip length `1.35`.
pub fn gizmo_world_length(origin: [f32; 3], cam_pos: [f32; 3]) -> f32 {
    let d = sub3(cam_pos, origin);
    let dist = dot3(d, d).sqrt().clamp(1.2, 60.0);
    dist * 0.22 * 1.35
}

/// Project a world axis direction (`+X`, `+Y`, `+Z`) into 2D screen UV direction
/// (unit-length in UV space, or `[0.0, 0.0]` if degenerate / pointing straight at camera).
pub fn project_axis_uv_delta(
    origin: [f32; 3],
    axis: GizmoAxis,
    cam_pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    aspect: f32,
) -> Option<[f32; 2]> {
    let unit = axis.unit_vec();
    let p0 = project_world_to_uv(origin, cam_pos, yaw, pitch, aspect)?;
    let p1 = project_world_to_uv(add3(origin, unit), cam_pos, yaw, pitch, aspect)?;
    Some([p1[0] - p0[0], p1[1] - p0[1]])
}

/// Orientation gizmo projection: returns `(axis, screen_dx, screen_dy, depth_z)`
/// for `+X`, `+Y`, `+Z` sorted back-to-front for drawing the corner viewport triad.
pub fn orientation_gizmo_axes(yaw: f32, pitch: f32) -> [(GizmoAxis, f32, f32, f32); 3] {
    let (forward, right, up) = camera_basis(yaw, pitch);
    let mut out = [
        GizmoAxis::X,
        GizmoAxis::Y,
        GizmoAxis::Z,
    ]
    .map(|axis| {
        let u = axis.unit_vec();
        let sx = dot3(u, right);
        let sy = -dot3(u, up); // screen Y points down
        let sz = dot3(u, forward);
        (axis, sx, sy, sz)
    });
    out.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));
    out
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
    let Some(axis_uv) = project_axis_uv_delta(start_translation, axis, cam_pos, yaw, pitch, aspect) else {
        return start_translation;
    };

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

/// Convert a UV drag into a camera-aware right-handed rotation delta (degrees) around `axis`.
///
/// Projects the rotation axis into screen space and uses the perpendicular tangent
/// (or screen-right fallback when the axis points straight at the camera) so
/// dragging around X, Y, or Z rotates accurately from any camera yaw/pitch.
pub fn compute_drag_rotation_deg(
    axis: GizmoAxis,
    start_uv: [f32; 2],
    cur_uv: [f32; 2],
    start_rotation_deg: [f32; 3],
    origin: [f32; 3],
    cam_pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    aspect: f32,
) -> [f32; 3] {
    let du = cur_uv[0] - start_uv[0];
    let dv = cur_uv[1] - start_uv[1];
    let tangent = if let Some(axis_uv) = project_axis_uv_delta(origin, axis, cam_pos, yaw, pitch, aspect) {
        let len = (axis_uv[0] * axis_uv[0] + axis_uv[1] * axis_uv[1]).sqrt();
        if len > 1e-4 {
            // Perpendicular to projected axis in screen space (screen Y is down).
            // For +Y (up, axis_uv = [0, -1]), [-axis_uv[1], axis_uv[0]] = [1, 0] (+X screen right -> +yaw).
            [-axis_uv[1] / len, axis_uv[0] / len]
        } else {
            // Axis points along view ray: use horizontal drag with view-facing sign.
            let (forward, _, _) = camera_basis(yaw, pitch);
            let sign = if dot3(axis.unit_vec(), forward) >= 0.0 { 1.0 } else { -1.0 };
            [sign, 0.0]
        }
    } else {
        [1.0, 0.0]
    };

    let delta_deg = (du * tangent[0] + dv * tangent[1]) * 240.0;
    let mut out = start_rotation_deg;
    match axis {
        GizmoAxis::X => out[0] += delta_deg,
        GizmoAxis::Y => out[1] += delta_deg,
        GizmoAxis::Z => out[2] += delta_deg,
        GizmoAxis::None => {}
    }
    out
}

/// Convert a UV drag into a camera-aware positive scale along `axis`, clamped to `[0.05, 20.0]`.
///
/// Projects mouse motion onto the exact screen-space direction of `axis`, so
/// dragging outward along Red (+X), Green (+Y), or Blue (+Z) grows that axis
/// and dragging inward shrinks it from any camera angle.
pub fn compute_drag_scale(
    axis: GizmoAxis,
    start_uv: [f32; 2],
    cur_uv: [f32; 2],
    start_scale: [f32; 3],
    origin: [f32; 3],
    cam_pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    aspect: f32,
) -> [f32; 3] {
    let Some(axis_uv) = project_axis_uv_delta(origin, axis, cam_pos, yaw, pitch, aspect) else {
        return start_scale;
    };
    let len = (axis_uv[0] * axis_uv[0] + axis_uv[1] * axis_uv[1]).sqrt();
    if len < 1e-5 {
        return start_scale;
    }
    let dir_u = axis_uv[0] / len;
    let dir_v = axis_uv[1] / len;
    let projected = (cur_uv[0] - start_uv[0]) * dir_u + (cur_uv[1] - start_uv[1]) * dir_v;
    let factor = (1.0 + projected * 4.0).clamp(0.05, 20.0);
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

    const CAM: [f32; 3] = [4.0, 3.0, 6.0];
    const YAW: f32 = -0.58;
    const PITCH: f32 = -0.35;
    const ASPECT: f32 = 16.0 / 9.0;

    #[test]
    fn projects_origin_near_center() {
        let cam = [0.0, 2.0, 5.0];
        let point = [0.0, 2.0, 0.0];
        let uv = project_world_to_uv(point, cam, 0.0, 0.0, ASPECT).expect("in front");
        assert!((uv[0] - 0.5).abs() < 1e-4, "u = {}", uv[0]);
        assert!((uv[1] - 0.5).abs() < 1e-4, "v = {}", uv[1]);

        assert!(project_world_to_uv([0.0, 2.0, 10.0], cam, 0.0, 0.0, ASPECT).is_none());
    }

    #[test]
    fn hit_tests_x_y_z_axes() {
        let origin = [0.0, 0.5, 0.0];
        let axis_len = gizmo_world_length(origin, CAM);

        for axis in [GizmoAxis::X, GizmoAxis::Y, GizmoAxis::Z] {
            let u = axis.unit_vec();
            let mid = [
                origin[0] + u[0] * axis_len * 0.65,
                origin[1] + u[1] * axis_len * 0.65,
                origin[2] + u[2] * axis_len * 0.65,
            ];
            let mid_uv = project_world_to_uv(mid, CAM, YAW, PITCH, ASPECT).expect("visible axis");
            let hit = hit_test_gizmo_axis(mid_uv, origin, CAM, YAW, PITCH, ASPECT, axis_len);
            assert_eq!(hit, axis, "midpoint of {:?} should hit {:?}", axis, axis);
        }

        let far_uv = [0.02, 0.98];
        assert_eq!(
            hit_test_gizmo_axis(far_uv, origin, CAM, YAW, PITCH, ASPECT, axis_len),
            GizmoAxis::None
        );
    }

    #[test]
    fn drag_along_x_y_z_moves_translation_accurately() {
        let start_translation = [0.0, 0.5, 0.0];
        let start_uv = project_world_to_uv(start_translation, CAM, YAW, PITCH, ASPECT).unwrap();

        for (idx, axis) in [GizmoAxis::X, GizmoAxis::Y, GizmoAxis::Z].into_iter().enumerate() {
            let u = axis.unit_vec();
            let target_world = add3(start_translation, u);
            let target_uv = project_world_to_uv(target_world, CAM, YAW, PITCH, ASPECT).unwrap();
            let moved = compute_drag_translation(
                axis,
                start_uv,
                target_uv,
                start_translation,
                CAM,
                YAW,
                PITCH,
                ASPECT,
            );
            for c in 0..3 {
                let expected = if c == idx {
                    start_translation[c] + 1.0
                } else {
                    start_translation[c]
                };
                assert!(
                    (moved[c] - expected).abs() < 1e-3,
                    "axis={:?} comp={c} got={} expected={}",
                    axis,
                    moved[c],
                    expected
                );
            }
        }
    }

    #[test]
    fn drag_rotate_matches_screen_tangent_for_x_y_z() {
        let origin = [0.0, 0.5, 0.0];
        // For Y axis (vertical up), dragging right (+u) yields positive yaw rotation
        let rot = compute_drag_rotation_deg(
            GizmoAxis::Y,
            [0.5, 0.5],
            [0.75, 0.5],
            [0.0, 45.0, 0.0],
            origin,
            [0.0, 2.0, 5.0],
            0.0,
            0.0,
            ASPECT,
        );
        assert!(rot[1] > 90.0, "rot_y = {}", rot[1]);
        assert!((rot[0] - 0.0).abs() < 1e-6);
        assert!((rot[2] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn drag_scale_follows_projected_axis_direction() {
        let origin = [0.0, 0.5, 0.0];
        let start_uv = project_world_to_uv(origin, CAM, YAW, PITCH, ASPECT).unwrap();

        for (idx, axis) in [GizmoAxis::X, GizmoAxis::Y, GizmoAxis::Z].into_iter().enumerate() {
            let tip = add3(origin, axis.unit_vec());
            let tip_uv = project_world_to_uv(tip, CAM, YAW, PITCH, ASPECT).unwrap();
            let grown = compute_drag_scale(
                axis,
                start_uv,
                tip_uv,
                [1.0, 1.0, 1.0],
                origin,
                CAM,
                YAW,
                PITCH,
                ASPECT,
            );
            assert!(
                grown[idx] > 1.05,
                "dragging along +{:?} should grow scale[{idx}], got {:?}",
                axis,
                grown
            );
            for other in 0..3 {
                if other != idx {
                    assert!((grown[other] - 1.0).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn orientation_gizmo_matches_default_camera_and_painter_order() {
        // Default 3/4 perspective camera: yaw = -0.6435, pitch = -0.35
        let axes = orientation_gizmo_axes(-0.6435, -0.35);
        // Sorted back-to-front (largest depth_z first).
        assert!(axes[0].3 >= axes[1].3 && axes[1].3 >= axes[2].3);
        let find = |target: GizmoAxis| {
            axes.iter()
                .find(|(a, _, _, _)| *a == target)
                .copied()
                .expect("axis present")
        };
        let (_, x_sx, x_sy, _) = find(GizmoAxis::X);
        let (_, y_sx, y_sy, _) = find(GizmoAxis::Y);
        let (_, z_sx, z_sy, _) = find(GizmoAxis::Z);
        // +X points down-right, +Y points straight up, +Z points down-left.
        assert!(x_sx > 0.5 && x_sy > 0.1, "+X = ({x_sx}, {x_sy})");
        assert!(y_sx.abs() < 1e-4 && y_sy < -0.8, "+Y = ({y_sx}, {y_sy})");
        assert!(z_sx < -0.4 && z_sy > 0.1, "+Z = ({z_sx}, {z_sy})");
    }
}
