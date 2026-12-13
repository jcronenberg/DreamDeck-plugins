//! Measures output-to-input latency through the plugin's real audio streams.
//!
//! Needs the output device looped back into the input device, e.g. a PulseAudio null sink as the
//! default output and its monitor as the default input:
//! `cargo run --release --example latency_check -- [input device] [output device]`

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use dreamdeck_teamspeak::audio::{
    open_input, open_output, AudioSettings, CapturePipeline, LoopbackBuffer, Playback,
    StreamFailed, DEFAULT_DEVICE, SAMPLE_RATE,
};
use tokio::sync::mpsc;

const HEARD_DB: f32 = -30.0;
const SILENT_DB: f32 = -60.0;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let input = args.next().unwrap_or_else(|| DEFAULT_DEVICE.into());
    let output = args.next().unwrap_or_else(|| DEFAULT_DEVICE.into());

    let settings = Arc::new(AudioSettings::default());
    settings.set_noise_suppression(false);
    // The loopback buffer doubles as a way to inject a test tone into the output.
    let tone_in = LoopbackBuffer::default();
    let (sender, _receiver) = mpsc::channel(1024);
    let capture = Arc::new(Mutex::new(CapturePipeline::new(
        settings.clone(),
        sender,
        LoopbackBuffer::default(),
    )?));
    let playback = Arc::new(Mutex::new(Playback::new(tone_in.clone())));
    let failed = StreamFailed::default();
    let _output = open_output(&output, playback, settings.clone(), failed.clone())?;
    let _input = open_input(&input, capture, failed)?;
    std::thread::sleep(Duration::from_secs(1));

    let mut results = Vec::new();
    for _ in 0..5 {
        let quiet_since = Instant::now();
        while settings.input_level_db() > SILENT_DB {
            if quiet_since.elapsed() > Duration::from_secs(10) {
                bail!("Input never got quiet");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let samples = SAMPLE_RATE as usize / 5;
        let start = Instant::now();
        tone_in.lock().unwrap().extend((0..samples).map(|i| {
            (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32).sin() * 0.3
        }));
        while settings.input_level_db() < HEARD_DB {
            if start.elapsed() > Duration::from_secs(10) {
                bail!("Tone never arrived at the input");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let latency = start.elapsed();
        println!("latency {} ms", latency.as_millis());
        results.push(latency.as_millis());
        std::thread::sleep(Duration::from_millis(500));
    }
    results.sort();
    println!("median {} ms", results[results.len() / 2]);
    Ok(())
}
