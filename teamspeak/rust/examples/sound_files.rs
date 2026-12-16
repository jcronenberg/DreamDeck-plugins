//! Writes the notification sounds as WAV files, to listen to them outside DreamDeck:
//! `cargo run --example sound_files -- <output dir>`

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use dreamdeck_teamspeak::audio::SAMPLE_RATE;
use dreamdeck_teamspeak::sounds::Sound;

fn main() -> Result<()> {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .context("Usage: sound_files <output dir>")?,
    );
    fs::create_dir_all(&dir)?;
    for sound in Sound::ALL {
        let path = dir.join(format!("{}.wav", sound.name()));
        fs::write(&path, wav(sound.samples()))?;
        println!("{}", path.display());
    }
    Ok(())
}

/// 16-bit mono PCM.
fn wav(samples: &[f32]) -> Vec<u8> {
    let data_len = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend(b"RIFF");
    out.extend((36 + data_len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes()); // PCM
    out.extend(1_u16.to_le_bytes()); // mono
    out.extend(SAMPLE_RATE.to_le_bytes());
    out.extend((SAMPLE_RATE * 2).to_le_bytes());
    out.extend(2_u16.to_le_bytes());
    out.extend(16_u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data_len.to_le_bytes());
    for sample in samples {
        out.extend(((sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}
