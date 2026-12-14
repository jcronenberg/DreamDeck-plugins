use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{anyhow, bail, Context, Result};
use audiopus::coder::{Decoder, Encoder};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, Host, SampleFormat, SizedSample, Stream, StreamConfig, SupportedBufferSize,
};
use nnnoiseless::DenoiseState;
use tokio::sync::mpsc;
use tsclientlib::audio::AudioHandler;
use tsclientlib::ClientId;
use tsproto_packets::packets::{AudioData, CodecType, InAudioBuf, OutAudio, OutPacket};

pub const SAMPLE_RATE: u32 = 48000;
/// 20 ms of mono audio, the frame size TeamSpeak clients send.
pub const FRAME_SIZE: usize = 960;
/// Decoded TeamSpeak audio is always interleaved stereo.
const PLAYBACK_CHANNELS: usize = 2;
const MAX_OPUS_FRAME_SIZE: usize = 1275;
/// Frames voice activation stays open after the level drops below the threshold,
/// so word endings and short pauses aren't cut off.
const VAD_HOLD_FRAMES: u32 = 20;
/// The device name that selects the system default.
pub const DEFAULT_DEVICE: &str = "Default";
/// Level reported while there is no input.
pub const SILENCE_DB: f32 = -100.0;
/// Loopback audio beyond this is dropped, so clock drift between the devices can't build up delay.
const MAX_LOOPBACK_SAMPLES: usize = SAMPLE_RATE as usize / 5;

/// Our own encoded and decoded voice, played back locally for the microphone test.
/// Locks without panicking on a poisoned mutex: one panic shouldn't take the audio callbacks and
/// the session down with it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub type LoopbackBuffer = Arc<Mutex<VecDeque<f32>>>;

/// Settings and state shared lock-free between the audio callbacks, the session and Godot.
pub struct AudioSettings {
    threshold_db: AtomicU32,
    noise_suppression: AtomicBool,
    input_muted: AtomicBool,
    output_muted: AtomicBool,
    input_level_db: AtomicU32,
    talking: AtomicBool,
    loopback: AtomicBool,
    input_gain: AtomicU32,
    output_volume: AtomicU32,
    sound_volume: AtomicU32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            threshold_db: AtomicU32::new((-50.0_f32).to_bits()),
            noise_suppression: AtomicBool::new(true),
            input_muted: AtomicBool::new(false),
            output_muted: AtomicBool::new(false),
            input_level_db: AtomicU32::new(SILENCE_DB.to_bits()),
            talking: AtomicBool::new(false),
            loopback: AtomicBool::new(false),
            input_gain: AtomicU32::new(1.0_f32.to_bits()),
            output_volume: AtomicU32::new(1.0_f32.to_bits()),
            sound_volume: AtomicU32::new(1.0_f32.to_bits()),
        }
    }
}

impl AudioSettings {
    pub fn threshold_db(&self) -> f32 {
        f32::from_bits(self.threshold_db.load(Ordering::Relaxed))
    }
    pub fn set_threshold_db(&self, db: f32) {
        self.threshold_db.store(db.to_bits(), Ordering::Relaxed);
    }
    pub fn noise_suppression(&self) -> bool {
        self.noise_suppression.load(Ordering::Relaxed)
    }
    pub fn set_noise_suppression(&self, enabled: bool) {
        self.noise_suppression.store(enabled, Ordering::Relaxed);
    }
    pub fn input_muted(&self) -> bool {
        self.input_muted.load(Ordering::Relaxed)
    }
    pub fn set_input_muted(&self, muted: bool) {
        self.input_muted.store(muted, Ordering::Relaxed);
    }
    pub fn output_muted(&self) -> bool {
        self.output_muted.load(Ordering::Relaxed)
    }
    pub fn set_output_muted(&self, muted: bool) {
        self.output_muted.store(muted, Ordering::Relaxed);
    }
    pub fn input_level_db(&self) -> f32 {
        f32::from_bits(self.input_level_db.load(Ordering::Relaxed))
    }
    fn set_input_level_db(&self, db: f32) {
        self.input_level_db.store(db.to_bits(), Ordering::Relaxed);
    }
    pub fn talking(&self) -> bool {
        self.talking.load(Ordering::Relaxed)
    }
    fn set_talking(&self, talking: bool) {
        self.talking.store(talking, Ordering::Relaxed);
    }
    pub fn loopback(&self) -> bool {
        self.loopback.load(Ordering::Relaxed)
    }
    pub fn set_loopback(&self, enabled: bool) {
        self.loopback.store(enabled, Ordering::Relaxed);
    }
    /// Microphone amplification, 1.0 is unchanged.
    pub fn input_gain(&self) -> f32 {
        f32::from_bits(self.input_gain.load(Ordering::Relaxed))
    }
    pub fn set_input_gain(&self, gain: f32) {
        self.input_gain
            .store(gain.max(0.0).to_bits(), Ordering::Relaxed);
    }
    /// Volume of everything played back, 1.0 is unchanged.
    pub fn output_volume(&self) -> f32 {
        f32::from_bits(self.output_volume.load(Ordering::Relaxed))
    }
    pub fn set_output_volume(&self, volume: f32) {
        self.output_volume
            .store(volume.max(0.0).to_bits(), Ordering::Relaxed);
    }
    /// Volume of the notification sounds, separate from [`Self::output_volume`]; 1.0 is unchanged.
    pub fn sound_volume(&self) -> f32 {
        f32::from_bits(self.sound_volume.load(Ordering::Relaxed))
    }
    pub fn set_sound_volume(&self, volume: f32) {
        self.sound_volume
            .store(volume.max(0.0).to_bits(), Ordering::Relaxed);
    }
}

/// Turns 48 kHz mono microphone samples into Opus voice packets:
/// noise suppression, then voice activation, then encoding.
pub struct CapturePipeline {
    settings: Arc<AudioSettings>,
    sender: mpsc::Sender<OutPacket>,
    encoder: Encoder,
    decoder: Decoder,
    loopback: LoopbackBuffer,
    decoded: Vec<f32>,
    denoise: Box<DenoiseState<'static>>,
    pending: Vec<f32>,
    frame: Vec<f32>,
    denoise_in: Vec<f32>,
    opus_output: Vec<u8>,
    hold: u32,
    sending: bool,
}

impl CapturePipeline {
    pub fn new(
        settings: Arc<AudioSettings>,
        sender: mpsc::Sender<OutPacket>,
        loopback: LoopbackBuffer,
    ) -> Result<Self> {
        let encoder = Encoder::new(
            audiopus::SampleRate::Hz48000,
            audiopus::Channels::Mono,
            audiopus::Application::Voip,
        )
        .map_err(|e| anyhow!("Failed to create Opus encoder: {e}"))?;
        let decoder = Decoder::new(audiopus::SampleRate::Hz48000, audiopus::Channels::Mono)
            .map_err(|e| anyhow!("Failed to create Opus decoder: {e}"))?;
        Ok(Self {
            settings,
            sender,
            encoder,
            decoder,
            loopback,
            decoded: vec![0.0; FRAME_SIZE],
            denoise: DenoiseState::new(),
            pending: Vec::with_capacity(FRAME_SIZE),
            frame: vec![0.0; FRAME_SIZE],
            denoise_in: vec![0.0; DenoiseState::FRAME_SIZE],
            opus_output: vec![0; MAX_OPUS_FRAME_SIZE],
            hold: 0,
            sending: false,
        })
    }

    /// Feeds mono samples in [-1, 1].
    pub fn push_samples(&mut self, samples: impl IntoIterator<Item = f32>) {
        for sample in samples {
            self.pending.push(sample);
            if self.pending.len() == FRAME_SIZE {
                self.frame.copy_from_slice(&self.pending);
                self.pending.clear();
                self.process_frame();
            }
        }
    }

    /// Resets voice activation, e.g. after the input stream was closed.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.hold = 0;
        self.end_transmission();
        self.settings.set_input_level_db(SILENCE_DB);
    }

    fn process_frame(&mut self) {
        // Gain comes first, so the level meter and voice activation see what gets sent.
        let gain = self.settings.input_gain();
        if gain != 1.0 {
            for sample in self.frame.iter_mut() {
                *sample = (*sample * gain).clamp(-1.0, 1.0);
            }
        }
        if self.settings.noise_suppression() {
            // RNNoise works on 480 sample frames in the i16 value range.
            for chunk in self.frame.chunks_mut(DenoiseState::FRAME_SIZE) {
                for (dst, src) in self.denoise_in.iter_mut().zip(chunk.iter()) {
                    *dst = *src * i16::MAX as f32;
                }
                self.denoise.process_frame(chunk, &self.denoise_in);
                for sample in chunk.iter_mut() {
                    *sample /= i16::MAX as f32;
                }
            }
        }

        let level = level_db(&self.frame);
        self.settings.set_input_level_db(level);
        if level >= self.settings.threshold_db() {
            self.hold = VAD_HOLD_FRAMES;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }

        let loopback = self.settings.loopback();
        // The microphone test ignores mute, it never reaches the server anyway.
        let active = self.hold > 0 && (loopback || !self.settings.input_muted());
        if !active || loopback {
            self.end_transmission();
        }
        if !active {
            return;
        }

        let len = match self
            .encoder
            .encode_float(&self.frame, &mut self.opus_output)
        {
            Ok(len) => len,
            Err(e) => {
                eprintln!("TeamSpeak: Failed to encode Opus frame: {e}");
                return;
            }
        };
        if loopback {
            self.play_locally(len);
        } else {
            self.send(len);
            self.sending = true;
            self.settings.set_talking(true);
        }
    }

    /// Decodes our own packet, so the test sounds like what others hear, Opus included.
    fn play_locally(&mut self, len: usize) {
        let Ok(packet) = (&self.opus_output[..len]).try_into() else {
            return;
        };
        let Ok(output) = (&mut self.decoded[..]).try_into() else {
            return;
        };
        match self.decoder.decode_float(Some(packet), output, false) {
            Ok(samples) => {
                let mut loopback = lock(&self.loopback);
                loopback.extend(&self.decoded[..samples]);
                let excess = loopback.len().saturating_sub(MAX_LOOPBACK_SAMPLES);
                loopback.drain(..excess);
            }
            Err(e) => eprintln!("TeamSpeak: Failed to decode loopback frame: {e}"),
        }
    }

    /// An empty voice packet tells the other clients that we stopped talking.
    fn end_transmission(&mut self) {
        if self.sending {
            self.send(0);
            self.sending = false;
        }
        self.settings.set_talking(false);
    }

    fn send(&mut self, len: usize) {
        let packet = OutAudio::new(&AudioData::C2S {
            id: 0,
            codec: CodecType::OpusVoice,
            data: &self.opus_output[..len],
        });
        // Dropping a frame on a full channel is better than blocking the audio thread.
        let _ = self.sender.try_send(packet);
    }
}

fn level_db(samples: &[f32]) -> f32 {
    let mean_square: f32 = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    if mean_square <= 0.0 {
        return SILENCE_DB;
    }
    (10.0 * mean_square.log10()).max(SILENCE_DB)
}

/// Decodes and mixes incoming voice, with a volume per client, and notification sounds.
pub struct Playback {
    handler: AudioHandler<ClientId>,
    volumes: HashMap<ClientId, f32>,
    loopback: LoopbackBuffer,
    /// Mono samples of the notification sounds still to play.
    sounds: VecDeque<f32>,
    mix: Vec<f32>,
}

impl Playback {
    pub fn new(loopback: LoopbackBuffer) -> Self {
        Self {
            handler: AudioHandler::new(),
            volumes: HashMap::new(),
            loopback,
            sounds: VecDeque::new(),
            mix: Vec::new(),
        }
    }
    pub fn handle_packet(&mut self, from: ClientId, packet: InAudioBuf) -> Result<()> {
        if let Some(new_talker) = self.handler.handle_packet(from, packet)? {
            let volume = self.volume(new_talker);
            if let Some(queue) = self.handler.get_mut_queues().get_mut(&new_talker) {
                queue.volume = volume;
            }
        }
        Ok(())
    }

    pub fn set_volume(&mut self, client: ClientId, volume: f32) {
        self.volumes.insert(client, volume);
        if let Some(queue) = self.handler.get_mut_queues().get_mut(&client) {
            queue.volume = volume;
        }
    }

    pub fn clear_volumes(&mut self) {
        self.volumes.clear();
    }

    fn volume(&self, client: ClientId) -> f32 {
        self.volumes.get(&client).copied().unwrap_or(1.0)
    }

    /// Clients that currently have audio queued, i.e. are talking.
    pub fn talkers(&self) -> impl Iterator<Item = ClientId> + '_ {
        self.handler.get_queues().keys().copied()
    }

    pub fn reset(&mut self) {
        self.handler.reset();
    }

    /// Mixes `samples` (48 kHz mono) over whatever sound is still playing.
    pub fn play_sound(&mut self, samples: &[f32]) {
        for (queued, sample) in self.sounds.iter_mut().zip(samples) {
            *queued += sample;
        }
        let queued = self.sounds.len();
        self.sounds.extend(samples.iter().skip(queued));
    }

    pub fn sound_remaining(&self) -> usize {
        self.sounds.len()
    }

    pub fn clear_sounds(&mut self) {
        self.sounds.clear();
    }

    /// Mixes the next samples into `out`, which has `channels` interleaved channels.
    /// Others' voices are left out while deafened, the microphone test and sounds still play.
    /// `volume` applies to voices and the microphone test, `sound_volume` to the sounds.
    pub fn fill(
        &mut self,
        out: &mut [f32],
        channels: usize,
        deafened: bool,
        volume: f32,
        sound_volume: f32,
    ) {
        let frames = out.len() / channels.max(1);
        self.mix.clear();
        self.mix.resize(frames * PLAYBACK_CHANNELS, 0.0);
        if !deafened {
            self.handler.fill_buffer(&mut self.mix);
        }
        {
            let mut loopback = lock(&self.loopback);
            for stereo in self.mix.chunks_mut(PLAYBACK_CHANNELS) {
                let Some(sample) = loopback.pop_front() else {
                    break;
                };
                stereo[0] += sample;
                stereo[1] += sample;
            }
        }
        for sample in &mut self.mix {
            *sample *= volume;
        }
        for stereo in self.mix.chunks_mut(PLAYBACK_CHANNELS) {
            let Some(sample) = self.sounds.pop_front() else {
                break;
            };
            stereo[0] += sample * sound_volume;
            stereo[1] += sample * sound_volume;
        }

        for (frame, stereo) in out
            .chunks_mut(channels)
            .zip(self.mix.chunks(PLAYBACK_CHANNELS))
        {
            match channels {
                1 => frame[0] = (stereo[0] + stereo[1]) * 0.5,
                _ => {
                    frame[0] = stereo[0];
                    frame[1] = stereo[1];
                    for extra in &mut frame[2..] {
                        *extra = 0.0;
                    }
                }
            }
        }
        for sample in out.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

/// On Linux the PulseAudio host gives readable device names and also works on PipeWire;
/// ALSA is the fallback. Elsewhere it's the default host, WASAPI on Windows.
pub fn host() -> Host {
    #[cfg(target_os = "linux")]
    if cpal::available_hosts().contains(&cpal::HostId::PulseAudio) {
        if let Ok(host) = cpal::host_from_id(cpal::HostId::PulseAudio) {
            return host;
        }
    }
    cpal::default_host()
}

fn device_name(device: &Device) -> String {
    device.to_string()
}

fn is_monitor(device: &Device) -> bool {
    device
        .id()
        .map(|id| id.to_string().ends_with(".monitor"))
        .unwrap_or(false)
}

pub fn input_device_names() -> Vec<String> {
    let mut names = vec![DEFAULT_DEVICE.to_string()];
    if let Ok(devices) = host().input_devices() {
        names.extend(devices.filter(|d| !is_monitor(d)).map(|d| device_name(&d)));
    }
    names.dedup();
    names
}

pub fn output_device_names() -> Vec<String> {
    let mut names = vec![DEFAULT_DEVICE.to_string()];
    if let Ok(devices) = host().output_devices() {
        names.extend(devices.map(|d| device_name(&d)));
    }
    names.dedup();
    names
}

fn find_device(input: bool, name: &str) -> Result<Device> {
    let host = host();
    if name.is_empty() || name == DEFAULT_DEVICE {
        let device = if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        };
        return device.ok_or_else(|| anyhow!("No default audio device found"));
    }
    let mut devices = if input {
        host.input_devices()?
    } else {
        host.output_devices()?
    };
    devices
        .find(|d| device_name(d) == name)
        .ok_or_else(|| anyhow!("Audio device \"{name}\" not found"))
}

/// Picks a 48 kHz config, preferring f32 samples. Microphones without 48 kHz run at their default
/// rate and get resampled, as WASAPI only captures at the device's own rate.
fn pick_config(device: &Device, input: bool) -> Result<(StreamConfig, SampleFormat)> {
    let configs: Vec<_> = if input {
        device.supported_input_configs()?.collect()
    } else {
        device.supported_output_configs()?.collect()
    };
    let supports = |rate: u32| {
        configs
            .iter()
            .any(|c| c.min_sample_rate() <= rate && c.max_sample_rate() >= rate)
    };
    let rate = if input && !supports(SAMPLE_RATE) {
        device.default_input_config()?.sample_rate()
    } else {
        SAMPLE_RATE
    };
    let wanted_channels: u16 = if input { 1 } else { PLAYBACK_CHANNELS as u16 };
    let candidates = configs
        .iter()
        .filter(|c| c.min_sample_rate() <= rate && c.max_sample_rate() >= rate)
        .filter(|c| matches!(c.sample_format(), SampleFormat::F32 | SampleFormat::I16));
    // Best match: the wanted channel count, then f32.
    let best = candidates
        .min_by_key(|c| {
            (
                c.channels() != wanted_channels,
                c.channels() < wanted_channels,
                c.sample_format() != SampleFormat::F32,
            )
        })
        .ok_or_else(|| anyhow!("Audio device doesn't support {rate} Hz f32/i16 audio"))?;
    // Without an explicit size PulseAudio/PipeWire pick buffers of about 2 s, which delays voice
    // by seconds; one 20 ms frame keeps the latency low.
    let frame = rate / 50;
    let frames = match best.buffer_size() {
        SupportedBufferSize::Range { min, max } => frame.clamp(*min, *max),
        SupportedBufferSize::Unknown => frame,
    };
    let config = StreamConfig {
        channels: best.channels(),
        sample_rate: rate,
        buffer_size: BufferSize::Fixed(frames),
    };
    Ok((config, best.sample_format()))
}

/// Builds with the low latency buffer size, falling back to the device default
/// for devices that refuse it.
fn build_with_fallback(
    config: StreamConfig,
    build: impl Fn(StreamConfig) -> Result<Stream>,
) -> Result<Stream> {
    build(config).or_else(|e| {
        eprintln!("TeamSpeak: Low latency audio buffer refused ({e:#}), using the default");
        build(StreamConfig {
            buffer_size: BufferSize::Default,
            ..config
        })
    })
}

/// Open audio streams. Dropping this closes them.
pub struct AudioStreams {
    _input: Option<Stream>,
    _output: Option<Stream>,
}

/// Set from the cpal error callbacks; the session reopens the streams when it's set.
pub type StreamFailed = Arc<AtomicBool>;

pub fn open_input(
    name: &str,
    capture: Arc<Mutex<CapturePipeline>>,
    failed: StreamFailed,
) -> Result<Stream> {
    let device = find_device(true, name)?;
    let (config, format) = pick_config(&device, true)?;
    let channels = config.channels as usize;
    let stream = build_with_fallback(config, |config| match format {
        SampleFormat::F32 => {
            build_input::<f32>(&device, config, channels, capture.clone(), failed.clone())
        }
        SampleFormat::I16 => {
            build_input::<i16>(&device, config, channels, capture.clone(), failed.clone())
        }
        _ => bail!("Unsupported sample format"),
    })?;
    stream.play().context("Failed to start audio capture")?;
    Ok(stream)
}

fn build_input<T: SizedSample + Into<SampleF32>>(
    device: &Device,
    config: StreamConfig,
    channels: usize,
    capture: Arc<Mutex<CapturePipeline>>,
    failed: StreamFailed,
) -> Result<Stream> {
    let mut resampler =
        (config.sample_rate != SAMPLE_RATE).then(|| Resampler::new(config.sample_rate));
    let mut resampled: Vec<f32> = Vec::new();
    let stream = device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _| {
            let mono = data
                .chunks(channels)
                .map(|frame| frame.iter().map(|&s| s.into().0).sum::<f32>() / channels as f32);
            match &mut resampler {
                Some(resampler) => {
                    resampled.clear();
                    resampler.process(mono, &mut resampled);
                    lock(&capture).push_samples(resampled.iter().copied());
                }
                None => lock(&capture).push_samples(mono),
            }
        },
        move |error| {
            eprintln!("TeamSpeak: Audio capture error: {error}");
            failed.store(true, Ordering::Relaxed);
        },
        None,
    )?;
    Ok(stream)
}

/// Linear interpolation to [SAMPLE_RATE]; good enough for voice.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Position of the next output sample between `previous` (0) and the next input sample (1).
    position: f64,
    previous: f32,
}

impl Resampler {
    fn new(input_rate: u32) -> Self {
        Self {
            step: input_rate as f64 / SAMPLE_RATE as f64,
            position: 0.0,
            previous: 0.0,
        }
    }

    fn process(&mut self, input: impl IntoIterator<Item = f32>, out: &mut Vec<f32>) {
        for sample in input {
            while self.position < 1.0 {
                out.push(self.previous + (sample - self.previous) * self.position as f32);
                self.position += self.step;
            }
            self.position -= 1.0;
            self.previous = sample;
        }
    }
}

pub fn open_output(
    name: &str,
    playback: Arc<Mutex<Playback>>,
    settings: Arc<AudioSettings>,
    failed: StreamFailed,
) -> Result<Stream> {
    let device = find_device(false, name)?;
    let (config, format) = pick_config(&device, false)?;
    let stream = build_with_fallback(config, |config| {
        build_output(
            &device,
            config,
            format,
            playback.clone(),
            settings.clone(),
            failed.clone(),
        )
    })?;
    stream.play().context("Failed to start audio playback")?;
    Ok(stream)
}

fn build_output(
    device: &Device,
    config: StreamConfig,
    format: SampleFormat,
    playback: Arc<Mutex<Playback>>,
    settings: Arc<AudioSettings>,
    failed: StreamFailed,
) -> Result<Stream> {
    let channels = config.channels as usize;
    let stream = match format {
        SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _| {
                lock(&playback).fill(
                    data,
                    channels,
                    settings.output_muted(),
                    settings.output_volume(),
                    settings.sound_volume(),
                );
            },
            output_error(failed),
            None,
        )?,
        SampleFormat::I16 => {
            let mut buffer: Vec<f32> = Vec::new();
            device.build_output_stream::<i16, _, _>(
                config,
                move |data: &mut [i16], _| {
                    buffer.resize(data.len(), 0.0);
                    lock(&playback).fill(
                        &mut buffer,
                        channels,
                        settings.output_muted(),
                        settings.output_volume(),
                        settings.sound_volume(),
                    );
                    for (dst, src) in data.iter_mut().zip(buffer.iter()) {
                        *dst = (src * i16::MAX as f32) as i16;
                    }
                },
                output_error(failed),
                None,
            )?
        }
        _ => bail!("Unsupported sample format"),
    };
    Ok(stream)
}

fn output_error(failed: StreamFailed) -> impl FnMut(cpal::Error) + Send + 'static {
    move |error| {
        eprintln!("TeamSpeak: Audio playback error: {error}");
        failed.store(true, Ordering::Relaxed);
    }
}

impl AudioStreams {
    pub fn open(
        input_device: &str,
        output_device: &str,
        capture: Arc<Mutex<CapturePipeline>>,
        playback: Arc<Mutex<Playback>>,
        settings: Arc<AudioSettings>,
        failed: StreamFailed,
    ) -> (Self, Vec<String>) {
        let mut errors = Vec::new();
        let input = open_input(input_device, capture, failed.clone())
            .map_err(|e| errors.push(format!("Microphone: {e:#}")))
            .ok();
        let output = open_output(output_device, playback, settings, failed)
            .map_err(|e| errors.push(format!("Speakers: {e:#}")))
            .ok();
        (
            Self {
                _input: input,
                _output: output,
            },
            errors,
        )
    }
}

/// Converts device samples to f32 in [-1, 1].
pub struct SampleF32(f32);

impl From<f32> for SampleF32 {
    fn from(s: f32) -> Self {
        Self(s)
    }
}

impl From<i16> for SampleF32 {
    fn from(s: i16) -> Self {
        Self(s as f32 / i16::MAX as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise_level(amplitude: f32, suppress: bool) -> f32 {
        let settings = Arc::new(AudioSettings::default());
        settings.set_noise_suppression(suppress);
        let (sender, _receiver) = mpsc::channel(1024);
        let mut capture =
            CapturePipeline::new(settings.clone(), sender, LoopbackBuffer::default()).unwrap();
        let mut seed = 12345_u32;
        let mut levels = Vec::new();
        for _ in 0..200 {
            let noise: Vec<f32> = (0..FRAME_SIZE)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * amplitude
                })
                .collect();
            capture.push_samples(noise);
            levels.push(settings.input_level_db());
        }
        levels[100..].iter().sum::<f32>() / 100.0
    }

    #[test]
    fn noise_suppression_lowers_noise() {
        for amplitude in [0.003, 0.01, 0.03, 0.1] {
            let raw = noise_level(amplitude, false);
            let suppressed = noise_level(amplitude, true);
            println!("noise amplitude {amplitude}: {raw:.1} dB -> {suppressed:.1} dB");
            assert!(suppressed < raw - 3.0);
        }
    }
}

#[cfg(test)]
mod loopback_tests {
    use super::*;

    #[test]
    fn loopback_plays_locally_and_sends_nothing() {
        let settings = Arc::new(AudioSettings::default());
        settings.set_noise_suppression(false);
        settings.set_loopback(true);
        settings.set_input_muted(true);
        let loopback = LoopbackBuffer::default();
        let (sender, mut receiver) = mpsc::channel(1024);
        let mut capture = CapturePipeline::new(settings.clone(), sender, loopback.clone()).unwrap();
        let mut playback = Playback::new(loopback);

        let tone: Vec<f32> = (0..FRAME_SIZE * 10)
            .map(|i| {
                (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32).sin() * 0.3
            })
            .collect();
        capture.push_samples(tone);
        assert!(
            receiver.try_recv().is_err(),
            "loopback must not send to the server"
        );

        let mut out = vec![0.0; FRAME_SIZE * 2 * 10];
        playback.fill(&mut out, 2, true, 1.0, 1.0);
        let rms = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
        assert!(
            rms > 0.1,
            "loopback should be audible even when muted and deafened, rms {rms}"
        );
    }
}

#[cfg(test)]
mod sound_tests {
    use super::*;

    #[test]
    fn sounds_play_while_deafened_with_their_own_volume() {
        let mut playback = Playback::new(LoopbackBuffer::default());
        playback.play_sound(&[0.5; 4]);
        // A second sound mixes with the first instead of queueing after it.
        playback.play_sound(&[0.1; 6]);
        assert_eq!(playback.sound_remaining(), 6);

        let mut out = vec![0.0; 2 * 8];
        // The output volume doesn't apply to sounds.
        playback.fill(&mut out, 2, true, 4.0, 0.5);
        let left: Vec<f32> = out.chunks(2).map(|frame| frame[0]).collect();
        assert_eq!(left, [0.3, 0.3, 0.3, 0.3, 0.05, 0.05, 0.0, 0.0]);
        assert_eq!(playback.sound_remaining(), 0);
    }
}

#[cfg(test)]
mod volume_tests {
    use super::*;

    fn tone() -> Vec<f32> {
        (0..FRAME_SIZE * 10)
            .map(|i| {
                (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32).sin() * 0.1
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// Mic test output for a given microphone gain and output volume.
    fn loopback_rms(gain: f32, volume: f32) -> f32 {
        let settings = Arc::new(AudioSettings::default());
        settings.set_noise_suppression(false);
        settings.set_loopback(true);
        settings.set_input_gain(gain);
        let loopback = LoopbackBuffer::default();
        let (sender, _receiver) = mpsc::channel(1024);
        let mut capture = CapturePipeline::new(settings.clone(), sender, loopback.clone()).unwrap();
        let mut playback = Playback::new(loopback);
        capture.push_samples(tone());
        let mut out = vec![0.0; FRAME_SIZE * 2 * 10];
        playback.fill(&mut out, 2, false, volume, 1.0);
        rms(&out)
    }

    #[test]
    fn gain_and_volume_scale_the_signal() {
        let base = loopback_rms(1.0, 1.0);
        let louder_mic = loopback_rms(2.0, 1.0);
        let quieter_output = loopback_rms(1.0, 0.5);
        println!("base {base:.4}, mic x2 {louder_mic:.4}, output x0.5 {quieter_output:.4}");
        assert!((louder_mic / base - 2.0).abs() < 0.2);
        assert!((quieter_output / base - 0.5).abs() < 0.05);
        assert_eq!(loopback_rms(0.0, 1.0), 0.0);
    }
}

#[cfg(test)]
mod resampler_tests {
    use super::*;

    fn sine(rate: u32, index: f64) -> f32 {
        (index * 2.0 * std::f64::consts::PI * 440.0 / rate as f64).sin() as f32
    }

    #[test]
    fn resamples_to_48k() {
        for input_rate in [16000, 44100, 96000] {
            let mut resampler = Resampler::new(input_rate);
            let input: Vec<f32> = (0..input_rate)
                .map(|i| sine(input_rate, i as f64))
                .collect();
            let mut out = Vec::new();
            // Device callbacks deliver odd chunk sizes.
            for chunk in input.chunks(441) {
                resampler.process(chunk.iter().copied(), &mut out);
            }
            assert!(
                out.len().abs_diff(SAMPLE_RATE as usize) <= 1,
                "{input_rate}: {}",
                out.len()
            );
            // Output sample k lies at input index k * step - 1, as interpolation starts from silence.
            let step = input_rate as f64 / SAMPLE_RATE as f64;
            let max_error = (10..out.len())
                .map(|k| (out[k] - sine(input_rate, k as f64 * step - 1.0)).abs())
                .fold(0.0, f32::max);
            assert!(max_error < 0.02, "{input_rate}: max error {max_error}");
        }
    }
}
