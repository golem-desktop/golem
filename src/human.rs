use std::time::{SystemTime, UNIX_EPOCH};

/// A real mouse reports at about 125 Hz, never on an exact clock.
const STEP_MS: (f64, f64) = (7.0, 10.0);

/// xorshift64*: enough randomness for timings, without a dependency.
pub struct Rng(u64);

impl Rng {
    pub fn seeded() -> Self {
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        Rng((t ^ ((std::process::id() as u64) << 32)) | 1)
    }

    pub fn unit(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    pub fn ms(&mut self, lo: u64, hi: u64) -> u64 {
        self.range(lo as f64, hi as f64) as u64
    }

    /// Roughly normal, from the sum of three uniforms.
    pub fn around(&mut self, spread: f64) -> f64 {
        (self.unit() + self.unit() + self.unit() - 1.5) * spread
    }
}

type Point = (f64, f64);

/// A position to send, then how long to wait before the next one.
pub type Step = (Point, u64);

/// A bent curve with a minimum-jerk speed profile skewed so the hand reaches top speed early
/// and spends longer homing in, a duration that grows with distance as Fitts's law predicts,
/// sometimes a short hesitation on the way, and sometimes an overshoot that is then corrected.
pub fn path(rng: &mut Rng, from: Point, to: Point) -> Vec<Step> {
    let d = dist(from, to);
    if d < 1.0 {
        return vec![(to, 0)];
    }
    if d > 250.0 && rng.unit() < 0.3 {
        let over = rng.range(0.03, 0.07);
        let past = (
            to.0 + (to.0 - from.0) * over + rng.around(4.0),
            to.1 + (to.1 - from.1) * over + rng.around(4.0),
        );
        let mut pts = segment(rng, from, past);
        pts.extend(segment(rng, past, to));
        return pts;
    }
    segment(rng, from, to)
}

fn segment(rng: &mut Rng, from: Point, to: Point) -> Vec<Step> {
    let d = dist(from, to);
    let ms = (90.0 + 110.0 * (d / 12.0 + 1.0).log2()) * rng.range(0.85, 1.15);
    let skew = rng.range(0.65, 0.85);
    let pause_at = (d > 300.0 && rng.unit() < 0.15).then(|| rng.range(0.3, 0.7));
    let mut paused = false;
    let (ux, uy) = ((to.0 - from.0) / d, (to.1 - from.1) / d);
    let (px, py) = (-uy, ux);
    let bend = d.min(400.0);
    let c1 = rng.around(0.25) * bend;
    let c2 = rng.around(0.25) * bend;
    let p1 = (
        from.0 + (to.0 - from.0) / 3.0 + px * c1,
        from.1 + (to.1 - from.1) / 3.0 + py * c1,
    );
    let p2 = (
        from.0 + (to.0 - from.0) * 2.0 / 3.0 + px * c2,
        from.1 + (to.1 - from.1) * 2.0 / 3.0 + py * c2,
    );
    let mut steps = Vec::new();
    let mut elapsed = 0.0;
    loop {
        let gap = rng.range(STEP_MS.0, STEP_MS.1);
        elapsed += gap;
        let t = (elapsed / ms).min(1.0);
        let w = t.powf(skew);
        let s = w * w * w * (10.0 - 15.0 * w + 6.0 * w * w);
        if t >= 1.0 {
            steps.push((to, gap as u64));
            return steps;
        }
        let (x, y) = bezier(from, p1, p2, to, s);
        let shake = (1.0 - s).min(s) * 2.0;
        let mut wait = gap;
        if pause_at.is_some_and(|p| t >= p) && !paused {
            paused = true;
            wait += rng.range(40.0, 120.0);
        }
        steps.push((
            (x + rng.around(0.8) * shake, y + rng.around(0.8) * shake),
            wait as u64,
        ));
    }
}

fn bezier(a: Point, b: Point, c: Point, d: Point, t: f64) -> Point {
    let u = 1.0 - t;
    let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        w0 * a.0 + w1 * b.0 + w2 * c.0 + w3 * d.0,
        w0 * a.1 + w1 * b.1 + w2 * c.1 + w3 * d.1,
    )
}

fn dist(a: Point, b: Point) -> f64 {
    ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
}

/// Pause after a typed character: longer between words and after punctuation.
pub fn key_gap(rng: &mut Rng, c: char) -> u64 {
    let base = rng.ms(45, 140);
    match c {
        ' ' | '\n' | '\t' => base + rng.ms(30, 120),
        '.' | ',' | ';' | ':' | '!' | '?' => base + rng.ms(80, 250),
        c if c.is_uppercase() => base + rng.ms(20, 80),
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_end_on_target_and_take_longer_when_far() {
        let mut rng = Rng(42);
        let total = |p: &[Step]| p.iter().map(|s| s.1).sum::<u64>();
        for _ in 0..200 {
            let near = path(&mut rng, (100.0, 100.0), (130.0, 110.0));
            let far = path(&mut rng, (100.0, 100.0), (1100.0, 700.0));
            assert_eq!(near.last().unwrap().0, (130.0, 110.0));
            assert_eq!(far.last().unwrap().0, (1100.0, 700.0));
            assert!(total(&near) < total(&far));
            assert!(total(&far) < 1800);
            assert!(far.iter().all(|s| s.0.0 > -300.0 && s.0.0 < 1600.0));
            assert!(far.iter().all(|s| (7..=130).contains(&s.1)));
        }
        assert_eq!(path(&mut rng, (5.0, 5.0), (5.0, 5.0)), [((5.0, 5.0), 0)]);
    }

    #[test]
    fn speed_peaks_early() {
        let mut rng = Rng(7);
        let pts = segment(&mut rng, (0.0, 0.0), (1000.0, 0.0));
        let half = pts.iter().position(|s| s.0.0 >= 500.0).unwrap();
        assert!(half < pts.len() / 2);
    }

    #[test]
    fn rng_stays_in_range() {
        let mut rng = Rng::seeded();
        for _ in 0..1000 {
            let u = rng.unit();
            assert!((0.0..1.0).contains(&u));
            assert!(rng.around(2.0).abs() <= 3.0);
        }
    }
}
