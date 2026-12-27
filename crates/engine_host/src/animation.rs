//! Phase 6A: Hierarchical Skeletal Animation Evaluator & Crossfade State Machine.
//! Computes joint skinning matrices (`world_joint * inverse_bind_matrix`) for GPU Linear-Blend Skinning (LBS).

use engine_render_sdk::MAX_SKIN_JOINTS;
use engine_sdk::glam::{Mat4, Quat, Vec3};

#[derive(Debug, Clone)]
pub struct JointNode {
    #[allow(dead_code)]
    pub name: String,
    pub parent: Option<usize>,
    pub rest_translation: Vec3,
    pub rest_rotation: Quat,
    pub rest_scale: Vec3,
    pub inverse_bind_matrix: Mat4,
}

#[derive(Debug, Clone)]
pub struct SkeletonData {
    pub joints: Vec<JointNode>,
}

#[derive(Debug, Clone)]
pub enum ChannelValues {
    Translation(Vec<Vec3>),
    Rotation(Vec<Quat>),
    Scale(Vec<Vec3>),
}

#[derive(Debug, Clone)]
pub struct AnimationChannel {
    pub joint_index: usize,
    pub timestamps: Vec<f32>,
    pub values: ChannelValues,
}

#[derive(Debug, Clone)]
pub struct AnimationClip {
    pub name: String,
    pub duration: f32,
    pub channels: Vec<AnimationChannel>,
}

#[derive(Debug, Clone, Copy)]
struct JointPose {
    translation: Vec3,
    rotation: Quat,
    scale: Vec3,
}

impl AnimationClip {
    fn sample_pose(&self, skeleton: &SkeletonData, time: f32) -> Vec<JointPose> {
        let mut poses: Vec<JointPose> = skeleton
            .joints
            .iter()
            .map(|j| JointPose {
                translation: j.rest_translation,
                rotation: j.rest_rotation,
                scale: j.rest_scale,
            })
            .collect();

        for ch in &self.channels {
            if ch.joint_index >= poses.len() || ch.timestamps.is_empty() {
                continue;
            }
            let (i0, i1, alpha) = find_keyframe_bracket(&ch.timestamps, time);
            match &ch.values {
                ChannelValues::Translation(vals) if !vals.is_empty() => {
                    let a = vals[i0.min(vals.len() - 1)];
                    let b = vals[i1.min(vals.len() - 1)];
                    poses[ch.joint_index].translation = a.lerp(b, alpha);
                }
                ChannelValues::Rotation(vals) if !vals.is_empty() => {
                    let a = vals[i0.min(vals.len() - 1)].normalize();
                    let b = vals[i1.min(vals.len() - 1)].normalize();
                    poses[ch.joint_index].rotation = a.slerp(b, alpha).normalize();
                }
                ChannelValues::Scale(vals) if !vals.is_empty() => {
                    let a = vals[i0.min(vals.len() - 1)];
                    let b = vals[i1.min(vals.len() - 1)];
                    poses[ch.joint_index].scale = a.lerp(b, alpha);
                }
                _ => {}
            }
        }
        poses
    }
}

fn find_keyframe_bracket(timestamps: &[f32], time: f32) -> (usize, usize, f32) {
    if timestamps.len() <= 1 || time <= timestamps[0] {
        return (0, 0, 0.0);
    }
    let last = timestamps.len() - 1;
    if time >= timestamps[last] {
        return (last, last, 0.0);
    }
    for i in 0..last {
        let t0 = timestamps[i];
        let t1 = timestamps[i + 1];
        if time >= t0 && time <= t1 {
            let denom = (t1 - t0).max(1e-6);
            let alpha = ((time - t0) / denom).clamp(0.0, 1.0);
            return (i, i + 1, alpha);
        }
    }
    (last, last, 0.0)
}

#[derive(Debug, Clone)]
pub struct AnimationPlayer {
    skeleton: Option<SkeletonData>,
    clips: Vec<AnimationClip>,
    active_clip_idx: usize,
    active_time: f32,
    prev_clip_idx: Option<usize>,
    prev_time: f32,
    blend_elapsed: f32,
    blend_duration: f32,
    pub speed: f32,
    pub playing: bool,
    pub looping: bool,
    skin_palette: Vec<[[f32; 4]; 4]>,
}

impl Default for AnimationPlayer {
    fn default() -> Self {
        Self {
            skeleton: None,
            clips: Vec::new(),
            active_clip_idx: 0,
            active_time: 0.0,
            prev_clip_idx: None,
            prev_time: 0.0,
            blend_elapsed: 0.0,
            blend_duration: 0.0,
            speed: 1.0,
            playing: true,
            looping: true,
            skin_palette: vec![Mat4::IDENTITY.to_cols_array_2d(); MAX_SKIN_JOINTS],
        }
    }
}

impl AnimationPlayer {
    pub fn load_rig(&mut self, skeleton: SkeletonData, clips: Vec<AnimationClip>) {
        self.skeleton = Some(skeleton);
        self.clips = clips;
        self.active_clip_idx = 0;
        self.active_time = 0.0;
        self.prev_clip_idx = None;
        self.prev_time = 0.0;
        self.blend_elapsed = 0.0;
        self.blend_duration = 0.0;
        self.playing = true;
        self.evaluate();
    }

    pub fn joint_count(&self) -> usize {
        self.skeleton.as_ref().map(|s| s.joints.len()).unwrap_or(0)
    }

    pub fn active_clip_name(&self) -> &str {
        self.clips
            .get(self.active_clip_idx)
            .map(|c| c.name.as_str())
            .unwrap_or("none")
    }

    pub fn clip_names(&self) -> Vec<String> {
        self.clips.iter().map(|c| c.name.clone()).collect()
    }

    pub fn skin_matrices(&self) -> &[[[f32; 4]; 4]] {
        &self.skin_palette
    }

    pub fn play_clip(&mut self, clip_name: &str, blend_secs: f32) -> Result<String, String> {
        let Some(idx) = self
            .clips
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(clip_name))
        else {
            let available: Vec<&str> = self.clips.iter().map(|c| c.name.as_str()).collect();
            return Err(format!(
                "animation clip '{clip_name}' not found (available: {available:?})"
            ));
        };
        if idx != self.active_clip_idx && blend_secs > 1e-4 {
            self.prev_clip_idx = Some(self.active_clip_idx);
            self.prev_time = self.active_time;
            self.blend_elapsed = 0.0;
            self.blend_duration = blend_secs.clamp(0.0, 5.0);
        } else {
            self.prev_clip_idx = None;
            self.blend_elapsed = 0.0;
            self.blend_duration = 0.0;
        }
        self.active_clip_idx = idx;
        self.active_time = 0.0;
        self.playing = true;
        self.evaluate();
        Ok(self.clips[idx].name.clone())
    }

    pub fn set_speed(&mut self, speed: f32) -> Result<(), String> {
        if !speed.is_finite() {
            return Err("non-finite animation speed rejected".to_string());
        }
        self.speed = speed.clamp(0.0, 8.0);
        Ok(())
    }

    pub fn step(&mut self, dt: f32) {
        if self.skeleton.is_none() || self.clips.is_empty() {
            return;
        }
        if self.playing && dt.is_finite() && dt > 0.0 {
            let scaled_dt = dt * self.speed;
            let active_dur = self.clips[self.active_clip_idx].duration.max(1e-4);
            self.active_time += scaled_dt;
            if self.looping {
                self.active_time %= active_dur;
            } else {
                self.active_time = self.active_time.min(active_dur);
            }

            if let Some(prev_idx) = self.prev_clip_idx {
                let prev_dur = self.clips[prev_idx].duration.max(1e-4);
                self.prev_time = (self.prev_time + scaled_dt) % prev_dur;
                self.blend_elapsed += dt;
                if self.blend_elapsed >= self.blend_duration {
                    self.prev_clip_idx = None;
                    self.blend_elapsed = 0.0;
                    self.blend_duration = 0.0;
                }
            }
        }
        self.evaluate();
    }

    pub fn evaluate(&mut self) {
        let Some(ref skel) = self.skeleton else {
            return;
        };
        if self.skin_palette.len() != MAX_SKIN_JOINTS {
            self.skin_palette = vec![Mat4::IDENTITY.to_cols_array_2d(); MAX_SKIN_JOINTS];
        }
        let joint_count = skel.joints.len().min(MAX_SKIN_JOINTS);
        if joint_count == 0 {
            return;
        }

        let mut poses = if let Some(active_clip) = self.clips.get(self.active_clip_idx) {
            active_clip.sample_pose(skel, self.active_time)
        } else {
            skel.joints
                .iter()
                .map(|j| JointPose {
                    translation: j.rest_translation,
                    rotation: j.rest_rotation,
                    scale: j.rest_scale,
                })
                .collect()
        };

        if let Some(prev_idx) = self.prev_clip_idx
            && let Some(prev_clip) = self.clips.get(prev_idx)
            && self.blend_duration > 1e-5
        {
            let w = (self.blend_elapsed / self.blend_duration).clamp(0.0, 1.0);
            let prev_poses = prev_clip.sample_pose(skel, self.prev_time);
            for (dst, prev) in poses.iter_mut().zip(prev_poses.iter()) {
                dst.translation = prev.translation.lerp(dst.translation, w);
                dst.rotation = prev.rotation.slerp(dst.rotation, w).normalize();
                dst.scale = prev.scale.lerp(dst.scale, w);
            }
        }

        let mut world_mats = vec![Mat4::IDENTITY; skel.joints.len()];
        let mut computed = vec![false; skel.joints.len()];
        for idx in 0..skel.joints.len() {
            compute_joint_world(idx, skel, &poses, &mut world_mats, &mut computed);
        }

        for i in 0..MAX_SKIN_JOINTS {
            if i < joint_count {
                let skin_mat = world_mats[i] * skel.joints[i].inverse_bind_matrix;
                self.skin_palette[i] = skin_mat.to_cols_array_2d();
            } else {
                self.skin_palette[i] = Mat4::IDENTITY.to_cols_array_2d();
            }
        }
    }
}

fn compute_joint_world(
    idx: usize,
    skel: &SkeletonData,
    poses: &[JointPose],
    world_mats: &mut [Mat4],
    computed: &mut [bool],
) -> Mat4 {
    if computed[idx] {
        return world_mats[idx];
    }
    let pose = poses[idx];
    let local = Mat4::from_scale_rotation_translation(pose.scale, pose.rotation, pose.translation);
    let world = if let Some(parent_idx) = skel.joints[idx].parent {
        if parent_idx != idx && parent_idx < skel.joints.len() {
            let parent_world = compute_joint_world(parent_idx, skel, poses, world_mats, computed);
            parent_world * local
        } else {
            local
        }
    } else {
        local
    };
    world_mats[idx] = world;
    computed[idx] = true;
    world
}

/// Phase 10 Sprint C: 1D Blend Space mapping a scalar parameter (e.g. locomotion speed)
/// to two adjacent animation clips + interpolation weight.
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct BlendSpace1D {
    samples: Vec<(f32, String)>,
}

#[allow(dead_code)]
impl BlendSpace1D {
    pub fn add_sample(&mut self, position: f32, clip_name: impl Into<String>) {
        if !position.is_finite() {
            return;
        }
        self.samples.push((position, clip_name.into()));
        self.samples
            .sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    }

    pub fn sample(&self, x: f32) -> Option<(&str, &str, f32)> {
        if self.samples.is_empty() || !x.is_finite() {
            return None;
        }
        if self.samples.len() == 1 || x <= self.samples[0].0 {
            let first = self.samples[0].1.as_str();
            return Some((first, first, 0.0));
        }
        let last = self.samples.last()?;
        if x >= last.0 {
            return Some((last.1.as_str(), last.1.as_str(), 0.0));
        }
        for w in self.samples.windows(2) {
            let (p0, ref c0) = w[0];
            let (p1, ref c1) = w[1];
            if x >= p0 && x <= p1 {
                let span = (p1 - p0).max(1e-6);
                let t = ((x - p0) / span).clamp(0.0, 1.0);
                return Some((c0.as_str(), c1.as_str(), t));
            }
        }
        None
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum AnimCondition {
    FloatGreater(String, f32),
    FloatLess(String, f32),
    BoolEquals(String, bool),
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AnimTransition {
    pub from: String,
    pub to: String,
    pub blend_secs: f32,
    pub condition: AnimCondition,
}

/// Phase 10 Sprint C: Lightweight data-driven Animation State Machine (zero Lua).
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct AnimStateMachine {
    current_state: String,
    states: std::collections::HashMap<String, String>,
    transitions: Vec<AnimTransition>,
    floats: std::collections::HashMap<String, f32>,
    bools: std::collections::HashMap<String, bool>,
}

#[allow(dead_code)]
impl AnimStateMachine {
    pub fn add_state(&mut self, state_name: impl Into<String>, clip_name: impl Into<String>) {
        let name = state_name.into();
        if self.current_state.is_empty() {
            self.current_state = name.clone();
        }
        self.states.insert(name, clip_name.into());
    }

    pub fn add_transition(&mut self, tr: AnimTransition) {
        self.transitions.push(tr);
    }

    pub fn set_float(&mut self, name: impl Into<String>, value: f32) {
        if value.is_finite() {
            self.floats.insert(name.into(), value);
        }
    }

    pub fn set_bool(&mut self, name: impl Into<String>, value: bool) {
        self.bools.insert(name.into(), value);
    }

    pub fn current_state(&self) -> &str {
        &self.current_state
    }

    pub fn evaluate(&mut self) -> Option<(&str, f32)> {
        for tr in &self.transitions {
            if tr.from != self.current_state {
                continue;
            }
            let matched = match &tr.condition {
                AnimCondition::FloatGreater(k, th) => {
                    self.floats.get(k).copied().unwrap_or(0.0) > *th
                }
                AnimCondition::FloatLess(k, th) => {
                    self.floats.get(k).copied().unwrap_or(0.0) < *th
                }
                AnimCondition::BoolEquals(k, expected) => {
                    self.bools.get(k).copied().unwrap_or(false) == *expected
                }
            };
            if matched && self.states.contains_key(&tr.to) {
                self.current_state = tr.to.clone();
                let clip = self.states.get(&self.current_state).map(String::as_str)?;
                return Some((clip, tr.blend_secs.max(0.0)));
            }
        }
        None
    }
}

/// Phase 10 Sprint C: Analytical Two-Bone Inverse Kinematics solver (foot/hand placement).
///
/// Returns solved `(new_mid, new_tip)` preserving exact bone lengths `|mid-root|` and `|tip-mid|`
/// while orienting the bend plane toward `pole`.
#[allow(dead_code)]
pub fn solve_two_bone_ik(
    root: Vec3,
    mid: Vec3,
    tip: Vec3,
    target: Vec3,
    pole: Vec3,
) -> (Vec3, Vec3) {
    let l1 = (mid - root).length().max(1e-5);
    let l2 = (tip - mid).length().max(1e-5);
    let to_target = target - root;
    let raw_dist = to_target.length();
    let dir = if raw_dist > 1e-5 {
        to_target / raw_dist
    } else {
        Vec3::Y
    };

    let min_reach = (l1 - l2).abs() + 1e-4;
    let max_reach = (l1 + l2) - 1e-4;
    let clamped_d = raw_dist.clamp(min_reach, max_reach);

    // Law of cosines for angle at root between target axis and upper bone.
    let cos_a = ((l1 * l1 + clamped_d * clamped_d - l2 * l2) / (2.0 * l1 * clamped_d)).clamp(-1.0, 1.0);
    let sin_a = (1.0 - cos_a * cos_a).max(0.0).sqrt();

    let pole_vec = pole - root;
    let mut bend = pole_vec - dir * pole_vec.dot(dir);
    if bend.length_squared() < 1e-6 {
        let fallback = if dir.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        bend = dir.cross(fallback);
    }
    bend = bend.normalize();

    let new_mid = root + dir * (l1 * cos_a) + bend * (l1 * sin_a);
    let new_tip = root + dir * clamped_d;
    (new_mid, new_tip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_skeleton() -> SkeletonData {
        let j0_world = Mat4::IDENTITY;
        let j1_world = Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0));
        let j2_world = Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0));
        SkeletonData {
            joints: vec![
                JointNode {
                    name: "Root".to_string(),
                    parent: None,
                    rest_translation: Vec3::ZERO,
                    rest_rotation: Quat::IDENTITY,
                    rest_scale: Vec3::ONE,
                    inverse_bind_matrix: j0_world.inverse(),
                },
                JointNode {
                    name: "Mid".to_string(),
                    parent: Some(0),
                    rest_translation: Vec3::new(0.0, 1.0, 0.0),
                    rest_rotation: Quat::IDENTITY,
                    rest_scale: Vec3::ONE,
                    inverse_bind_matrix: j1_world.inverse(),
                },
                JointNode {
                    name: "Tip".to_string(),
                    parent: Some(1),
                    rest_translation: Vec3::new(0.0, 1.0, 0.0),
                    rest_rotation: Quat::IDENTITY,
                    rest_scale: Vec3::ONE,
                    inverse_bind_matrix: j2_world.inverse(),
                },
            ],
        }
    }

    #[test]
    fn rest_pose_produces_identity_skin_matrices() {
        let mut player = AnimationPlayer::default();
        player.load_rig(test_skeleton(), Vec::new());
        for i in 0..3 {
            let m = Mat4::from_cols_array_2d(&player.skin_matrices()[i]);
            assert!(
                (m - Mat4::IDENTITY).abs_diff_eq(Mat4::ZERO, 1e-5),
                "joint {i} rest pose should produce identity skin matrix"
            );
        }
    }

    #[test]
    fn hierarchical_rotation_and_crossfade_blend_smoothly() {
        let skel = test_skeleton();
        let clip_a = AnimationClip {
            name: "Idle".to_string(),
            duration: 1.0,
            channels: vec![AnimationChannel {
                joint_index: 1,
                timestamps: vec![0.0, 1.0],
                values: ChannelValues::Rotation(vec![Quat::IDENTITY, Quat::IDENTITY]),
            }],
        };
        let clip_b = AnimationClip {
            name: "Wave".to_string(),
            duration: 1.0,
            channels: vec![AnimationChannel {
                joint_index: 1,
                timestamps: vec![0.0, 1.0],
                values: ChannelValues::Rotation(vec![
                    Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                    Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                ]),
            }],
        };
        let mut player = AnimationPlayer::default();
        player.load_rig(skel, vec![clip_a, clip_b]);
        assert_eq!(player.play_clip("Wave", 0.5).unwrap(), "Wave");
        // Halfway through 0.5s crossfade -> ~45 deg rotation on joint 1
        player.step(0.25);
        let tip_mat = Mat4::from_cols_array_2d(&player.skin_matrices()[2]);
        let deformed_tip = tip_mat.transform_point3(Vec3::new(0.0, 2.0, 0.0));
        // Tip was at (0, 2, 0), rotated 45 deg around (0, 1, 0) -> x ~ -sin(45) = -0.7071
        assert!(
            (deformed_tip.x - (-std::f32::consts::FRAC_1_SQRT_2)).abs() < 1e-3,
            "expected crossfaded x ~ -0.7071, got {:?}",
            deformed_tip
        );
        // Complete crossfade -> full 90 deg rotation -> x ~ -1.0, y ~ 1.0
        player.step(0.30);
        let tip_mat_full = Mat4::from_cols_array_2d(&player.skin_matrices()[2]);
        let deformed_full = tip_mat_full.transform_point3(Vec3::new(0.0, 2.0, 0.0));
        assert!(
            (deformed_full.x - (-1.0)).abs() < 1e-3 && (deformed_full.y - 1.0).abs() < 1e-3,
            "expected full 90 deg rotation (-1, 1, 0), got {:?}",
            deformed_full
        );
    }

    #[test]
    fn state_machine_transitions_and_blend_space_interpolate() {
        let mut sm = AnimStateMachine::default();
        sm.add_state("Idle", "IdleSway");
        sm.add_state("Run", "RunCycle");
        sm.add_state("Jump", "JumpUp");
        sm.add_transition(AnimTransition {
            from: "Idle".into(),
            to: "Run".into(),
            blend_secs: 0.2,
            condition: AnimCondition::FloatGreater("speed".into(), 0.5),
        });
        sm.add_transition(AnimTransition {
            from: "Run".into(),
            to: "Jump".into(),
            blend_secs: 0.1,
            condition: AnimCondition::BoolEquals("grounded".into(), false),
        });
        assert_eq!(sm.current_state(), "Idle");
        sm.set_float("speed", 0.2);
        assert!(sm.evaluate().is_none());
        sm.set_float("speed", 2.5);
        assert_eq!(sm.evaluate(), Some(("RunCycle", 0.2)));
        sm.set_bool("grounded", false);
        assert_eq!(sm.evaluate(), Some(("JumpUp", 0.1)));

        let mut bs = BlendSpace1D::default();
        bs.add_sample(0.0, "Idle");
        bs.add_sample(2.0, "Walk");
        bs.add_sample(6.0, "Sprint");
        let (a, b, w) = bs.sample(4.0).unwrap();
        assert_eq!((a, b), ("Walk", "Sprint"));
        assert!((w - 0.5).abs() < 1e-5);
        let (c0, _, w0) = bs.sample(-1.0).unwrap();
        assert_eq!(c0, "Idle");
        assert_eq!(w0, 0.0);
    }

    #[test]
    fn two_bone_ik_reaches_target_and_preserves_bone_lengths() {
        let root = Vec3::new(0.0, 2.0, 0.0);
        let mid = Vec3::new(0.0, 1.0, 0.0);
        let tip = Vec3::new(0.0, 0.0, 0.0);
        let target = Vec3::new(0.8, 0.8, 0.2);
        let pole = Vec3::new(0.0, 1.0, 2.0);
        let (new_mid, new_tip) = solve_two_bone_ik(root, mid, tip, target, pole);
        assert!(((new_mid - root).length() - 1.0).abs() < 1e-4, "upper bone length");
        assert!(((new_tip - new_mid).length() - 1.0).abs() < 1e-4, "lower bone length");
        assert!((new_tip - target).length() < 1e-3, "tip reaches target");
        assert!(new_mid.z > root.z, "knee bends toward +Z pole");
    }
}
