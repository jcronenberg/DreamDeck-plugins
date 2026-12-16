//! Short notification sounds, synthesized once as 48 kHz mono.

use std::f32::consts::TAU;
use std::sync::OnceLock;

use crate::audio::SAMPLE_RATE;

/// Loudest sample of every sound, low enough to sit below voices.
const PEAK: f32 = 0.3;
const ATTACK: f32 = 0.01;
/// Fade at the end of each note, so cutting the decay off doesn't click.
const RELEASE: f32 = 0.02;
/// How many times faster the octave above a note decays than the note itself. Like a plucked or
/// struck note, so the brightness is in the attack and the tail is a clean tone.
const HARMONIC_DECAY: f32 = 3.0;
/// About -2 dB: higher notes sound louder at the same peak, this matches mute to deafen.
const MUTE_LEVEL: f32 = 0.8;
/// Messages and joins can come often, so they stay in the background.
const MESSAGE_LEVEL: f32 = 0.7;
const CHANNEL_SWITCH_LEVEL: f32 = 0.8;
/// Share of reverb in the connection sounds; a dry marimba sounds like a game.
const REVERB_MIX: f32 = 0.22;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Mute,
    Unmute,
    Deafen,
    Undeafen,
    Connect,
    Disconnect,
    Message,
    Poke,
    Join,
    Leave,
    ChannelSwitch,
}

impl Sound {
    pub const ALL: [Sound; 11] = [
        Sound::Mute,
        Sound::Unmute,
        Sound::Deafen,
        Sound::Undeafen,
        Sound::Connect,
        Sound::Disconnect,
        Sound::Message,
        Sound::Poke,
        Sound::Join,
        Sound::Leave,
        Sound::ChannelSwitch,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sound| sound.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Sound::Mute => "mute",
            Sound::Unmute => "unmute",
            Sound::Deafen => "deafen",
            Sound::Undeafen => "undeafen",
            Sound::Connect => "connect",
            Sound::Disconnect => "disconnect",
            Sound::Message => "message",
            Sound::Poke => "poke",
            Sound::Join => "join",
            Sound::Leave => "leave",
            Sound::ChannelSwitch => "channel_switch",
        }
    }

    pub fn samples(self) -> &'static [f32] {
        static SOUNDS: OnceLock<Vec<Vec<f32>>> = OnceLock::new();
        let sounds = SOUNDS.get_or_init(|| Sound::ALL.into_iter().map(Sound::render).collect());
        &sounds[self as usize]
    }

    fn render(self) -> Vec<f32> {
        const B3: f32 = 246.94;
        const FS4: f32 = 369.99;
        const GS4: f32 = 415.30;
        const B4: f32 = 493.88;
        const CS5: f32 = 554.37;
        const FS5: f32 = 739.99;
        const B5: f32 = 987.77;
        // Mute and deafen step down a fifth, unmute and undeafen up. Deafen is a fourth lower,
        // so they're told apart by ear.
        match self {
            Sound::Mute => scaled(
                render(
                    &[Note::new(B4, 0.0, 0.12), Note::new(FS4, 0.095, 0.19)],
                    0.15,
                ),
                MUTE_LEVEL,
            ),
            Sound::Unmute => scaled(
                render(
                    &[Note::new(FS4, 0.0, 0.12), Note::new(B4, 0.095, 0.19)],
                    0.15,
                ),
                MUTE_LEVEL,
            ),
            Sound::Deafen => render(
                &[Note::new(FS4, 0.0, 0.12), Note::new(B3, 0.095, 0.19)],
                0.25,
            ),
            Sound::Undeafen => render(
                &[Note::new(B3, 0.0, 0.12), Note::new(FS4, 0.095, 0.19)],
                0.25,
            ),
            // Connect settles down onto B to sound finished; disconnect falls to the low B.
            // Uneven gaps and strengths keep them from sounding mechanical.
            Sound::Connect => with_reverb(marimba(
                &[
                    Strike::new(FS4, 0.0, 0.75),
                    Strike::new(CS5, 0.065, 0.7),
                    Strike::new(B4, 0.15, 0.85),
                ],
                0.75,
                0.8,
            )),
            Sound::Disconnect => with_reverb(marimba(
                &[
                    Strike::new(CS5, 0.0, 0.75),
                    Strike::new(FS4, 0.085, 0.7),
                    Strike::new(B3, 0.2, 0.6),
                ],
                1.0,
                1.0,
            )),
            Sound::Message => scaled(
                with_reverb(marimba(
                    &[Strike::new(FS5, 0.0, 0.6), Strike::new(B5, 0.07, 0.7)],
                    0.5,
                    0.6,
                )),
                MESSAGE_LEVEL,
            ),
            // A double knock with the low octave, to ask for attention.
            Sound::Poke => with_reverb(marimba(
                &[
                    Strike::new(B4, 0.0, 0.9),
                    Strike::new(B3, 0.0, 0.5),
                    Strike::new(B4, 0.13, 0.8),
                    Strike::new(B3, 0.13, 0.45),
                ],
                0.7,
                0.7,
            )),
            // One soft chord: an octave higher for joins than for leaves.
            Sound::Join => scaled(
                with_reverb(marimba(
                    &[Strike::new(B4, 0.0, 0.6), Strike::new(FS5, 0.006, 0.45)],
                    0.6,
                    0.6,
                )),
                MESSAGE_LEVEL,
            ),
            Sound::Leave => scaled(
                with_reverb(marimba(
                    &[Strike::new(B3, 0.0, 0.6), Strike::new(FS4, 0.006, 0.45)],
                    0.6,
                    0.6,
                )),
                MESSAGE_LEVEL,
            ),
            // A chord stepping up a whole tone, like moving sideways.
            Sound::ChannelSwitch => scaled(
                with_reverb(marimba(
                    &[
                        Strike::new(FS4, 0.0, 0.6),
                        Strike::new(B4, 0.006, 0.6),
                        Strike::new(GS4, 0.11, 0.7),
                        Strike::new(CS5, 0.116, 0.7),
                    ],
                    0.6,
                    0.6,
                )),
                CHANNEL_SWITCH_LEVEL,
            ),
        }
    }
}

struct Note {
    frequency: f32,
    start: f32,
    length: f32,
}

impl Note {
    fn new(frequency: f32, start: f32, length: f32) -> Self {
        Self {
            frequency,
            start,
            length,
        }
    }
}

/// `harmonic`: starting strength of the octave above each note, see [`HARMONIC_DECAY`].
fn render(notes: &[Note], harmonic: f32) -> Vec<f32> {
    let rate = SAMPLE_RATE as f32;
    let end = notes.iter().map(|n| n.start + n.length).fold(0.0, f32::max);
    let mut out = vec![0.0; (end * rate).ceil() as usize];
    for note in notes {
        let first = (note.start * rate) as usize;
        let count = (note.length * rate) as usize;
        // Bell-like: most of the note has decayed by its end.
        let decay = note.length / 4.0;
        for (i, sample) in out[first..first + count].iter_mut().enumerate() {
            let t = i as f32 / rate;
            let envelope = smooth_ramp(t / ATTACK)
                * (-t / decay).exp()
                * smooth_ramp((note.length - t) / RELEASE);
            let overtone = harmonic * (-t * (HARMONIC_DECAY - 1.0) / decay).exp();
            let phase = TAU * note.frequency * t;
            *sample += envelope * (phase.sin() + overtone * (2.0 * phase).sin());
        }
    }
    normalized(out)
}

struct Strike {
    frequency: f32,
    start: f32,
    velocity: f32,
}

impl Strike {
    fn new(frequency: f32, start: f32, velocity: f32) -> Self {
        Self {
            frequency,
            start,
            velocity,
        }
    }
}

/// Struck marimba bars ringing until `length`. `decay_scale` shortens or lengthens the ring.
fn marimba(strikes: &[Strike], length: f32, decay_scale: f32) -> Vec<f32> {
    const ATTACK: f32 = 0.002;
    const THUMP: f32 = 0.012;
    let rate = SAMPLE_RATE as f32;
    let mut out = vec![0.0; (length * rate) as usize];
    for strike in strikes {
        let first = (strike.start * rate) as usize;
        let ring = length - strike.start;
        // A bar's partials sit at 1, 4 and 10 times the note; harder strikes are brighter.
        let partials = [
            (1.0, 1.0, 0.32 * decay_scale),
            (4.0, 0.22 * strike.velocity, 0.05),
            (10.0, 0.05 * strike.velocity, 0.015),
        ];
        for (i, sample) in out[first..].iter_mut().enumerate() {
            let t = i as f32 / rate;
            let edges = smooth_ramp(t / ATTACK) * smooth_ramp((ring - t) / 0.05);
            let tone: f32 = partials
                .iter()
                .map(|&(ratio, amplitude, decay)| {
                    amplitude * (-t / decay).exp() * (TAU * strike.frequency * ratio * t).sin()
                })
                .sum();
            *sample += strike.velocity * edges * tone;
        }
        // The mallet's thump: a short burst of low-passed noise.
        let mut noise = Noise(strike.frequency.to_bits() | 1);
        let mut low = 0.0;
        let count = (THUMP * rate) as usize;
        for (i, sample) in out[first..first + count].iter_mut().enumerate() {
            low += 0.3 * (noise.next() - low);
            let fade =
                smooth_ramp(i as f32 / rate / ATTACK) * smooth_ramp(1.0 - i as f32 / count as f32);
            *sample += 0.25 * strike.velocity * low * fade;
        }
    }
    out
}

/// Small Freeverb-style room: parallel damped combs into two allpasses.
fn with_reverb(dry: Vec<f32>) -> Vec<f32> {
    const ROOM: f32 = 0.8;
    const DAMP: f32 = 0.3;
    const TAIL: f32 = 1.0;
    const FADE: f32 = 0.08;
    let rate = SAMPLE_RATE as f32;
    let scale = rate / 44100.0;
    let mut dry = normalized(dry);
    dry.resize(dry.len() + (TAIL * rate) as usize, 0.0);

    let mut wet = vec![0.0; dry.len()];
    let combs = [1116.0, 1188.0, 1277.0, 1356.0];
    for delay in combs {
        let mut line = vec![0.0; (delay * scale) as usize];
        let mut low = 0.0;
        for (i, out) in wet.iter_mut().enumerate() {
            let index = i % line.len();
            let delayed = line[index];
            low = delayed * (1.0 - DAMP) + low * DAMP;
            line[index] = dry[i] + low * ROOM;
            *out += delayed / combs.len() as f32;
        }
    }
    for delay in [556.0, 441.0] {
        let mut line = vec![0.0; (delay * scale) as usize];
        for (i, sample) in wet.iter_mut().enumerate() {
            let index = i % line.len();
            let delayed = line[index];
            line[index] = *sample + delayed * 0.5;
            *sample = delayed - *sample;
        }
    }

    let mut out: Vec<f32> = dry
        .iter()
        .zip(&wet)
        .map(|(d, w)| d * (1.0 - REVERB_MIX) + w * REVERB_MIX)
        .collect();
    let end = out
        .iter()
        .rposition(|s| s.abs() >= 1e-4)
        .map_or(0, |i| i + 1);
    out.truncate(end);
    let fade = ((FADE * rate) as usize).min(out.len());
    let start = out.len() - fade;
    for (i, sample) in out[start..].iter_mut().enumerate() {
        *sample *= smooth_ramp(1.0 - i as f32 / fade as f32);
    }
    normalized(out)
}

/// Xorshift white noise in -1..1, seeded so every build sounds the same.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

fn normalized(mut samples: Vec<f32>) -> Vec<f32> {
    let peak = samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    if peak > 0.0 {
        for sample in &mut samples {
            *sample *= PEAK / peak;
        }
    }
    samples
}

/// 0 to 1 along a raised cosine, so fades start and end without a kink.
fn smooth_ramp(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    0.5 - 0.5 * (std::f32::consts::PI * x).cos()
}

fn scaled(mut samples: Vec<f32>, level: f32) -> Vec<f32> {
    for sample in &mut samples {
        *sample *= level;
    }
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_short_quiet_and_click_free() {
        for sound in Sound::ALL {
            let samples = sound.samples();
            let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
            assert!((0.1..2.0).contains(&seconds), "{sound:?} is {seconds} s");
            let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
            assert!(
                peak > PEAK / 2.0 && peak < PEAK + 1e-4,
                "{sound:?} peaks at {peak}"
            );
            assert!(samples[0].abs() < 0.01 && samples[samples.len() - 1].abs() < 0.01);
            assert_eq!(Sound::from_name(sound.name()), Some(sound));
        }
    }
}
