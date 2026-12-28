//! Gemeinsamer Zustand: gewünschte Einstellungen, Messwerte, App-Status.
use rtrb::Producer;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Die vier Betriebsarten. Mehr kann die Karte bewusst nicht.
pub const MODES: [usize; 4] = [12, 16, 24, 32];
pub const MAX_CH: usize = 32;
pub const RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
pub const BITS: [u32; 3] = [16, 24, 32];
/// Gleiche Schwelle wie `postRouterMeter.ts` in audioMONASTRY (−72 dBFS).
pub const ACTIVE_PEAK: f32 = 0.000_251_188_64;
/// Messtakt der Rückmeldung.
pub const METER_HZ: u32 = 30;
pub const DEFAULT_PORT: u16 = 47040;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bus {
    Usb,
    Pcie,
}
impl Bus {
    pub fn label(self) -> &'static str {
        match self {
            Bus::Usb => "USB",
            Bus::Pcie => "PCIe",
        }
    }
    /// Puffergrößen des Profils (Frames).
    pub fn quanta(self) -> &'static [u32] {
        match self {
            Bus::Usb => &[128, 256, 512, 1024, 2048],
            Bus::Pcie => &[32, 64, 128, 256, 512, 1024, 2048],
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub channels: usize,
    pub rate: u32,
    pub bits: u32,
    pub quantum: u32,
    pub bus: Bus,
    pub port: u16,
    /// Puffer für den Datenstrom der Browser-App (ms).
    pub app_buffer_ms: u32,
    /// Zusätzlich erlaubte Web-Adressen (Origin) der App.
    pub allowed_origins: Vec<String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            channels: 16,
            rate: 48_000,
            bits: 24,
            quantum: 512,
            bus: Bus::Usb,
            port: DEFAULT_PORT,
            app_buffer_ms: 60,
            allowed_origins: vec!["https://audiomonastry.de".into(), "https://www.audiomonastry.de".into()],
        }
    }
}
impl Settings {
    pub fn sanitize(mut self) -> Self {
        let d = Settings::default();
        if !MODES.contains(&self.channels) {
            self.channels = d.channels;
        }
        if !RATES.contains(&self.rate) {
            self.rate = d.rate;
        }
        if !BITS.contains(&self.bits) {
            self.bits = d.bits;
        }
        if !self.bus.quanta().contains(&self.quantum) {
            self.quantum = d.quantum;
        }
        self.app_buffer_ms = self.app_buffer_ms.clamp(20, 400);
        self
    }
    fn path() -> Option<std::path::PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
        Some(base.join("monk-interface/config.json"))
    }
    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default()
            .sanitize()
    }
    pub fn save(&self) {
        let Some(p) = Self::path() else { return };
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        if let Err(e) = std::fs::write(&p, serde_json::to_string_pretty(self).unwrap()) {
            eprintln!("Einstellungen nicht gespeichert: {e}");
        }
    }
    /// Nur diese Änderungen erfordern einen Neuaufbau der Karte.
    pub fn needs_rebuild(&self, o: &Settings) -> bool {
        (self.channels, self.rate, self.bits, self.quantum, self.bus, self.app_buffer_ms)
            != (o.channels, o.rate, o.bits, o.quantum, o.bus, o.app_buffer_ms)
    }
}

/// Raum: kommt live aus audioMONASTRY, sonst aus `assets/layouts.json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Speaker {
    pub id: String,
    pub x: f32,
    pub y: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Room {
    pub width_m: f32,
    pub depth_m: f32,
    pub listener: Point,
    /// Index = Ausgangskanal; `None` = Ausgang ohne Lautsprecher.
    pub speakers: Vec<Option<Speaker>>,
}
impl Room {
    pub fn default_for(channels: usize) -> Room {
        #[derive(Deserialize)]
        struct Layout {
            channels: usize,
            #[serde(flatten)]
            room: Room,
        }
        #[derive(Deserialize)]
        struct File {
            layouts: Vec<Layout>,
        }
        static F: OnceLock<File> = OnceLock::new();
        let f = F.get_or_init(|| serde_json::from_str(include_str!("../assets/layouts.json")).expect("layouts.json"));
        f.layouts.iter().find(|l| l.channels == channels).expect("Modus").room.clone()
    }
    pub fn valid_for(&self, channels: usize) -> bool {
        let ok = |v: f32, half: f32| v.is_finite() && v.abs() <= half + 0.001;
        (1.0..=100.0).contains(&self.width_m)
            && (1.0..=100.0).contains(&self.depth_m)
            && self.speakers.len() == channels
            && ok(self.listener.x, self.width_m / 2.0)
            && ok(self.listener.y, self.depth_m / 2.0)
            && self.speakers.iter().flatten().all(|s| {
                s.id.len() <= 64 && ok(s.x, self.width_m / 2.0) && ok(s.y, self.depth_m / 2.0)
            })
    }
}

#[derive(Clone, Copy)]
pub struct Meter {
    pub sequence: u64,
    pub channels: usize,
    pub rate: u32,
    pub frames: u32,
    pub peak: [f32; MAX_CH],
    pub rms: [f32; MAX_CH],
    /// Rohwert der Karte: Übersteuerung im Messfenster.
    pub clip: [bool; MAX_CH],
}
impl Default for Meter {
    fn default() -> Self {
        Meter { sequence: 0, channels: 0, rate: 0, frames: 0, peak: [0.0; MAX_CH], rms: [0.0; MAX_CH], clip: [false; MAX_CH] }
    }
}
impl Meter {
    pub fn active(&self, c: usize) -> bool {
        self.peak[c] >= ACTIVE_PEAK
    }
}

#[derive(Clone, Default)]
pub struct DeviceStatus {
    pub epoch: u64,
    pub online: bool,
    pub message: String,
}

#[derive(Clone, Default)]
pub struct AppStatus {
    pub connected: bool,
    pub origin: String,
    /// Web-Adresse, die auf Erlaubnis wartet.
    pub pending_origin: Option<String>,
    pub denied: Vec<String>,
}

/// Zähler eines Eingangs (App-Strom bzw. ALSA-Karte).
#[derive(Default)]
pub struct FeedStats {
    pub fill_frames: AtomicU32,
    pub underruns: AtomicU64,
    pub dropped: AtomicU64,
}

/// Eingangspuffer; wird bei jedem Neuaufbau der Karte ersetzt.
pub struct Feed {
    pub tx: Producer<f32>,
    pub channels: usize,
    pub epoch: u64,
}

pub struct Shared {
    settings: Mutex<Settings>,
    /// Steigt bei jedem nötigen Neuaufbau.
    pub epoch: AtomicU64,
    pub quit: AtomicBool,
    pub device: Mutex<DeviceStatus>,
    pub room: Mutex<Room>,
    pub meter: Mutex<Meter>,
    pub app: Mutex<AppStatus>,
    pub app_feed: Mutex<Option<Feed>>,
    pub card_feed: Mutex<Option<Feed>>,
    pub app_stats: FeedStats,
    pub card_stats: FeedStats,
    /// ALSA-Kernelkarte: 0 = fehlt, 1 = bereit, 2 = Fehler.
    pub card_state: AtomicU32,
    pub recorder: Mutex<Option<Producer<f32>>>,
    pub rec_lost: AtomicU64,
    // Testfunktionen
    pub tone: AtomicBool,
    pub tone_channel: AtomicI32,
    pub unplugged: AtomicBool,
    /// Aussetzer je 1000 Blöcke.
    pub dropout_permille: AtomicU32,
    pub dropouts: AtomicU64,
    pub drift_ppm: AtomicI32,
}

/// Mutex ohne Vergiftung: ein Absturz eines Fensters stoppt nicht die Karte.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    pub fn new(settings: Settings) -> Self {
        Shared {
            room: Mutex::new(Room::default_for(settings.channels)),
            settings: Mutex::new(settings),
            epoch: AtomicU64::new(1),
            quit: AtomicBool::new(false),
            device: Default::default(),
            meter: Default::default(),
            app: Default::default(),
            app_feed: Default::default(),
            card_feed: Default::default(),
            app_stats: Default::default(),
            card_stats: Default::default(),
            card_state: AtomicU32::new(0),
            recorder: Default::default(),
            rec_lost: AtomicU64::new(0),
            tone: AtomicBool::new(false),
            tone_channel: AtomicI32::new(-1),
            unplugged: AtomicBool::new(false),
            dropout_permille: AtomicU32::new(0),
            dropouts: AtomicU64::new(0),
            drift_ppm: AtomicI32::new(0),
        }
    }
    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }
    /// Einstellungen ändern; baut die Karte nur bei Bedarf neu auf.
    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> u64 {
        let mut s = lock(&self.settings);
        let old = s.clone();
        f(&mut s);
        *s = s.clone().sanitize();
        if s.channels != old.channels {
            *lock(&self.room) = Room::default_for(s.channels);
        }
        if s.needs_rebuild(&old) {
            self.epoch.fetch_add(1, Relaxed);
        }
        self.epoch.load(Relaxed)
    }
    pub fn set_unplugged(&self, on: bool) {
        if self.unplugged.swap(on, Relaxed) != on {
            self.epoch.fetch_add(1, Relaxed);
        }
    }
    pub fn device_ready(&self, epoch: u64) -> bool {
        let d = lock(&self.device);
        d.online && d.epoch == epoch
    }
    /// Verzug App-Datenstrom → Messung (aus echten Pufferständen gerechnet).
    pub fn app_latency_ms(&self) -> f32 {
        let s = self.settings();
        (self.app_stats.fill_frames.load(Relaxed) + 2 * s.quantum) as f32 * 1000.0 / s.rate as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_four_modes() {
        for ch in [0, 2, 8, 13, 18, 33, 40] {
            assert!(MODES.contains(&Settings { channels: ch, ..Default::default() }.sanitize().channels));
        }
    }
    #[test]
    fn rooms_are_rectangular_and_complete() {
        for ch in MODES {
            let r = Room::default_for(ch);
            assert!(r.valid_for(ch));
            for s in r.speakers.iter().flatten() {
                let on_wall = (s.x.abs() - r.width_m / 2.0).abs() < 1e-4 || (s.y.abs() - r.depth_m / 2.0).abs() < 1e-4;
                assert!(on_wall, "{} steht nicht an der Wand", s.id);
            }
        }
    }
}
