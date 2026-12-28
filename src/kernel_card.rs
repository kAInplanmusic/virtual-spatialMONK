//! Echte ALSA-Kernelkarte „MONK“ (`aplay -l`, `hw:MONK`) über den im Kernel
//! enthaltenen Treiber `snd-aloop`. Programme spielen auf `hw:MONK,0`; hier wird
//! die Gegenseite gelesen. Weil wir zuerst öffnen, legt der Treiber Kanalzahl,
//! Rate und Format fest – andere Kanalzahlen lehnt er ab.
use crate::state::*;
use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

const EAGAIN: i32 = 11;
const CARD_DIR: &str = "/proc/asound/MONK";

pub fn run(shared: Arc<Shared>) {
    let mut last_error = String::new();
    while !shared.quit.load(Relaxed) {
        let epoch = shared.epoch.load(Relaxed);
        if !std::path::Path::new(CARD_DIR).exists() {
            shared.card_state.store(0, Relaxed);
        } else if shared.device_ready(epoch) {
            match capture(&shared, epoch) {
                Ok(()) => last_error.clear(),
                Err(e) => {
                    shared.card_state.store(2, Relaxed);
                    if e.to_string() != last_error {
                        last_error = e.to_string();
                        eprintln!("ALSA-Karte MONK: {last_error}");
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Programm, das gerade auf `hw:MONK` spielt?
pub fn in_use() -> bool {
    std::fs::read_to_string(format!("{CARD_DIR}/pcm0p/sub0/status")).is_ok_and(|s| s.contains("RUNNING"))
}

fn capture(shared: &Shared, epoch: u64) -> anyhow::Result<()> {
    let cfg = shared.settings();
    let ch = cfg.channels;
    let pcm = PCM::new("hw:MONK,1,0", Direction::Capture, true)?;
    {
        let hw = HwParams::any(&pcm)?;
        hw.set_access(Access::RWInterleaved)?;
        hw.set_format(match cfg.bits {
            16 => Format::S16LE,
            24 => Format::S24LE,
            _ => Format::S32LE,
        })?;
        hw.set_channels(ch as u32)?;
        hw.set_rate(cfg.rate, ValueOr::Nearest)?;
        hw.set_period_size_near(cfg.quantum as i64, ValueOr::Nearest)?;
        hw.set_buffer_size_near(cfg.quantum as i64 * 8)?;
        pcm.hw_params(&hw)?;
    }
    pcm.start()?;
    shared.card_state.store(1, Relaxed);
    let frames = cfg.quantum as usize;
    let mut out = vec![0f32; frames * ch];
    let mut i16s = vec![0i16; if cfg.bits == 16 { frames * ch } else { 0 }];
    let mut i32s = vec![0i32; if cfg.bits == 16 { 0 } else { frames * ch }];
    while !shared.quit.load(Relaxed) && shared.epoch.load(Relaxed) == epoch {
        if !pcm.wait(Some(200))? {
            continue;
        }
        let got = if cfg.bits == 16 {
            pcm.io_i16()?.readi(&mut i16s)
        } else {
            // SAFETY: S24LE und S32LE belegen je 4 Byte pro Sample.
            unsafe { pcm.io_unchecked::<i32>() }.readi(&mut i32s)
        };
        let n = match got {
            Ok(n) => n * ch,
            Err(e) if e.errno() == EAGAIN => continue,
            Err(e) => {
                pcm.try_recover(e, true)?;
                pcm.start().ok();
                shared.card_stats.underruns.fetch_add(1, Relaxed);
                continue;
            }
        };
        match cfg.bits {
            16 => out.iter_mut().zip(&i16s[..n]).for_each(|(o, s)| *o = *s as f32 / 32_768.0),
            24 => out.iter_mut().zip(&i32s[..n]).for_each(|(o, s)| *o = ((*s << 8) >> 8) as f32 / 8_388_608.0),
            _ => out.iter_mut().zip(&i32s[..n]).for_each(|(o, s)| *o = (*s as f64 / 2_147_483_648.0) as f32),
        }
        push(&shared.card_feed, &shared.card_stats, epoch, ch, out[..n].iter().copied());
    }
    Ok(())
}

/// Ganze Frames in einen Eingangspuffer legen; Überlauf wird gezählt.
pub fn push(feed: &std::sync::Mutex<Option<Feed>>, stats: &FeedStats, epoch: u64, ch: usize,
    samples: impl ExactSizeIterator<Item = f32>) -> bool {
    let mut g = lock(feed);
    let Some(f) = g.as_mut().filter(|f| f.epoch == epoch && f.channels == ch) else { return false };
    let n = samples.len();
    match f.tx.write_chunk_uninit(n) {
        Ok(c) => {
            c.fill_from_iter(samples);
        }
        Err(_) => {
            stats.dropped.fetch_add((n / ch) as u64, Relaxed);
        }
    }
    true
}
