//! Zero-dependency 120-frame rolling profiler ring buffer for `engine_host`.
//! Tracks per-frame simulation time, render time, total frame time, and P95/P99 latencies.

use std::collections::VecDeque;

const MAX_SAMPLES: usize = 120;

#[derive(Debug, Clone, Copy, Default)]
pub struct ProfilerStats {
    pub avg_frame_ms: f32,
    pub p95_frame_ms: f32,
    pub p99_frame_ms: f32,
    pub last_sim_ms: f32,
    pub last_render_ms: f32,
    #[allow(dead_code)]
    pub sample_count: usize,
}

#[derive(Debug, Default)]
pub struct FrameProfiler {
    frame_ms: VecDeque<f32>,
    last_sim_ms: f32,
    last_render_ms: f32,
}

impl FrameProfiler {
    pub fn record(&mut self, sim_ms: f32, render_ms: f32, total_ms: f32) {
        let total = if total_ms.is_finite() && total_ms >= 0.0 {
            total_ms
        } else {
            0.0
        };
        if self.frame_ms.len() >= MAX_SAMPLES {
            self.frame_ms.pop_front();
        }
        self.frame_ms.push_back(total);
        self.last_sim_ms = if sim_ms.is_finite() { sim_ms.max(0.0) } else { 0.0 };
        self.last_render_ms = if render_ms.is_finite() {
            render_ms.max(0.0)
        } else {
            0.0
        };
    }

    pub fn stats(&self) -> ProfilerStats {
        let n = self.frame_ms.len();
        if n == 0 {
            return ProfilerStats::default();
        }
        let mut sorted: Vec<f32> = self.frame_ms.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let sum: f32 = sorted.iter().sum();
        let avg_frame_ms = sum / (n as f32);
        let p95_idx = ((n as f32 * 0.95).ceil() as usize).saturating_sub(1).min(n - 1);
        let p99_idx = ((n as f32 * 0.99).ceil() as usize).saturating_sub(1).min(n - 1);
        ProfilerStats {
            avg_frame_ms,
            p95_frame_ms: sorted[p95_idx],
            p99_frame_ms: sorted[p99_idx],
            last_sim_ms: self.last_sim_ms,
            last_render_ms: self.last_render_ms,
            sample_count: n,
        }
    }

    pub fn recent_samples(&self, max_count: usize) -> Vec<f32> {
        let len = self.frame_ms.len();
        let skip = len.saturating_sub(max_count);
        self.frame_ms.iter().skip(skip).copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_profiler_returns_zero_stats() {
        let p = FrameProfiler::default();
        let s = p.stats();
        assert_eq!(s.sample_count, 0);
        assert_eq!(s.avg_frame_ms, 0.0);
        assert_eq!(s.p95_frame_ms, 0.0);
    }

    #[test]
    fn computes_avg_p95_and_p99_accurately() {
        let mut p = FrameProfiler::default();
        for i in 1..=100 {
            p.record(0.5, 1.5, i as f32);
        }
        let s = p.stats();
        assert_eq!(s.sample_count, 100);
        assert!((s.avg_frame_ms - 50.5).abs() < 1e-3);
        assert!((s.p95_frame_ms - 95.0).abs() < 1e-3);
        assert!((s.p99_frame_ms - 99.0).abs() < 1e-3);
        assert!((s.last_sim_ms - 0.5).abs() < 1e-5);
        assert!((s.last_render_ms - 1.5).abs() < 1e-5);
    }

    #[test]
    fn ring_buffer_caps_at_120_samples_and_sanitizes_nan() {
        let mut p = FrameProfiler::default();
        for _ in 0..200 {
            p.record(1.0, 2.0, 4.0);
        }
        p.record(f32::NAN, -1.0, f32::INFINITY);
        let s = p.stats();
        assert_eq!(s.sample_count, MAX_SAMPLES);
        assert_eq!(s.last_sim_ms, 0.0);
        assert_eq!(s.last_render_ms, 0.0);
        assert!(s.p95_frame_ms.is_finite());
    }
}
