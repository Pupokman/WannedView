// Submission margin only. All measurements and audio synchronization
// continue to use the original media timestamp.
pub(super) struct Pacer {
    lead: f64,
}
impl Default for Pacer {
    fn default() -> Self {
        Self { lead: 0.0022 }
    }
}
impl Pacer {
    pub fn lead(&self) -> f64 {
        self.lead
    }
    pub fn record(&mut self, delay: f64) {
        // Recover quickly after a delayed wakeup, then decay gradually.
        if delay > -0.00025 {
            self.lead = (self.lead + delay.max(0.) + 0.0004).min(0.003);
        } else if delay < -0.001 {
            self.lead = (self.lead - 0.000012).max(0.0020);
        }
    }
}
#[test]
fn bounded_margin() {
    let mut p = Pacer::default();
    p.record(0.1);
    assert_eq!(p.lead(), 0.003);
    for _ in 0..500 {
        p.record(-0.002);
    }
    assert_eq!(p.lead(), 0.0020);
}
