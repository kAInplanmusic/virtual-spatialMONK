//! Leser eines Eingangspuffers auf dem Audio-Thread.
//!
//! Browser und Karte haben verschiedene Uhren. Solange der Pufferstand passt,
//! wird jedes Sample unverändert durchgereicht. Erst bei Abweichung zieht ein
//! sehr kleiner Ratenausgleich (max. 0,2 %) den Stand zurück.
use crate::state::{FeedStats, MAX_CH};
use rtrb::Consumer;
use std::sync::atomic::Ordering::Relaxed;

const MAX_CORRECTION: f64 = 0.002;

pub struct FeedReader {
    rx: Consumer<f32>,
    ch: usize,
    target: f64,
    running: bool,
    smooth: f64,
    correcting: bool,
    frac: f64,
    hist: [[f32; MAX_CH]; 4],
}

impl FeedReader {
    pub fn new(rx: Consumer<f32>, ch: usize, target_frames: usize) -> Self {
        FeedReader { rx, ch, target: target_frames.max(1) as f64, running: false, smooth: 0.0, correcting: false, frac: 0.0, hist: [[0.0; MAX_CH]; 4] }
    }
    fn fill(&self) -> usize {
        self.rx.slots() / self.ch
    }
    fn skip(&mut self, frames: usize) {
        if let Ok(c) = self.rx.read_chunk(frames * self.ch) {
            c.commit_all();
        }
    }
    fn shift_in(&mut self) -> bool {
        self.hist.rotate_left(1);
        match self.rx.read_chunk(self.ch) {
            Ok(c) => {
                let (a, b) = c.as_slices();
                self.hist[3][..a.len()].copy_from_slice(a);
                self.hist[3][a.len()..self.ch].copy_from_slice(b);
                c.commit_all();
                true
            }
            Err(_) => {
                self.hist[3] = [0.0; MAX_CH];
                false
            }
        }
    }
    /// Addiert `out.len() / ch` Frames auf `out` (verschachtelt). Keine Allokation.
    pub fn mix_into(&mut self, out: &mut [f32], drift_ppm: i32, stats: &FeedStats) {
        let fill = self.fill();
        stats.fill_frames.store(fill as u32, Relaxed);
        let frames = out.len() / self.ch;
        if !self.running {
            if (fill as f64) < self.target.max(frames as f64) {
                return;
            }
            self.running = true;
            self.correcting = false;
            self.frac = 0.0;
            self.hist = [[0.0; MAX_CH]; 4];
            self.smooth = fill as f64;
        }
        if fill as f64 > self.target * 4.0 + frames as f64 {
            // Stau (z. B. Browser hing): Altes verwerfen statt Verzug aufzubauen.
            let excess = fill - self.target as usize;
            self.skip(excess);
            stats.dropped.fetch_add(excess as u64, Relaxed);
            self.smooth = self.target;
        }
        self.smooth += (self.fill() as f64 - self.smooth) * 0.02;
        let err = (self.smooth - self.target) / self.target;
        if err.abs() > 0.4 {
            self.correcting = true;
        } else if err.abs() < 0.05 {
            self.correcting = false;
        }
        let mut ratio = 1.0 + drift_ppm as f64 * 1e-6;
        if self.correcting {
            ratio += (err * 0.004).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        } else if drift_ppm == 0 && self.frac != 0.0 {
            // Zurück auf ganze Samples gleiten, danach wieder bitgenau.
            ratio += (1.0 - self.frac).min(0.0005);
        }
        for f in out.chunks_exact_mut(self.ch) {
            if self.frac == 0.0 {
                for (o, x) in f.iter_mut().zip(&self.hist[1]) {
                    *o += x;
                }
            } else {
                let t = self.frac as f32;
                for (c, o) in f.iter_mut().enumerate() {
                    let [p, a, b, n] = [self.hist[0][c], self.hist[1][c], self.hist[2][c], self.hist[3][c]];
                    let (c1, c2, c3) = (0.5 * (b - p), p - 2.5 * a + 2.0 * b - 0.5 * n, 0.5 * (n - p) + 1.5 * (a - b));
                    *o += ((c3 * t + c2) * t + c1) * t + a;
                }
            }
            self.frac += ratio;
            if (self.frac - self.frac.round()).abs() < 1e-9 {
                self.frac = self.frac.round();
            }
            while self.frac >= 1.0 {
                self.frac -= 1.0;
                if !self.shift_in() {
                    stats.underruns.fetch_add(1, Relaxed);
                    self.running = false;
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    fn drive(ppm: i32, producer_ratio: f64, seconds: f64) -> (Vec<f32>, FeedStats) {
        let (mut tx, rx) = RingBuffer::new(48_000);
        let stats = FeedStats::default();
        let mut r = FeedReader::new(rx, 2, 2880);
        let (mut out, mut n, mut due) = (vec![], 0u32, 0.0);
        for _ in 0..(seconds * 48_000.0 / 480.0) as usize {
            due += 480.0 * producer_ratio;
            while (n as f64) < due {
                let _ = tx.push(n as f32);
                let _ = tx.push(-(n as f32));
                n += 1;
            }
            let mut b = [0.0; 960];
            r.mix_into(&mut b, ppm, &stats);
            out.extend_from_slice(&b);
        }
        (out, stats)
    }

    #[test]
    fn equal_clocks_are_bit_exact() {
        let (out, st) = drive(0, 1.0, 5.0);
        let start = out.iter().position(|x| *x == 1.0).unwrap();
        for (i, f) in out[start..].chunks_exact(2).enumerate() {
            assert_eq!(f, [(i + 1) as f32, -((i + 1) as f32)]);
        }
        assert_eq!(st.underruns.load(Relaxed), 0);
    }
    #[test]
    fn clock_drift_is_compensated_both_ways() {
        for ratio in [0.9990, 1.0010] {
            let (_, st) = drive(0, ratio, 120.0);
            assert_eq!(st.underruns.load(Relaxed), 0, "Aussetzer bei {ratio}");
            assert_eq!(st.dropped.load(Relaxed), 0, "Verlust bei {ratio}");
        }
    }
    #[test]
    fn starvation_is_counted_not_hidden() {
        let (_, st) = drive(0, 0.8, 5.0);
        assert!(st.underruns.load(Relaxed) > 0);
    }
}
