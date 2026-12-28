//! Die Soundkarte selbst: ein PipeWire-Ausgabegerät „MONK Interface“.
//!
//! Alles, was irgendein Programm an die Karte schickt, wird vom Monitorabgriff
//! der Karte gelesen und gemessen – nie das, was gesendet werden *sollte*.
//! Kein root, das Standardgerät wird nicht verändert, und beim Beenden oder
//! Absturz entfernt PipeWire die Karte von selbst (`object.linger=false`).
use crate::feed::FeedReader;
use crate::state::*;
use anyhow::{Context, Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, spa, stream::StreamFlags};
use rtrb::RingBuffer;
use spa::param::audio::{AudioFormat, AudioInfoRaw};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

/// Eine zweite Instanz (anderer Port) bekommt eine eigene Karte.
fn node_name(port: u16) -> String {
    if port == DEFAULT_PORT { "monk_interface".into() } else { format!("monk_interface_{port}") }
}
const TONE_AMPLITUDE: f32 = 0.1; // −20 dBFS
const TONE_SECONDS: f32 = 0.6;

pub fn run(shared: Arc<Shared>) {
    pw::init();
    while !shared.quit.load(Relaxed) {
        let epoch = shared.epoch.load(Relaxed);
        if shared.unplugged.load(Relaxed) {
            offline(&shared, epoch, "Gerät abgezogen (simuliert)");
            wait_for_change(&shared, epoch);
            continue;
        }
        if let Err(e) = session(&shared, epoch) {
            offline(&shared, epoch, &format!("PipeWire nicht erreichbar: {e:#}"));
            std::thread::sleep(Duration::from_millis(700));
        }
    }
    offline(&shared, 0, "beendet");
}

fn offline(shared: &Shared, epoch: u64, why: &str) {
    *lock(&shared.app_feed) = None;
    *lock(&shared.card_feed) = None;
    *lock(&shared.device) = DeviceStatus { epoch, online: false, message: why.into() };
    let mut m = lock(&shared.meter);
    *m = Meter { sequence: m.sequence + 1, ..Default::default() };
}

fn wait_for_change(shared: &Shared, epoch: u64) {
    while !shared.quit.load(Relaxed) && shared.epoch.load(Relaxed) == epoch {
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn format_pod(channels: usize, rate: u32) -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(rate);
    info.set_channels(channels as u32);
    let mut pos = [0u32; 64];
    for (i, p) in pos.iter_mut().take(channels).enumerate() {
        *p = spa::sys::SPA_AUDIO_CHANNEL_AUX0 + i as u32;
    }
    info.set_position(pos);
    let obj = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &spa::pod::Value::Object(obj))
        .expect("Formatbeschreibung")
        .0
        .into_inner()
}

/// Ein Kartenleben: endet bei Einstellungswechsel, „Abziehen“ oder Verbindungsverlust.
fn session(shared: &Arc<Shared>, epoch: u64) -> Result<()> {
    let cfg = shared.settings();
    let (ch, rate, quantum) = (cfg.channels, cfg.rate, cfg.quantum);
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None).context("keine Verbindung")?;

    let failure: std::rc::Rc<std::cell::RefCell<Option<String>>> = Default::default();
    let _core_listener = {
        let (ml, failure) = (mainloop.clone(), failure.clone());
        core.add_listener_local()
            .error(move |id, _, res, msg| {
                *failure.borrow_mut() = Some(format!("Objekt {id}: {msg} ({res})"));
                ml.quit();
            })
            .register()
    };

    let card_name = node_name(cfg.port);
    let positions = (0..ch).map(|i| format!("AUX{i}")).collect::<Vec<_>>().join(",");
    let description = format!("MONK Interface {ch} ({})", cfg.bus.label());
    let _card: pw::node::Node = core.create_object(
        "adapter",
        &properties! {
            "factory.name" => "support.null-audio-sink",
            "node.name" => card_name.as_str(),
            "node.description" => description.as_str(),
            "node.nick" => "MONK Interface",
            "device.bus" => match cfg.bus { Bus::Usb => "usb", Bus::Pcie => "pci" },
            "device.icon-name" => "audio-card",
            "media.class" => "Audio/Sink",
            "audio.channels" => ch.to_string(),
            "audio.rate" => rate.to_string(),
            "audio.position" => format!("[{positions}]"),
            "node.force-rate" => rate.to_string(),
            "node.force-quantum" => quantum.to_string(),
            // Lautstärke und Mute der Karte sollen im Messwert sichtbar sein.
            "monitor.channel-volumes" => "true",
            // Nie von selbst zum Standardgerät werden.
            "priority.session" => "1",
            "priority.driver" => "1",
            "session.suspend-timeout-seconds" => "0",
            "object.linger" => "false",
        },
    )?;

    let common = |name: &str, desc: &str, category: &str| {
        properties! {
            "media.type" => "Audio",
            "media.category" => category,
            "media.role" => "Production",
            "media.name" => desc,
            "node.name" => name,
            "node.description" => desc,
            "target.object" => card_name.as_str(),
            "node.dont-reconnect" => "true",
            "node.force-rate" => rate.to_string(),
            "node.force-quantum" => quantum.to_string(),
            "state.restore-props" => "false",
            "state.restore-target" => "false",
        }
    };

    // --- Eingang: App-Strom, ALSA-Kernelkarte und Testton → Karte -------------
    let capacity = rate as usize * ch; // 1 s
    let (app_tx, app_rx) = RingBuffer::<f32>::new(capacity);
    let (card_tx, card_rx) = RingBuffer::<f32>::new(capacity);
    let ms = |ms: u32| (rate as usize * ms as usize / 1000).max(quantum as usize * 2);
    struct FeedCtx {
        shared: Arc<Shared>,
        app: FeedReader,
        card: FeedReader,
        ch: usize,
        rate: f32,
        tone_pos: u64,
        buf: Vec<f32>,
    }
    let feed_ctx = FeedCtx {
        shared: shared.clone(),
        app: FeedReader::new(app_rx, ch, ms(cfg.app_buffer_ms)),
        card: FeedReader::new(card_rx, ch, ms(20)),
        ch,
        rate: rate as f32,
        tone_pos: 0,
        buf: vec![0.0; 8192 * ch],
    };
    let feed = pw::stream::StreamRc::new(core.clone(), "monk_interface_input", common(&format!("{card_name}_input"), "MONK Interface Eingang", "Playback"))?;
    let _feed_listener = feed
        .add_local_listener_with_user_data(feed_ctx)
        .process(|stream, d| {
            let Some(mut b) = stream.dequeue_buffer() else { return };
            let want = b.requested() as usize;
            let stride = d.ch * 4;
            let data = &mut b.datas_mut()[0];
            let mut frames = 0;
            if let Some(bytes) = data.data() {
                frames = (bytes.len() / stride).min(8192);
                if want > 0 {
                    frames = frames.min(want);
                }
                let buf = &mut d.buf[..frames * d.ch];
                buf.fill(0.0);
                d.app.mix_into(buf, d.shared.drift_ppm.load(Relaxed), &d.shared.app_stats);
                d.card.mix_into(buf, 0, &d.shared.card_stats);
                if d.shared.tone.load(Relaxed) {
                    add_tone(buf, d.ch, d.rate, &mut d.tone_pos, &d.shared);
                } else if d.tone_pos != 0 {
                    d.tone_pos = 0;
                    d.shared.tone_channel.store(-1, Relaxed);
                }
                for (o, s) in bytes.chunks_exact_mut(4).zip(buf.iter()) {
                    o.copy_from_slice(&s.to_le_bytes());
                }
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as i32;
            *chunk.size_mut() = (frames * stride) as u32;
        })
        .register()?;

    // --- Messung am Monitorabgriff der Karte ----------------------------------
    struct MeterCtx {
        shared: Arc<Shared>,
        ch: usize,
        window: u32,
        acc: Meter,
        energy: [f64; MAX_CH],
        rng: u32,
        block: Vec<f32>,
    }
    let meter_ctx = MeterCtx {
        shared: shared.clone(),
        ch,
        window: rate / METER_HZ,
        acc: Meter { channels: ch, rate, ..Default::default() },
        energy: [0.0; MAX_CH],
        rng: 0x9E37_79B9,
        block: vec![0.0; 8192 * ch],
    };
    let mut props = common(&format!("{card_name}_meter"), "MONK Interface Messung", "Capture");
    props.insert("stream.capture.sink", "true");
    let meter = pw::stream::StreamRc::new(core.clone(), "monk_interface_meter", props)?;
    let _meter_listener = meter
        .add_local_listener_with_user_data(meter_ctx)
        .process(|stream, d| {
            let Some(mut b) = stream.dequeue_buffer() else { return };
            let data = &mut b.datas_mut()[0];
            let size = data.chunk().size() as usize;
            let offset = data.chunk().offset() as usize;
            let Some(bytes) = data.data() else { return };
            let bytes = &bytes[offset.min(bytes.len())..(offset + size).min(bytes.len())];
            let n = (bytes.len() / 4 / d.ch).min(8192) * d.ch;
            let block = &mut d.block[..n];
            for (o, s) in block.iter_mut().zip(bytes.chunks_exact(4)) {
                let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                *o = if v.is_finite() { v } else { 0.0 };
            }
            let p = d.shared.dropout_permille.load(Relaxed);
            if p > 0 {
                d.rng ^= d.rng << 13;
                d.rng ^= d.rng >> 17;
                d.rng ^= d.rng << 5;
                if d.rng % 1000 < p {
                    block.fill(0.0);
                    d.shared.dropouts.fetch_add(1, Relaxed);
                }
            }
            if let Ok(mut rec) = d.shared.recorder.try_lock()
                && let Some(tx) = rec.as_mut()
            {
                match tx.write_chunk_uninit(n) {
                    Ok(c) => {
                        c.fill_from_iter(block.iter().copied());
                    }
                    Err(_) => {
                        d.shared.rec_lost.fetch_add((n / d.ch) as u64, Relaxed);
                    }
                }
            }
            for f in block.chunks_exact(d.ch) {
                for (c, x) in f.iter().enumerate() {
                    let a = x.abs();
                    if a > d.acc.peak[c] {
                        d.acc.peak[c] = a;
                    }
                    d.energy[c] += (x * x) as f64;
                }
            }
            d.acc.frames += (n / d.ch) as u32;
            if d.acc.frames >= d.window
                && let Ok(mut out) = d.shared.meter.try_lock()
            {
                for c in 0..d.ch {
                    d.acc.rms[c] = (d.energy[c] / d.acc.frames as f64).sqrt() as f32;
                    d.acc.clip[c] = d.acc.peak[c] >= 1.0;
                }
                d.acc.sequence = out.sequence + 1;
                *out = d.acc;
                d.acc = Meter { channels: d.ch, rate: d.acc.rate, ..Default::default() };
                d.energy = [0.0; MAX_CH];
            }
        })
        .register()?;

    let pod = format_pod(ch, rate);
    let flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS;
    let mut p = [spa::pod::Pod::from_bytes(&pod).ok_or_else(|| anyhow!("Format"))?];
    meter.connect(spa::utils::Direction::Input, None, flags, &mut p)?;
    let mut p = [spa::pod::Pod::from_bytes(&pod).ok_or_else(|| anyhow!("Format"))?];
    feed.connect(spa::utils::Direction::Output, None, flags, &mut p)?;

    let first_seq = lock(&shared.meter).sequence;
    let started = Instant::now();
    let feeds = std::cell::RefCell::new(Some((app_tx, card_tx)));
    let timer = {
        let (shared, ml, failure) = (shared.clone(), mainloop.clone(), failure.clone());
        mainloop.loop_().add_timer(move |_| {
            if shared.quit.load(Relaxed) || shared.epoch.load(Relaxed) != epoch {
                ml.quit();
                return;
            }
            // „Online“ erst, wenn wirklich Audio durch die Karte läuft.
            if feeds.borrow().is_some() {
                if lock(&shared.meter).sequence > first_seq {
                    let (a, c) = feeds.borrow_mut().take().unwrap();
                    *lock(&shared.app_feed) = Some(Feed { tx: a, channels: ch, epoch });
                    *lock(&shared.card_feed) = Some(Feed { tx: c, channels: ch, epoch });
                    *lock(&shared.device) = DeviceStatus { epoch, online: true, message: "bereit".into() };
                } else if started.elapsed() > Duration::from_secs(4) {
                    *failure.borrow_mut() = Some("Karte startet nicht (läuft WirePlumber?)".into());
                    ml.quit();
                }
            }
        })
    };
    timer.update_timer(Some(Duration::from_millis(20)), Some(Duration::from_millis(20))).into_result()?;
    mainloop.run();

    let _ = (feed.disconnect(), meter.disconnect());
    offline(shared, epoch, "wird neu aufgebaut");
    match failure.borrow_mut().take() {
        Some(f) => Err(anyhow!(f)),
        None => Ok(()),
    }
}

/// Testton läuft reihum durch alle Ausgänge, mit weichen Flanken.
fn add_tone(buf: &mut [f32], ch: usize, rate: f32, pos: &mut u64, shared: &Shared) {
    let len = (rate * TONE_SECONDS) as u64;
    let fade = rate * 0.01;
    for f in buf.chunks_exact_mut(ch) {
        let (step, i) = ((*pos / len) as usize % ch, (*pos % len) as f32);
        let env = (i / fade).min((len as f32 - i) / fade).clamp(0.0, 1.0);
        // Die letzten 15 % sind Pause, damit der Wechsel sichtbar ist.
        let env = if i > len as f32 * 0.85 { 0.0 } else { env.min((len as f32 * 0.85 - i) / fade).max(0.0) };
        f[step] += (i / rate * 440.0 * std::f32::consts::TAU).sin() * TONE_AMPLITUDE * env;
        *pos += 1;
    }
    shared.tone_channel.store(((*pos / len) as usize % ch) as i32, Relaxed);
}
