// Software AV1 keeps frame contexts fixed within a prediction chain.
// The number of active workers can change on every output picture.
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub(super) struct Plan {
    pub pool: usize,
    pub parallel: usize,
    pub queue: usize,
    pub prime: usize,
    floor: usize,
    period: Duration,
}

#[cfg(windows)]
fn low_memory() -> bool {
    #[repr(C)]
    struct Status {
        length: u32,
        load: u32,
        physical: u64,
        available: u64,
        rest: [u64; 5],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(p: *mut Status) -> i32;
    }
    let mut s = Status {
        length: std::mem::size_of::<Status>() as u32,
        load: 0,
        physical: 0,
        available: 0,
        rest: [0; 5],
    };
    // SAFETY: Status has the layout of MEMORYSTATUSEX and is writable.
    unsafe { GlobalMemoryStatusEx(&mut s) != 0 && (s.available < 1536 << 20 || s.load >= 90) }
}
#[cfg(not(windows))]
fn low_memory() -> bool {
    false
}

impl Plan {
    pub fn for_stream(w: usize, h: usize, index: &super::Index) -> Self {
        let fps = index.entries.len() as f64 / index.seconds(index.end);
        let mut plan = Self::select(
            w * h,
            fps,
            std::thread::available_parallelism().map_or(2, usize::from),
            low_memory(),
        );
        // Keep frame parallelism for dense streams. Sample the existing
        // packet index, without opening or decoding extra frames.
        if plan.parallel == 1 && plan.pool > 1 && w * h >= 3_200_000 {
            let step = (index.entries.len() / 256).max(1);
            let (bytes, n) = index
                .entries
                .iter()
                .step_by(step)
                .fold((0u64, 0u64), |(sum, n), p| (sum + p.size as u64, n + 1));
            if bytes * 32 > n * (w * h) as u64 {
                plan.parallel = 2;
            }
        }
        plan
    }
    fn select(area: usize, fps: f64, cpus: usize, tight: bool) -> Self {
        let fps = if fps.is_finite() {
            fps.clamp(1., 120.)
        } else {
            30.
        };
        // Leave headroom for presentation and the audio callback.
        let usable = cpus.saturating_sub((cpus / 8).max(1)).max(1);
        let ceiling = match area {
            0..=150_000 => 3,
            150_001..=520_000 => 5,
            520_001..=2_100_000 => 8,
            _ => 9,
        } + usize::from(fps > 40.);

        // One frame context avoids two-pass coefficient and block arrays
        // for large 24 fps pictures. Tile and loop-filter workers stay live.
        let film = area <= 9_000_000 && fps <= 30.1;
        let pool = usable
            .min(if film {
                ceiling.min(if fps <= 24.1 { 4 } else { 5 })
            } else {
                ceiling
            })
            .min(if tight { 4 } else { 10 });
        let parallel = pool.min(if film && area >= 3_200_000 && fps <= 24.1 {
            1
        } else if tight || area > 9_000_000 {
            2
        } else if film && (fps <= 24.1 || area <= 2_100_000) {
            2
        } else if film {
            3
        } else if area < 520_000 {
            3
        } else if area < 2_100_000 && pool < 7 {
            4
        } else {
            5
        });
        // This limits the visible queue, separately from decoder references.
        let budget = if tight {
            24
        } else if film {
            60
        } else {
            96
        } * 1024
            * 1024;
        let window = if film { 0.24 } else { 0.42 };
        let queue = (budget / (area * 3 / 2).max(1))
            .clamp(2, (fps * window).ceil().clamp(5., 14.) as usize);
        Self {
            pool,
            floor: pool.min(if film {
                2
            } else if area > 2_100_000 || fps > 40. {
                4
            } else if area > 520_000 {
                3
            } else {
                2
            }),
            parallel,
            queue,
            prime: queue.min((fps * 0.22).ceil().max(3.) as usize),
            period: Duration::from_secs_f64(1. / fps),
        }
    }
}

// Count queued pictures, excluding the texture already being prepared.
// Use separated high/low thresholds so a keyframe or a burst of recycled
// buffers cannot wake a whole pool while the queue is still nearly full.
pub(super) struct Governor {
    plan: Plan,
    active: usize,
    quiet: u8,

    pub changes: u32,
    pub lowest: usize,
}
impl Governor {
    pub fn new(plan: Plan) -> Self {
        Self {
            plan,
            active: plan.pool,
            quiet: 0,

            changes: 0,
            lowest: plan.pool,
        }
    }
    pub fn update(&mut self, blocked: Duration, ready: usize) -> Option<usize> {
        let max = self.plan.pool;
        if self.plan.floor == max {
            return None;
        }
        let prev = self.active;
        let depth = self.plan.queue;
        if ready <= depth / 3 {
            self.active = max;
            self.quiet = 0;
        } else if ready * 2 < depth {
            self.active = (self.active + 1).min(max);
            self.quiet = 0;
        } else if ready * 4 >= depth * 3
            && blocked >= self.plan.period / 6
            && blocked <= self.plan.period * 2
        {
            self.quiet += 1;
            if self.quiet
                >= if self.plan.floor == 2 && depth <= 6 {
                    4
                } else {
                    8
                }
            {
                self.active = (self.active - 1).max(self.plan.floor);
                self.quiet = 0;
            }
        } else if ready * 3 < depth * 2 {
            self.quiet = 0;
        }
        if self.active == prev {
            return None;
        }
        self.lowest = self.lowest.min(self.active);
        self.changes += 1;
        Some(self.active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn core_and_memory_limits() {
        for n in 1..65 {
            for a in [4096, 1088 * 1600, 3840 * 2160, 7680 * 4320] {
                for tight in [true, false] {
                    let p = Plan::select(a, 24., n, tight);
                    assert!((1..=n).contains(&p.pool));
                    assert!(p.parallel <= p.pool && p.parallel >= 1);
                    assert!(p.prime <= p.queue && p.prime > 0);
                    if tight {
                        assert!(p.parallel <= 2 && p.pool <= 4);
                    }
                }
            }
        }
    }
    #[test]
    fn film_bounds_and_recovery() {
        for area in [768 * 1376, 1920 * 1080, 2560 * 1440, 3840 * 2160] {
            let p = Plan::select(area, 24., 24, false);
            assert_eq!(p.parallel, if area >= 3_200_000 { 1 } else { 2 });
            assert!((5..=6).contains(&p.queue));
            let mut g = Governor::new(p);
            for _ in 0..30 {
                g.update(p.period, p.queue);
            }
            assert_eq!(g.active, 2);
            assert_eq!(g.update(Duration::ZERO, 1), Some(p.pool));
            assert!(Plan::select(area, 60., 24, false).pool > p.pool);
        }
    }
    #[test]
    fn busy_and_idle_are_asymmetric() {
        let p = Plan::select(1920 * 1080, 36., 9, false);
        let mut g = Governor::new(p);
        for _ in 0..200 {
            g.update(p.period, p.queue - 1);
        }
        assert_eq!(g.active, 3);
        // Recycling several buffers after a late wakeup is not starvation.
        for ready in [12, 11, 10, 8] {
            assert_eq!(g.update(Duration::ZERO, ready), None);
        }
        assert_eq!(g.update(Duration::ZERO, 6), Some(4));
        assert_eq!(g.update(Duration::ZERO, 2), Some(p.pool));
        for _ in 0..30 {
            g.update(p.period / 2, p.queue - 1);
        }
        assert_eq!(g.update(Duration::from_secs(5), p.queue - 1), None);
        assert_eq!(g.update(Duration::ZERO, 0), Some(p.pool));
    }
}
