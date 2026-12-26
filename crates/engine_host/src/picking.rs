//! 3D viewport ray-picking math for `engine_host`.
//! Matches `plugin_render`'s 48° vertical FOV right-handed DirectX perspective camera.

use engine_render_sdk::glam::{EulerRot, Mat4, Quat, Vec3, Vec4};

#[derive(Debug, Clone, Copy)]
pub struct Ray {
    pub origin: Vec3,
    pub dir: Vec3,
}

fn safe_dir(v: Vec3, fallback: Vec3) -> Vec3 {
    if v.length_squared() > 1e-12 {
        v.normalize()
    } else {
        fallback
    }
}

/// Builds a world-space picking ray from viewport UV (`[0, 1]`, top-left origin)
/// matching `plugin_render::render_stages::extract_scene`.
pub fn camera_ray_from_uv(
    cam_pos: Vec3,
    cam_yaw: f32,
    cam_pitch: f32,
    aspect: f32,
    uv: [f32; 2],
) -> Ray {
    let proj = engine_render_sdk::glam::camera::rh::proj::directx::perspective(
        48.0_f32.to_radians(),
        aspect.max(0.01),
        0.1,
        100.0,
    );
    let forward = safe_dir(
        Vec3::new(
            cam_yaw.sin() * cam_pitch.cos(),
            cam_pitch.sin(),
            -cam_yaw.cos() * cam_pitch.cos(),
        ),
        Vec3::NEG_Z,
    );
    let view = engine_render_sdk::glam::camera::rh::view::look_to_mat4(cam_pos, forward, Vec3::Y);
    let inv_vp = (proj * view).inverse();

    let ndc_x = uv[0] * 2.0 - 1.0;
    let ndc_y = 1.0 - uv[1] * 2.0;

    let near_clip = inv_vp * Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
    let far_clip = inv_vp * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);

    let near_world = if near_clip.w.abs() > 1e-6 {
        near_clip.truncate() / near_clip.w
    } else {
        cam_pos
    };
    let far_world = if far_clip.w.abs() > 1e-6 {
        far_clip.truncate() / far_clip.w
    } else {
        cam_pos + forward
    };

    Ray {
        origin: cam_pos,
        dir: safe_dir(far_world - near_world, forward),
    }
}

/// Slab-method ray vs. axis-aligned bounding box intersection.
/// Returns the closest non-negative ray distance `t`, or `None` if no hit.
pub fn intersect_ray_aabb(ray: Ray, aabb_min: Vec3, aabb_max: Vec3) -> Option<f32> {
    let mut t_min = 0.0_f32;
    let mut t_max = f32::INFINITY;

    let origin = ray.origin.to_array();
    let dir = ray.dir.to_array();
    let bmin = aabb_min.to_array();
    let bmax = aabb_max.to_array();

    for i in 0..3 {
        if dir[i].abs() < 1e-7 {
            if origin[i] < bmin[i] || origin[i] > bmax[i] {
                return None;
            }
        } else {
            let inv_d = 1.0 / dir[i];
            let mut t1 = (bmin[i] - origin[i]) * inv_d;
            let mut t2 = (bmax[i] - origin[i]) * inv_d;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_min = t_min.max(t1);
            t_max = t_max.min(t2);
            if t_min > t_max {
                return None;
            }
        }
    }

    if t_max >= 0.0 { Some(t_min) } else { None }
}

/// Tests a world-space ray against an oriented box defined by TRS + local `half_extents`.
/// Returns world-space hit distance `t >= 0.0` if hit.
pub fn intersect_ray_obb(
    ray: Ray,
    translation: [f32; 3],
    rotation_deg: [f32; 3],
    scale: [f32; 3],
    half_extents: Vec3,
) -> Option<f32> {
    let safe_scale = Vec3::new(
        scale[0].abs().max(0.01),
        scale[1].abs().max(0.01),
        scale[2].abs().max(0.01),
    );
    let rot = Quat::from_euler(
        EulerRot::YXZ,
        rotation_deg[1].to_radians(),
        rotation_deg[0].to_radians(),
        rotation_deg[2].to_radians(),
    );
    let model = Mat4::from_scale_rotation_translation(
        safe_scale,
        rot,
        Vec3::from_array(translation),
    );
    let inv_model = model.inverse();
    let local_origin = inv_model.transform_point3(ray.origin);
    let local_dir_unnorm = inv_model.transform_vector3(ray.dir);
    let dir_len = local_dir_unnorm.length();
    if dir_len < 1e-7 {
        return None;
    }
    let local_ray = Ray {
        origin: local_origin,
        dir: local_dir_unnorm / dir_len,
    };
    let local_t = intersect_ray_aabb(local_ray, -half_extents, half_extents)?;
    Some(local_t / dir_len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_ray_hits_origin_cube() {
        let cam_pos = Vec3::new(0.0, 1.55, 4.6);
        let ray = camera_ray_from_uv(cam_pos, 0.0, -0.28, 16.0 / 9.0, [0.5, 0.5]);
        let hit = intersect_ray_obb(ray, [0.0, 0.0, 0.0], [0.0, 45.0, 0.0], [1.0, 1.0, 1.0], Vec3::ONE);
        assert!(hit.is_some(), "expected center ray to hit origin HeroCube");
        let t = hit.unwrap();
        assert!(t > 2.5 && t < 5.5, "unexpected hit distance t={t}");
    }

    #[test]
    fn off_center_ray_hits_offset_orb() {
        let cam_pos = Vec3::new(0.0, 1.55, 4.6);
        let orb_pos = Vec3::new(2.15, 0.95, -0.35);
        // Project orb center to UV using the same camera math.
        let proj = engine_render_sdk::glam::camera::rh::proj::directx::perspective(
            48.0_f32.to_radians(),
            16.0 / 9.0,
            0.1,
            100.0,
        );
        let pitch = -0.28_f32;
        let forward = Vec3::new(0.0, pitch.sin(), -pitch.cos()).normalize();
        let view = engine_render_sdk::glam::camera::rh::view::look_to_mat4(cam_pos, forward, Vec3::Y);
        let clip = proj * view * orb_pos.extend(1.0);
        let ndc = clip.truncate() / clip.w;
        let uv = [(ndc.x + 1.0) * 0.5, (1.0 - ndc.y) * 0.5];

        let ray = camera_ray_from_uv(cam_pos, 0.0, pitch, 16.0 / 9.0, uv);
        let hit_orb = intersect_ray_obb(ray, orb_pos.to_array(), [0.0, 0.0, 0.0], [0.72, 0.72, 0.72], Vec3::ONE);
        let hit_cube = intersect_ray_obb(ray, [0.0, 0.0, 0.0], [0.0, 45.0, 0.0], [1.0, 1.0, 1.0], Vec3::ONE);
        assert!(hit_orb.is_some(), "expected ray at orb UV {uv:?} to hit orb");
        assert!(hit_cube.is_none(), "expected ray at orb UV {uv:?} to miss origin cube");
    }

    #[test]
    fn sky_corner_ray_misses_scene_entities() {
        let cam_pos = Vec3::new(0.0, 1.55, 4.6);
        let ray = camera_ray_from_uv(cam_pos, 0.0, -0.28, 16.0 / 9.0, [0.02, 0.02]);
        let hit = intersect_ray_obb(ray, [0.0, 0.0, 0.0], [0.0, 45.0, 0.0], [1.0, 1.0, 1.0], Vec3::ONE);
        assert!(hit.is_none(), "top-left corner ray should miss origin cube");
    }

    #[test]
    fn nearer_entity_has_smaller_hit_distance() {
        let ray = Ray {
            origin: Vec3::new(0.0, 0.0, 6.0),
            dir: Vec3::NEG_Z,
        };
        let t_near = intersect_ray_obb(ray, [0.0, 0.0, 2.0], [0.0, 0.0, 0.0], [0.5, 0.5, 0.5], Vec3::ONE).unwrap();
        let t_far = intersect_ray_obb(ray, [0.0, 0.0, -2.0], [0.0, 0.0, 0.0], [0.5, 0.5, 0.5], Vec3::ONE).unwrap();
        assert!(t_near < t_far, "expected near={t_near} < far={t_far}");
    }
}
