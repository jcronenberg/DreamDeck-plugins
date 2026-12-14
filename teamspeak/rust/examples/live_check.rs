//! Checks the session against a real server without Godot or sound devices.
//!
//! `cargo run --example live_check -- <address> tree` connects one client and prints the tree.
//! `cargo run --example live_check -- <address> full` connects two clients and exercises chat,
//! pokes, voice, mute, per-user volume and channel switching.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use dreamdeck_teamspeak::audio::{AudioSettings, FRAME_SIZE, SAMPLE_RATE};
use dreamdeck_teamspeak::session::{
    create_identity, AudioMode, Command, ConnState, ConnectConfig, SessionEvent, SessionHandle,
    Snapshot, TextTarget,
};
use tsclientlib::Identity;

struct Client {
    name: String,
    handle: SessionHandle,
    settings: Arc<AudioSettings>,
    snapshot: Option<Snapshot>,
    log: Vec<SessionEvent>,
}

impl Client {
    fn new(name: &str, address: &str) -> Result<Self> {
        let settings = Arc::new(AudioSettings::default());
        let handle = SessionHandle::spawn(settings.clone(), AudioMode::External)?;
        handle.send(Command::Connect(ConnectConfig {
            address: address.into(),
            nickname: name.into(),
            identity: create_identity(),
            ..Default::default()
        }));
        Ok(Self {
            name: name.into(),
            handle,
            settings,
            snapshot: None,
            log: Vec::new(),
        })
    }

    fn poll(&mut self) {
        for event in self.handle.events.try_iter() {
            match &event {
                SessionEvent::Tree(s) => self.snapshot = Some(s.clone()),
                SessionEvent::Talking { .. } => {}
                other => println!("[{}] {:?}", self.name, other),
            }
            self.log.push(event);
        }
    }

    fn own_id(&self) -> u16 {
        self.snapshot.as_ref().map(|s| s.own_client).unwrap_or(0)
    }

    fn connected(&self) -> bool {
        self.log.iter().any(|e| {
            matches!(
                e,
                SessionEvent::Status {
                    state: ConnState::Connected,
                    ..
                }
            )
        }) && self.snapshot.is_some()
    }
}

fn wait_for(
    clients: &mut [&mut Client],
    timeout: Duration,
    mut done: impl FnMut(&[&mut Client]) -> bool,
) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        for c in clients.iter_mut() {
            c.poll();
        }
        if done(clients) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn print_tree(snapshot: &Snapshot) {
    println!("Server: {}", snapshot.server_name);
    for channel in &snapshot.channels {
        println!(
            "{}# {} ({})",
            "  ".repeat(channel.depth as usize + 1),
            channel.name,
            channel.id
        );
        for client in snapshot.clients.iter().filter(|c| c.channel == channel.id) {
            println!(
                "{}- {} (id {}, in_muted {}, out_muted {})",
                "  ".repeat(channel.depth as usize + 2),
                client.name,
                client.id,
                client.input_muted,
                client.output_muted
            );
        }
    }
}

/// Feeds `seconds` of a tone into the capture pipeline at real-time pace while draining the
/// other client's playback, and returns the RMS heard by the listener.
fn talk(speaker: &mut Client, listener: &mut Client, seconds: f32, amplitude: f32) -> f32 {
    let frames = (seconds * SAMPLE_RATE as f32 / FRAME_SIZE as f32) as usize;
    let mut phase = 0.0_f32;
    let mut energy = 0.0_f64;
    let mut count = 0usize;
    let mut out = vec![0.0_f32; FRAME_SIZE * 2];
    let start = Instant::now();
    for i in 0..frames + 25 {
        if i < frames {
            let samples: Vec<f32> = (0..FRAME_SIZE)
                .map(|_| {
                    phase += 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32;
                    phase.sin() * amplitude
                })
                .collect();
            speaker.handle.capture.lock().unwrap().push_samples(samples);
        }
        out.fill(0.0);
        listener.handle.playback.lock().unwrap().fill(
            &mut out,
            2,
            listener.settings.output_muted(),
            1.0,
            1.0,
        );
        energy += out.iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
        count += out.len();
        speaker.poll();
        listener.poll();
        let next = start + Duration::from_millis(20 * (i as u64 + 1));
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    (energy / count as f64).sqrt() as f32
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let address = args.next().unwrap_or_else(|| "localhost".into());
    let mode = args.next().unwrap_or_else(|| "tree".into());

    let identity = create_identity();
    let parsed = Identity::new_from_str(&identity)?;
    if dreamdeck_teamspeak::session::identity_to_string(&parsed) != identity {
        bail!("Identity doesn't round-trip");
    }
    println!("Identity round-trip ok, level {}", parsed.level());

    let mut a = Client::new("dd-check-a", &address)?;
    if !wait_for(&mut [&mut a], Duration::from_secs(15), |c| c[0].connected()) {
        bail!("Client A didn't connect");
    }
    print_tree(a.snapshot.as_ref().unwrap());
    if mode == "tree" {
        return Ok(());
    }

    let mut b = Client::new("dd-check-b", &address)?;
    if !wait_for(&mut [&mut a, &mut b], Duration::from_secs(15), |c| {
        c[1].connected()
            && c[0]
                .snapshot
                .as_ref()
                .unwrap()
                .clients
                .iter()
                .any(|x| x.name == "dd-check-b")
    }) {
        bail!("Client B didn't connect or A didn't see it");
    }
    let a_id = a.own_id();
    let b_id = b.own_id();
    let a_uid = b
        .snapshot
        .as_ref()
        .unwrap()
        .clients
        .iter()
        .find(|c| c.id == a_id)
        .unwrap()
        .uid
        .clone();
    println!("A = {a_id}, B = {b_id}, A uid = {a_uid}");

    // Chat: channel and private, both directions.
    a.handle.send(Command::SendText {
        target: TextTarget::Channel,
        text: "channel check".into(),
    });
    b.handle.send(Command::SendText {
        target: TextTarget::Client(a_id),
        text: "private check".into(),
    });
    b.handle.send(Command::Poke {
        client: a_id,
        text: "poke check".into(),
    });
    let ok = wait_for(&mut [&mut a, &mut b], Duration::from_secs(5), |c| {
        let got = |c: &Client, f: &dyn Fn(&SessionEvent) -> bool| c.log.iter().any(f);
        got(
            c[1],
            &|e| matches!(e, SessionEvent::Text { target: TextTarget::Channel, text, .. } if text == "channel check"),
        ) && got(
            c[0],
            &|e| matches!(e, SessionEvent::Text { target: TextTarget::Client(_), text, .. } if text == "private check"),
        ) && got(
            c[0],
            &|e| matches!(e, SessionEvent::Poke { text, .. } if text == "poke check"),
        )
    });
    println!("Chat and poke delivered: {ok}");
    let echoes: Vec<_> = a
        .log
        .iter()
        .chain(b.log.iter())
        .filter(|e| matches!(e, SessionEvent::Text { .. }))
        .collect();
    println!("Text events seen (both clients): {echoes:#?}");

    // Voice needs a channel without a talk power requirement; use an empty one.
    let snapshot = a.snapshot.clone().unwrap();
    let occupied = |id: u64| snapshot.clients.iter().any(|c| c.channel == id);
    let Some(voice_channel) = snapshot
        .channels
        .iter()
        .find(|c| !occupied(c.id) && !c.has_password && c.needed_talk_power == 0)
        .cloned()
    else {
        bail!("No empty channel without talk power requirement");
    };
    a.handle.send(Command::JoinChannel(voice_channel.id));
    b.handle.send(Command::JoinChannel(voice_channel.id));
    let both = wait_for(&mut [&mut a, &mut b], Duration::from_secs(5), |c| {
        c[0].snapshot
            .as_ref()
            .unwrap()
            .clients
            .iter()
            .filter(|x| x.channel == voice_channel.id)
            .count()
            == 2
    });
    println!("Both joined \"{}\" for voice: {both}", voice_channel.name);

    // Voice with noise suppression off, so the test tone isn't treated as noise.
    a.settings.set_noise_suppression(false);
    let rms = talk(&mut a, &mut b, 1.5, 0.3);
    let talked = b
        .log
        .iter()
        .any(|e| matches!(e, SessionEvent::Talking { client, talking: true } if *client == a_id));
    let stopped = b
        .log
        .iter()
        .any(|e| matches!(e, SessionEvent::Talking { client, talking: false } if *client == a_id));
    let own_talking = a
        .log
        .iter()
        .any(|e| matches!(e, SessionEvent::Talking { client, talking: true } if *client == a_id));
    println!("Voice: B heard rms {rms:.4}, B saw A talking {talked}, then stop {stopped}, A saw itself talking {own_talking}");

    // Below the threshold nothing is sent. Drain what's left of the tone first.
    talk(&mut a, &mut b, 0.0, 0.0);
    let talking_events = a.log.len();
    let rms_quiet = talk(&mut a, &mut b, 1.0, 0.0005);
    let talked_quiet = a.log[talking_events..]
        .iter()
        .any(|e| matches!(e, SessionEvent::Talking { talking: true, .. }));
    println!("Quiet input: A started talking {talked_quiet}");
    println!(
        "Quiet input (below threshold {} dB): B heard rms {rms_quiet:.5}",
        a.settings.threshold_db()
    );

    // White noise level on the meter, without and with noise suppression.
    for ns in [false, true] {
        a.settings.set_noise_suppression(ns);
        let mut seed = 12345_u32;
        let mut levels = Vec::new();
        for _ in 0..100 {
            let noise: Vec<f32> = (0..FRAME_SIZE)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.2 - 0.1
                })
                .collect();
            a.handle.capture.lock().unwrap().push_samples(noise);
            levels.push(a.settings.input_level_db());
        }
        let settled = &levels[50..];
        println!(
            "White noise, suppression {ns}: meter {:.1} dB (frames 50..100)",
            settled.iter().sum::<f32>() / settled.len() as f32
        );
    }
    talk(&mut a, &mut b, 0.0, 0.0);

    // Noise suppression on a tone: report the level the meter shows.
    a.settings.set_noise_suppression(true);
    let rms_ns = talk(&mut a, &mut b, 1.5, 0.3);
    println!(
        "With noise suppression: B heard rms {rms_ns:.4}, A meter {:.1} dB",
        a.settings.input_level_db()
    );
    a.settings.set_noise_suppression(false);

    // Per-user volume.
    b.handle.send(Command::SetClientVolume {
        uid: a_uid.clone(),
        volume: 0.25,
    });
    std::thread::sleep(Duration::from_millis(200));
    let rms_quarter = talk(&mut a, &mut b, 1.5, 0.3);
    println!(
        "Volume 0.25: B heard rms {rms_quarter:.4} (ratio {:.2})",
        rms_quarter / rms
    );
    b.handle.send(Command::SetClientVolume {
        uid: a_uid.clone(),
        volume: 1.0,
    });

    // Mute: server state and no audio.
    a.handle.send(Command::SetInputMuted(true));
    let muted_seen = wait_for(&mut [&mut a, &mut b], Duration::from_secs(5), |c| {
        c[1].snapshot
            .as_ref()
            .unwrap()
            .clients
            .iter()
            .any(|x| x.id == a_id && x.input_muted)
    });
    let rms_muted = talk(&mut a, &mut b, 1.0, 0.3);
    println!("Mic muted: B sees input_muted {muted_seen}, B heard rms {rms_muted:.5}");
    a.handle.send(Command::SetInputMuted(false));

    // Deafen: server state and B hears nothing.
    b.handle.send(Command::SetOutputMuted(true));
    let deaf_seen = wait_for(&mut [&mut a, &mut b], Duration::from_secs(5), |c| {
        c[0].snapshot
            .as_ref()
            .unwrap()
            .clients
            .iter()
            .any(|x| x.id == b_id && x.output_muted)
    });
    let rms_deaf = talk(&mut a, &mut b, 1.0, 0.3);
    println!("B deafened: A sees output_muted {deaf_seen}, B heard rms {rms_deaf:.5}");
    b.handle.send(Command::SetOutputMuted(false));

    // Deafened with the microphone open: others should still hear us.
    a.handle.send(Command::SetOutputMuted(true));
    let a_deaf_seen = wait_for(&mut [&mut a, &mut b], Duration::from_secs(5), |c| {
        c[1].snapshot
            .as_ref()
            .unwrap()
            .clients
            .iter()
            .any(|x| x.id == a_id && x.output_muted)
    });
    let log_start = b.log.len();
    let rms_a_deaf = talk(&mut a, &mut b, 1.0, 0.3);
    let b_saw_talking = b.log[log_start..]
        .iter()
        .any(|e| matches!(e, SessionEvent::Talking { client, talking: true } if *client == a_id));
    println!(
        "A deafened, mic open: B sees output_muted {a_deaf_seen}, B saw A talking {b_saw_talking}, B heard rms {rms_a_deaf:.5}"
    );
    a.handle.send(Command::SetOutputMuted(false));

    // Channel switch to an empty channel, so nobody else on the server is bothered.
    let snapshot = a.snapshot.clone().unwrap();
    let occupied = |id: u64| snapshot.clients.iter().any(|c| c.channel == id);
    if let Some(target) = snapshot
        .channels
        .iter()
        .rev()
        .find(|c| !occupied(c.id) && !c.has_password)
    {
        a.handle.send(Command::JoinChannel(target.id));
        let moved = wait_for(&mut [&mut a, &mut b], Duration::from_secs(5), |c| {
            c[1].snapshot
                .as_ref()
                .unwrap()
                .clients
                .iter()
                .any(|x| x.id == a_id && x.channel == target.id)
        });
        println!("A joined \"{}\": B sees it {moved}", target.name);
    }

    // Disconnect: B sees A leave.
    a.handle.send(Command::Disconnect);
    let left = wait_for(&mut [&mut a, &mut b], Duration::from_secs(5), |c| {
        !c[1]
            .snapshot
            .as_ref()
            .unwrap()
            .clients
            .iter()
            .any(|x| x.id == a_id)
    });
    println!("A disconnected, B saw it leave: {left}");
    Ok(())
}
