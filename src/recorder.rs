//! Aufnahme aller Ausgänge als eine Mehrkanal-WAV (über 4 GB automatisch RF64).
use crate::state::*;
use rtrb::{Consumer, RingBuffer};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::Duration;

const HEADER: u64 = 12 + 36 + 48 + 8; // RIFF, JUNK/ds64, fmt, data

pub struct Recorder {
    pub path: PathBuf,
    pub frames: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    pub epoch: u64,
    pub rate: u32,
    thread: JoinHandle<std::io::Result<()>>,
}

fn header(ch: u16, rate: u32, bits: u16, data: u64) -> Vec<u8> {
    let align = ch * bits / 8;
    let big = data + HEADER > u32::MAX as u64;
    let size32 = |v: u64| if big { u32::MAX } else { v as u32 };
    let mut h = Vec::with_capacity(HEADER as usize);
    h.extend(if big { b"RF64" } else { b"RIFF" });
    h.extend(size32(data + HEADER - 8).to_le_bytes());
    h.extend(b"WAVE");
    h.extend(if big { b"ds64" } else { b"JUNK" });
    h.extend(28u32.to_le_bytes());
    h.extend((data + HEADER - 8).to_le_bytes());
    h.extend(data.to_le_bytes());
    h.extend((data / align as u64).to_le_bytes());
    h.extend(0u32.to_le_bytes());
    h.extend(b"fmt ");
    h.extend(40u32.to_le_bytes());
    h.extend(0xFFFEu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
    h.extend(ch.to_le_bytes());
    h.extend(rate.to_le_bytes());
    h.extend((rate * align as u32).to_le_bytes());
    h.extend(align.to_le_bytes());
    h.extend(bits.to_le_bytes());
    h.extend(22u16.to_le_bytes());
    h.extend(bits.to_le_bytes());
    h.extend(0u32.to_le_bytes()); // keine Kino-Kanalpositionen: Ausgang 1..N
    h.extend([1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    h.extend(b"data");
    h.extend(size32(data).to_le_bytes());
    h
}

fn encode(out: &mut Vec<u8>, bits: u32, x: f32) {
    let v = x as f64;
    match bits {
        16 => out.extend(((v * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16).to_le_bytes()),
        24 => out.extend(&((v * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32).to_le_bytes()[..3]),
        _ => out.extend(((v * 2_147_483_648.0).round().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32).to_le_bytes()),
    }
}

impl Recorder {
    pub fn start(shared: &Shared, path: PathBuf) -> std::io::Result<Recorder> {
        let (s, epoch) = (shared.settings(), shared.epoch.load(Relaxed));
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut file = File::create_new(&path)?;
        file.write_all(&header(s.channels as u16, s.rate, s.bits as u16, 0))?;
        let (tx, rx) = RingBuffer::new(s.rate as usize * s.channels * 2);
        let (stop, frames) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let thread = {
            let (stop, frames) = (stop.clone(), frames.clone());
            std::thread::spawn(move || write_loop(file, rx, s, stop, frames))
        };
        shared.rec_lost.store(0, Relaxed);
        *lock(&shared.recorder) = Some(tx);
        Ok(Recorder { path, frames, stop, epoch, rate: shared.settings().rate, thread })
    }
    pub fn finish(self, shared: &Shared) -> std::io::Result<PathBuf> {
        *lock(&shared.recorder) = None;
        self.stop.store(true, Relaxed);
        self.thread.join().map_err(|_| std::io::Error::other("Aufnahme abgebrochen"))??;
        Ok(self.path)
    }
}

fn write_loop(file: File, mut rx: Consumer<f32>, s: Settings, stop: Arc<AtomicBool>, frames: Arc<AtomicU64>) -> std::io::Result<()> {
    let mut w = BufWriter::with_capacity(1 << 20, file);
    let mut bytes = Vec::new();
    let mut data = 0u64;
    loop {
        let last = stop.load(Relaxed);
        let n = rx.slots() / s.channels * s.channels;
        if let Ok(c) = rx.read_chunk(n) {
            bytes.clear();
            let (a, b) = c.as_slices();
            a.iter().chain(b).for_each(|x| encode(&mut bytes, s.bits, *x));
            c.commit_all();
            w.write_all(&bytes)?;
            data += bytes.len() as u64;
            frames.fetch_add((n / s.channels) as u64, Relaxed);
        }
        if last {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    w.flush()?;
    let mut f = w.into_inner().map_err(|e| e.into_error())?;
    f.seek(SeekFrom::Start(0))?;
    f.write_all(&header(s.channels as u16, s.rate, s.bits as u16, data))?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_sizes() {
        assert_eq!(header(32, 192_000, 24, 0).len() as u64, HEADER);
        assert_eq!(&header(32, 192_000, 24, 1 << 20)[..4], b"RIFF");
        let big = header(32, 192_000, 24, 5 << 30);
        assert_eq!((&big[..4], &big[12..16]), (&b"RF64"[..], &b"ds64"[..]));
    }
    #[test]
    fn encoding_clamps() {
        let mut o = vec![];
        encode(&mut o, 24, 2.0);
        encode(&mut o, 24, -1.0);
        assert_eq!(o, [0xFF, 0xFF, 0x7F, 0, 0, 0x80]);
    }
}
